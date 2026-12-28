//! One inert worksheet reader for private previews and FILE imports.
use super::{Archive, Text, part, xml};
use anyhow::{Context, ensure};
use openemployee_domain::calculation::worksheet_address;
use roxmltree::Node;
use std::collections::BTreeSet;

pub(super) trait Output {
    fn sheet(&mut self, name: &str);
    fn cell(&mut self, sheet: &str, address: &str, value: &str);
    fn formula(&mut self, address: &str);
    fn end_row(&mut self);
    fn omitted(&mut self);
    fn full(&self) -> bool;
}

impl Output for Text {
    fn sheet(&mut self, name: &str) {
        self.push("[Sheet: ");
        self.push(name);
        self.push("]\n");
    }
    fn cell(&mut self, _: &str, address: &str, value: &str) {
        self.push(address);
        self.push(": ");
        self.push(value);
        self.push("\t");
    }
    fn formula(&mut self, address: &str) {
        self.cell("", address, "[formula]");
    }
    fn end_row(&mut self) {
        self.push("\n");
    }
    fn omitted(&mut self) {}
    fn full(&self) -> bool {
        self.truncated
    }
}

fn named(n: Node<'_, '_>, name: &str) -> bool {
    n.has_tag_name(name)
        && n.tag_name().namespace() == n.document().root_element().tag_name().namespace()
}

fn flag(n: Node<'_, '_>, key: &str) -> anyhow::Result<Option<bool>> {
    Ok(match n.attribute(key) {
        None => None,
        Some("true" | "1") => Some(true),
        Some("false" | "0") => Some(false),
        _ => anyhow::bail!("invalid worksheet visibility"),
    })
}

fn zero(n: Node<'_, '_>, key: &str) -> anyhow::Result<bool> {
    let Some(value) = n.attribute(key) else {
        return Ok(false);
    };
    let width = value.parse::<f64>()?;
    ensure!(
        width.is_finite() && width >= 0.0,
        "invalid worksheet dimension"
    );
    Ok(width == 0.0)
}

fn plain(node: Node<'_, '_>) -> String {
    // Phonetic guides and extension metadata can contain their own text.
    node.children()
        .flat_map(|child| {
            let one = named(child, "t").then(|| child.text()).flatten();
            one.into_iter().chain(
                child
                    .children()
                    .filter(move |n| named(child, "r") && named(*n, "t"))
                    .filter_map(|n| n.text()),
            )
        })
        .collect()
}

fn address(raw: &str) -> anyhow::Result<(usize, usize)> {
    worksheet_address(raw).context("invalid worksheet address")
}

struct Range {
    start: (usize, usize),
    end: (usize, usize),
}

impl Range {
    fn read(value: &str) -> anyhow::Result<Self> {
        let (from, to) = value.split_once(':').unwrap_or((value, value));
        let (start, end) = (address(from)?, address(to)?);
        ensure!(
            start.0 <= end.0 && start.1 <= end.1,
            "reversed worksheet range"
        );
        Ok(Self { start, end })
    }

    fn contains(&self, (col, row): (usize, usize)) -> bool {
        (self.start.0..=self.end.0).contains(&col) && (self.start.1..=self.end.1).contains(&row)
    }
}

fn worksheet(
    source: &str,
    title: &str,
    shared: &[String],
    out: &mut impl Output,
) -> anyhow::Result<()> {
    let doc = xml(source)?;
    let root = doc.root_element();
    ensure!(named(root, "worksheet"), "invalid worksheet");
    let mut data = root.children().filter(|n| named(*n, "sheetData"));
    let data = data
        .next()
        .filter(|_| data.next().is_none())
        .context("expected one worksheet grid")?;
    let mut hidden = vec![false; 16_385];
    let mut hidden_ranges = 0;
    for col in root
        .children()
        .filter(|n| named(*n, "cols"))
        .flat_map(|n| n.children())
        .filter(|n| named(*n, "col"))
    {
        if flag(col, "hidden")? == Some(true) || zero(col, "width")? {
            let min = col
                .attribute("min")
                .context("column start")?
                .parse::<usize>()?;
            let max = col
                .attribute("max")
                .context("column end")?
                .parse::<usize>()?;
            hidden_ranges += 1;
            ensure!(
                min > 0 && min <= max && max <= 16_384 && hidden_ranges <= 1024,
                "invalid hidden columns"
            );
            hidden[min..=max].fill(true);
            out.omitted();
        }
    }
    let zero_height = root
        .children()
        .find(|n| named(*n, "sheetFormatPr"))
        .map(|n| flag(n, "zeroHeight"))
        .transpose()?
        .flatten()
        == Some(true);
    let rows = || data.children().filter(|n| named(*n, "row"));
    // Find the whole result rectangle before emitting a cell. The only
    // formula element can be in a hidden row or column.
    let mut ranges = Vec::new();
    for cell in rows()
        .flat_map(|row| row.children())
        .filter(|n| named(*n, "c"))
    {
        for f in cell.children().filter(|n| named(*n, "f")) {
            if let Some(reference) = f.attribute("ref") {
                let range = Range::read(reference)?;
                ensure!(
                    range.contains(address(cell.attribute("r").context("formula address")?)?)
                        && ranges.len() < 1024,
                    "invalid formula range"
                );
                ranges.push(range);
            } else {
                ensure!(
                    !matches!(f.attribute("t"), Some("array" | "dataTable")),
                    "formula range required"
                );
            }
        }
    }
    out.sheet(title);
    let mut previous = 0;
    for row in rows() {
        let mut cells = row.children().filter(|n| named(*n, "c")).peekable();
        let index = if let Some(value) = row.attribute("r") {
            let n = value.parse::<usize>()?;
            ensure!(n.to_string() == value, "noncanonical row");
            n
        } else if let Some(cell) = cells.peek() {
            address(cell.attribute("r").context("cell address")?)?.1
        } else {
            previous + 1
        };
        ensure!(
            index > previous && index <= 1_048_576,
            "invalid or repeated row"
        );
        previous = index;
        let omitted = flag(row, "hidden")?.unwrap_or(zero_height && row.attribute("ht").is_none())
            || zero(row, "ht")?;
        if omitted {
            out.omitted();
        }
        let mut last = 0;
        for cell in cells {
            let a = cell.attribute("r").context("cell address")?;
            let (x, y) = address(a)?;
            ensure!(y == index && x > last, "inconsistent or duplicate cell");
            last = x;
            if omitted || hidden[x] {
                continue;
            }
            if cell.children().any(|n| named(n, "f")) || ranges.iter().any(|r| r.contains((x, y))) {
                out.formula(a);
                continue;
            }
            let mut values = cell.children().filter(|n| named(*n, "v"));
            let raw = values.next().and_then(|v| v.text()).unwrap_or_default();
            ensure!(values.next().is_none(), "multiple cell values");
            match cell.attribute("t") {
                Some("s") => out.cell(
                    title,
                    a,
                    shared
                        .get(raw.parse::<usize>()?)
                        .context("shared string index")?,
                ),
                Some("inlineStr") => {
                    let mut runs = cell.children().filter(|n| named(*n, "is"));
                    let text = runs.next().map(plain).unwrap_or_default();
                    ensure!(runs.next().is_none(), "multiple inline strings");
                    out.cell(title, a, &text);
                }
                Some("b") => out.cell(
                    title,
                    a,
                    match raw {
                        "1" => "TRUE",
                        "0" => "FALSE",
                        _ => anyhow::bail!("invalid boolean"),
                    },
                ),
                None | Some("n" | "d") => out.cell(title, a, raw),
                Some("str") => out.formula(a),
                _ => out.omitted(),
            }
            if out.full() {
                return Ok(());
            }
        }
        if !omitted {
            out.end_row();
        }
        if out.full() {
            break;
        }
    }
    Ok(())
}

pub(super) fn read(
    archive: &mut Archive<'_>,
    limit: usize,
    out: &mut impl Output,
) -> anyhow::Result<()> {
    let body = part(archive, "xl/workbook.xml")?;
    let book = xml(&body)?;
    let root = book.root_element();
    ensure!(named(root, "workbook"), "invalid workbook");
    let mut lists = root.children().filter(|n| named(*n, "sheets"));
    let sheets = lists.next().unwrap_or(root);
    ensure!(lists.next().is_none(), "ambiguous sheet list");
    let rels = part(archive, "xl/_rels/workbook.xml.rels")?;
    let links = xml(&rels)?;
    let mut shared = Vec::new();
    if archive
        .file_names()
        .any(|n| n.is_ok_and(|name| name == "xl/sharedStrings.xml"))
    {
        let s = part(archive, "xl/sharedStrings.xml")?;
        let doc = xml(&s)?;
        ensure!(named(doc.root_element(), "sst"), "invalid shared strings");
        // CT_Sst is a sequence of items followed by one optional extension
        // list. Descendant strings in that list never get a cell index.
        let mut extensions = false;
        for item in doc.root_element().children().filter(Node::is_element) {
            ensure!(
                !extensions,
                "unexpected item after shared string extensions"
            );
            if named(item, "extLst") {
                extensions = true;
            } else {
                ensure!(named(item, "si"), "unsupported shared string item");
                shared.push(plain(item));
            }
        }
    }
    let mut visited = BTreeSet::new();
    let mut titles = BTreeSet::new();
    for sheet in sheets.children().filter(|n| named(*n, "sheet")) {
        if sheet.attribute("state").is_some_and(|v| v != "visible") {
            out.omitted();
            continue;
        }
        let title = sheet.attribute("name").context("missing sheet name")?;
        ensure!(
            !title.is_empty()
                && title.len() <= 480
                && title.split_whitespace().collect::<Vec<_>>().join(" ") == title
                && titles.insert(title.to_lowercase()),
            "ambiguous worksheet name"
        );
        let mut ids = sheet.attributes().filter(|a| a.name() == "id");
        let id = ids.next().context("sheet relationship")?.value();
        ensure!(ids.next().is_none(), "ambiguous sheet relationship");
        let mut matches = links
            .root_element()
            .children()
            .filter(|n| named(*n, "Relationship") && n.attribute("Id") == Some(id));
        let link = matches.next().context("sheet link")?;
        ensure!(
            matches.next().is_none()
                && link.attribute("TargetMode").is_none_or(|v| v == "Internal"),
            "invalid relationship"
        );
        let target = link.attribute("Target").context("missing sheet target")?;
        let relative = target.strip_prefix("/xl/").unwrap_or(target);
        let name = relative
            .strip_prefix("worksheets/")
            .and_then(|s| s.strip_suffix(".xml"))
            .context("worksheet location")?;
        ensure!(
            openemployee_domain::valid_id(name) && visited.len() < limit && visited.insert(name),
            "invalid worksheet"
        );
        worksheet(
            &part(archive, &format!("xl/{relative}"))?,
            title,
            &shared,
            out,
        )?;
        if out.full() {
            break;
        }
    }
    Ok(())
}
