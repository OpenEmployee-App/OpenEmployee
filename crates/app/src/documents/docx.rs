//! Word's physical paragraph and cell ordinals are stable within the
//! reviewed package. They do not describe pagination or a rendered grid.
use super::{Archive, Text, part, xml};
use anyhow::{Context, ensure};
use roxmltree::Node;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

pub(super) trait Output {
    fn paragraph(&mut self, locator: String, text: String);
    fn omitted(&mut self);
    fn full(&self) -> bool;
}

impl Output for Text {
    fn paragraph(&mut self, _: String, text: String) {
        if !self.value.is_empty() {
            self.push("\n");
        }
        self.push(&text);
    }
    fn omitted(&mut self) {}
    fn full(&self) -> bool {
        self.truncated
    }
}

pub(super) fn read(archive: &mut Archive<'_>, out: &mut impl Output) -> anyhow::Result<()> {
    let source = part(archive, "word/document.xml")?;
    let doc = xml(&source)?;
    let root = doc.root_element();
    let ns = root
        .tag_name()
        .namespace()
        .context("missing Word namespace")?;
    ensure!(
        root.has_tag_name((ns, "document"))
            && matches!(
                ns,
                "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                    | "http://purl.oclc.org/ooxml/wordprocessingml/main"
            ),
        "invalid Word document"
    );
    let mut bodies = root.children().filter(|n| n.has_tag_name((ns, "body")));
    let body = bodies.next().context("missing Word body")?;
    ensure!(bodies.next().is_none(), "ambiguous Word body");
    let mut reader = Reader { ns, out, fields: 0 };
    let (mut paragraphs, mut tables) = (0, 0);
    for child in body.children().filter(Node::is_element) {
        if reader.out.full() {
            break;
        }
        match reader.tag(child) {
            "p" => {
                paragraphs += 1;
                reader.paragraph(child, format!("Body / paragraph {paragraphs}"))?;
            }
            "tbl" => {
                tables += 1;
                reader.table(child, tables)?;
            }
            "sectPr" => {}
            _ => reader.out.omitted(),
        }
    }
    ensure!(
        reader.out.full() || reader.fields == 0,
        "unfinished Word field"
    );
    Ok(())
}

struct Reader<'a, O> {
    ns: &'a str,
    out: &'a mut O,
    fields: usize,
}

impl<O: Output> Reader<'_, O> {
    fn tag<'a>(&self, n: Node<'_, 'a>) -> &'a str {
        if n.tag_name().namespace() == Some(self.ns) {
            n.tag_name().name()
        } else {
            ""
        }
    }

    fn table(&mut self, table: Node<'_, '_>, number: usize) -> anyhow::Result<()> {
        let mut row = 0;
        for tr in table.children().filter(Node::is_element) {
            if self.out.full() {
                break;
            }
            match self.tag(tr) {
                "tr" => row += 1,
                "tblPr" | "tblGrid" => continue,
                _ => {
                    self.out.omitted();
                    continue;
                }
            }
            if tr
                .children()
                .filter(|n| self.tag(*n) == "trPr")
                .flat_map(|n| n.children())
                .any(|n| self.tag(n) == "del" || self.tag(n) == "hidden" && self.on(n))
            {
                self.out.omitted();
                continue;
            }
            let mut cell = 0;
            for tc in tr.children().filter(Node::is_element) {
                if self.out.full() {
                    break;
                }
                match self.tag(tc) {
                    "tc" => cell += 1,
                    "trPr" | "tblPrEx" => continue,
                    _ => {
                        self.out.omitted();
                        continue;
                    }
                }
                if tc
                    .children()
                    .filter(|n| self.tag(*n) == "tcPr")
                    .flat_map(|n| n.children())
                    .any(|n| {
                        self.tag(n) == "cellDel"
                            || matches!(self.tag(n), "vMerge" | "hMerge")
                                && n.attribute((self.ns, "val")) != Some("restart")
                    })
                {
                    self.out.omitted();
                    continue;
                }
                let mut index = 0;
                for child in tc.children().filter(Node::is_element) {
                    if self.out.full() {
                        break;
                    }
                    match self.tag(child) {
                        "tcPr" => continue,
                        "p" => index += 1,
                        _ => {
                            self.out.omitted();
                            continue;
                        }
                    }
                    self.paragraph(
                        child,
                        format!("Table {number} / row {row} / cell {cell} / paragraph {index}"),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn on(&self, n: Node<'_, '_>) -> bool {
        !matches!(n.attribute((self.ns, "val")), Some("0" | "false" | "off"))
    }

    fn paragraph(&mut self, p: Node<'_, '_>, locator: String) -> anyhow::Result<()> {
        let mut body = String::new();
        self.inline(p, 0, &mut body)?;
        if !body.trim().is_empty() {
            self.out.paragraph(locator, body);
        }
        Ok(())
    }

    fn inline(
        &mut self,
        container: Node<'_, '_>,
        depth: usize,
        body: &mut String,
    ) -> anyhow::Result<()> {
        ensure!(depth <= 16, "Word inline nesting limit");
        for node in container.children().filter(Node::is_element) {
            match self.tag(node) {
                "pPr" | "bookmarkStart" | "bookmarkEnd" | "proofErr" | "commentRangeStart"
                | "commentRangeEnd" => {}
                "r" => self.run(node, body)?,
                "hyperlink" | "ins" | "moveTo" => self.inline(node, depth + 1, body)?,
                _ => self.out.omitted(),
            }
        }
        Ok(())
    }

    fn run(&mut self, run: Node<'_, '_>, body: &mut String) -> anyhow::Result<()> {
        let hidden = run
            .children()
            .filter(|n| self.tag(*n) == "rPr")
            .flat_map(|n| n.children())
            .any(|n| matches!(self.tag(n), "vanish" | "webHidden" | "specVanish") && self.on(n));
        if hidden {
            self.out.omitted();
        }
        for n in run.children().filter(Node::is_element) {
            match self.tag(n) {
                "rPr" | "lastRenderedPageBreak" => {}
                // A complex field may span multiple paragraphs. Neither its
                // instructions nor its cached result are ordinary run text.
                "fldChar" => {
                    self.out.omitted();
                    match n.attribute((self.ns, "fldCharType")) {
                        Some("begin") if self.fields < 16 => self.fields += 1,
                        Some("separate") if self.fields > 0 => {}
                        Some("end") if self.fields > 0 => self.fields -= 1,
                        _ => anyhow::bail!("invalid Word field"),
                    }
                }
                _ if hidden || self.fields > 0 => {}
                "t" => {
                    ensure!(
                        !n.children().any(|child| child.is_element()),
                        "invalid Word text run"
                    );
                    for text in n.children().filter(Node::is_text) {
                        body.push_str(text.text().unwrap_or_default());
                    }
                }
                "tab" => body.push('\t'),
                "br" | "cr" => body.push('\n'),
                "noBreakHyphen" => body.push('\u{2011}'),
                "softHyphen" => body.push('\u{ad}'),
                _ => self.out.omitted(),
            }
        }
        Ok(())
    }
}
