//! ODF encodes a sparse grid as repeated rows, cells and column styles.
//! Consume empty runs arithmetically and expand only bounded visible output.
use super::*;
use crate::documents::files::structured::column;

const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const MIME: &str = "application/vnd.oasis.opendocument.spreadsheet";
const ROWS: usize = 1_048_576;
const COLUMNS: usize = 16_384;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

fn count(value: Option<&str>, limit: usize) -> anyhow::Result<usize> {
    let Some(raw) = value else { return Ok(1) };
    ensure!(raw.bytes().all(|c| c.is_ascii_digit()));
    let n = raw.parse::<usize>()?;
    ensure!((1..=limit).contains(&n), "invalid ODS run");
    Ok(n)
}

fn visible(node: Node<'_, '_>) -> anyhow::Result<bool> {
    let shown = match node.attribute((TABLE, "display")) {
        None | Some("true" | "1") => true,
        Some("false" | "0") => false,
        _ => anyhow::bail!("invalid display setting"),
    };
    Ok(shown
        && match node.attribute((TABLE, "visibility")) {
            None | Some("visible") => true,
            Some("collapse" | "filter" | "hidden") => false,
            _ => anyhow::bail!("invalid visibility"),
        })
}

#[derive(Default)]
struct Styles(BTreeMap<String, (Option<String>, bool)>);

impl Styles {
    fn load(&mut self, doc: &roxmltree::Document<'_>) -> anyhow::Result<()> {
        for style in doc.descendants().filter(|n| {
            n.has_tag_name((STYLE, "style")) && n.attribute((STYLE, "family")) == Some("table")
        }) {
            let name = style
                .attribute((STYLE, "name"))
                .context("missing sheet style")?;
            let parent = style
                .attribute((STYLE, "parent-style-name"))
                .map(str::to_owned);
            let mut shown = true;
            for properties in style
                .children()
                .filter(|n| n.has_tag_name((STYLE, "table-properties")))
            {
                shown &= visible(properties)?;
            }
            ensure!(
                self.0.insert(name.into(), (parent, shown)).is_none(),
                "duplicate sheet style"
            );
        }
        Ok(())
    }

    fn shown(&self, sheet: Node<'_, '_>) -> anyhow::Result<bool> {
        let mut key = sheet.attribute((TABLE, "style-name"));
        for _ in 0..32 {
            let Some(name) = key else { return Ok(true) };
            let (parent, shown) = self.0.get(name).context("unknown sheet style")?;
            if !shown {
                return Ok(false);
            }
            key = parent.as_deref();
        }
        anyhow::bail!("excessive sheet style nesting")
    }
}

pub(super) fn read(
    archive: &mut Archive<'_>,
    names: &BTreeSet<String>,
    out: &mut Records,
) -> anyhow::Result<()> {
    if names.contains("mimetype") {
        ensure!(part(archive, "mimetype")? == MIME, "not an ODS package");
    }
    let mut styles = Styles::default();
    if names.contains("styles.xml") {
        styles.load(&xml(&part(archive, "styles.xml")?)?)?;
    }
    let content = part(archive, "content.xml")?;
    let doc = xml(&content)?;
    styles.load(&doc)?;
    let root = doc.root_element();
    ensure!(root.has_tag_name((OFFICE, "document-content")));
    let mut books = root
        .children()
        .filter(|n| n.has_tag_name((OFFICE, "body")))
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name((OFFICE, "spreadsheet")));
    let book = books.next().context("missing ODS spreadsheet")?;
    ensure!(books.next().is_none());
    let mut titles = BTreeSet::new();
    let mut spaces = 0;
    for sheet in book.children().filter(|n| n.has_tag_name((TABLE, "table"))) {
        let name = sheet
            .attribute((TABLE, "name"))
            .context("missing sheet name")?;
        ensure!(
            !name.is_empty()
                && name.len() <= 480
                && name.split_whitespace().collect::<Vec<_>>().join(" ") == name
                && titles.insert(name.to_owned()),
            "invalid or duplicate sheet name"
        );
        if !visible(sheet)? || !styles.shown(sheet)? {
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        if sheet.descendants().any(|n| {
            n.has_tag_name((TABLE, "table-source")) || n.has_tag_name((TABLE, "cell-range-source"))
        }) {
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        // Cached array results may have no formula attribute of their own.
        // Never treat those neighboring cells as independent source records.
        if sheet.descendants().any(|n| {
            n.attributes().any(|a| {
                matches!(
                    a.name(),
                    "number-matrix-columns-spanned" | "number-matrix-rows-spanned"
                )
            })
        }) {
            out.warn(Warning::SkippedFormula);
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        let mut grid = Grid {
            sheet: name,
            row: 0,
            columns: 0,
            hidden: BTreeMap::new(),
            spaces: &mut spaces,
        };
        grid.visit(sheet, true, 0, out)?;
        if out.full {
            break;
        }
    }
    Ok(())
}

struct Grid<'a> {
    sheet: &'a str,
    row: usize,
    columns: usize,
    // Zero-based start and exclusive end of each contiguous hidden run.
    hidden: BTreeMap<usize, usize>,
    spaces: &'a mut usize,
}

impl Grid<'_> {
    fn visit(
        &mut self,
        parent: Node<'_, '_>,
        shown: bool,
        depth: u8,
        out: &mut Records,
    ) -> anyhow::Result<()> {
        ensure!(depth <= 32, "excessive ODS group nesting");
        for child in parent.children().filter(Node::is_element) {
            if out.full {
                break;
            }
            let tag = child.tag_name();
            if tag.namespace() != Some(TABLE) {
                out.warn(Warning::UnsupportedPart);
                continue;
            }
            let display = shown && visible(child)?;
            if !display {
                out.warn(Warning::UnsupportedPart);
            }
            match tag.name() {
                "table-column-group"
                | "table-columns"
                | "table-header-columns"
                | "table-row-group"
                | "table-rows"
                | "table-header-rows" => {
                    self.visit(child, display, depth + 1, out)?;
                }
                "table-column" => {
                    ensure!(self.row == 0, "columns after rows");
                    let width =
                        count(child.attribute((TABLE, "number-columns-repeated")), COLUMNS)?;
                    let end = self.columns + width;
                    ensure!(end <= COLUMNS, "ODS column limit");
                    if !display {
                        if let Some(mut last) = self
                            .hidden
                            .last_entry()
                            .filter(|e| *e.get() == self.columns)
                        {
                            last.insert(end);
                        } else {
                            self.hidden.insert(self.columns, end);
                        }
                    }
                    self.columns = end;
                }
                "table-row" => {
                    let n = count(child.attribute((TABLE, "number-rows-repeated")), ROWS)?;
                    ensure!(self.row + n <= ROWS, "ODS row limit");
                    if display {
                        self.emit(child, n, out)?;
                    }
                    self.row += n;
                }
                _ => out.warn(Warning::UnsupportedPart),
            }
        }
        Ok(())
    }

    fn emit(&mut self, row: Node<'_, '_>, repeat: usize, out: &mut Records) -> anyhow::Result<()> {
        let mut x = 0;
        let mut cells = Vec::new();
        let mut values = Vec::new();
        for cell in row.children().filter(Node::is_element) {
            let covered = cell.has_tag_name((TABLE, "covered-table-cell"));
            ensure!(
                covered || cell.has_tag_name((TABLE, "table-cell")),
                "unexpected ODS row content"
            );
            let width = count(cell.attribute((TABLE, "number-columns-repeated")), COLUMNS)?;
            let end = x + width;
            ensure!(end <= COLUMNS, "ODS cell limit");
            if cell.attributes().any(|a| a.name() == "formula") {
                out.warn(Warning::SkippedFormula);
            } else if covered {
                // A merged range normally has empty placeholders. Any
                // additional covered data was intentionally not imported.
                if cell.has_children() || cell.attribute((OFFICE, "value-type")).is_some() {
                    out.warn(Warning::UnsupportedPart);
                }
            } else if visible(cell)? {
                if self
                    .hidden
                    .range(..=x)
                    .next_back()
                    .is_some_and(|(_, stop)| *stop >= end)
                {
                    // A hidden span still consumes grid coordinates.
                    x = end;
                    continue;
                }
                let value = cell_text(cell, self.spaces, out)?;
                if !value.trim().is_empty() {
                    while x < end && cells.len() <= 2048 {
                        if let Some((_, stop)) = self
                            .hidden
                            .range(..=x)
                            .next_back()
                            .filter(|(_, stop)| **stop > x)
                        {
                            x = *stop;
                        } else {
                            cells.push((x, values.len()));
                            x += 1;
                        }
                    }
                    values.push(value);
                }
            } else {
                out.warn(Warning::UnsupportedPart);
            }
            x = end;
            if cells.len() > 2048 {
                break;
            }
        }
        if !cells.is_empty() {
            for number in self.row + 1..=self.row + repeat {
                for &(index, value) in &cells {
                    out.text(
                        Method::Table,
                        format!("{}!{}{number}", self.sheet, column(index)),
                        values[value].clone(),
                    );
                    if out.full {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}

fn paragraph(
    node: Node<'_, '_>,
    text: &mut String,
    spaces: &mut usize,
    depth: u8,
) -> anyhow::Result<bool> {
    ensure!(depth <= 32, "excessive inline nesting");
    for child in node.children() {
        if child.is_text() {
            text.push_str(child.text().unwrap_or_default());
        } else if child.is_element() {
            if child.tag_name().namespace() != Some(TEXT) {
                return Ok(false);
            }
            match child.tag_name().name() {
                "span" | "a" => {
                    if !paragraph(child, text, spaces, depth + 1)? {
                        return Ok(false);
                    }
                }
                "line-break" => text.push('\n'),
                "tab" => text.push('\t'),
                "s" => {
                    let amount = count(child.attribute((TEXT, "c")), 16384)?;
                    *spaces += amount;
                    ensure!(*spaces <= 1_048_576, "excessive ODS whitespace");
                    text.extend(std::iter::repeat_n(' ', amount));
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

fn cell_text(cell: Node<'_, '_>, spaces: &mut usize, out: &mut Records) -> anyhow::Result<String> {
    let mut text = String::new();
    for child in cell.children().filter(Node::is_element) {
        if child.has_tag_name((OFFICE, "annotation")) {
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        if !child.has_tag_name((TEXT, "p")) || !paragraph(child, &mut text, spaces, 0)? {
            out.warn(Warning::UnsupportedPart);
            return Ok(String::new());
        }
    }
    if !text.trim().is_empty() {
        return Ok(text);
    }
    // The displayed text takes precedence. A bare typed value is an inert
    // fallback; do not infer display currency, percentage scale or date locale.
    let kind = cell.attribute((OFFICE, "value-type"));
    let value = match kind {
        None | Some("void") => None,
        Some("string") => cell.attribute((OFFICE, "string-value")),
        Some("float" | "currency" | "percentage") => {
            let value = cell
                .attribute((OFFICE, "value"))
                .context("missing numeric value")?;
            ensure!(value.parse::<f64>()?.is_finite(), "invalid ODS number");
            if kind == Some("currency") {
                let currency = cell
                    .attribute((OFFICE, "currency"))
                    .context("missing currency")?;
                ensure!(
                    currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_uppercase()),
                    "invalid currency"
                );
                return Ok(format!("{value} {currency}"));
            }
            if kind == Some("percentage") {
                return Ok(format!("{value} (percentage fraction)"));
            }
            Some(value)
        }
        Some("date") => Some(
            cell.attribute((OFFICE, "date-value"))
                .context("missing date")?,
        ),
        Some("time") => Some(
            cell.attribute((OFFICE, "time-value"))
                .context("missing duration")?,
        ),
        Some("boolean") => Some(match cell.attribute((OFFICE, "boolean-value")) {
            Some("1" | "true") => "TRUE",
            Some("0" | "false") => "FALSE",
            _ => anyhow::bail!("invalid ODS boolean"),
        }),
        _ => {
            out.warn(Warning::UnsupportedPart);
            None
        }
    };
    Ok(value.unwrap_or_default().to_owned())
}
