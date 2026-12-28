use super::*;

pub(super) fn read(
    tree: Node<'_, '_>,
    ns: &Names,
    place: &str,
    out: &mut Records,
) -> anyhow::Result<()> {
    Slide {
        ns,
        place,
        out,
        ids: BTreeSet::new(),
    }
    .group(tree, 0)
}

struct Slide<'a> {
    ns: &'a Names,
    place: &'a str,
    out: &'a mut Records,
    ids: BTreeSet<u32>,
}

impl Slide<'_> {
    fn shape(&mut self, item: Node<'_, '_>, properties: &str) -> anyhow::Result<Option<u32>> {
        let p = self.ns.slide;
        let info = one(one(item, p, properties)?, p, "cNvPr")?;
        let id = number(info.attribute("id"))?;
        ensure!(self.ids.insert(id), "duplicate PowerPoint shape ID");
        if flag(info, "hidden", false)? {
            self.out.warn(Warning::UnsupportedPart);
            return Ok(None);
        }
        Ok(Some(id))
    }

    fn group(&mut self, tree: Node<'_, '_>, depth: usize) -> anyhow::Result<()> {
        ensure!(depth <= 32, "PowerPoint group nesting limit");
        if self.shape(tree, "nvGrpSpPr")?.is_none() {
            return Ok(());
        }
        let p = self.ns.slide;
        for item in tree.children().filter(Node::is_element) {
            if self.out.full {
                break;
            }
            if item.has_tag_name((p, "sp")) {
                let Some(id) = self.shape(item, "nvSpPr")? else {
                    continue;
                };
                if item.children().any(|n| n.has_tag_name((p, "txBody"))) {
                    self.paragraphs(
                        one(item, p, "txBody")?,
                        &format!("{} / shape {id}", self.place),
                    )?;
                }
            } else if item.has_tag_name((p, "grpSp")) {
                self.group(item, depth + 1)?;
            } else if item.has_tag_name((p, "graphicFrame")) {
                if let Some(id) = self.shape(item, "nvGraphicFramePr")? {
                    self.table(item, id)?;
                }
            } else if !item.has_tag_name((p, "nvGrpSpPr")) && !item.has_tag_name((p, "grpSpPr")) {
                // Alternate renderings, media and unsupported shapes are not
                // ordinary visible slide text. Never search their descendants.
                self.out.warn(Warning::UnsupportedPart);
            }
        }
        Ok(())
    }

    fn table(&mut self, frame: Node<'_, '_>, id: u32) -> anyhow::Result<()> {
        let a = self.ns.drawing;
        let data = one(one(frame, a, "graphic")?, a, "graphicData")?;
        if data.attribute("uri") != Some(self.ns.table) {
            self.out.warn(Warning::UnsupportedPart);
            return Ok(());
        }
        let table = one(data, a, "tbl")?;
        for (r, row) in table
            .children()
            .filter(|n| n.has_tag_name((a, "tr")))
            .enumerate()
        {
            for (c, cell) in row
                .children()
                .filter(|n| n.has_tag_name((a, "tc")))
                .enumerate()
            {
                if self.out.full {
                    return Ok(());
                }
                if flag(cell, "hMerge", false)? || flag(cell, "vMerge", false)? {
                    self.out.warn(Warning::UnsupportedPart);
                    continue;
                }
                if cell.children().any(|n| n.has_tag_name((a, "txBody"))) {
                    self.paragraphs(
                        one(cell, a, "txBody")?,
                        &format!(
                            "{} / shape {id} / row {} / cell {}",
                            self.place,
                            r + 1,
                            c + 1
                        ),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn paragraphs(&mut self, body: Node<'_, '_>, place: &str) -> anyhow::Result<()> {
        let a = self.ns.drawing;
        'paragraph: for (i, paragraph) in body
            .children()
            .filter(|n| n.has_tag_name((a, "p")))
            .enumerate()
        {
            if self.out.full {
                break;
            }
            let mut text = String::new();
            for item in paragraph.children().filter(Node::is_element) {
                if item.has_tag_name((a, "r")) {
                    let value = one(item, a, "t")?;
                    ensure!(
                        value.children().all(|n| n.is_text()),
                        "invalid PowerPoint run"
                    );
                    for chunk in value.children() {
                        text.push_str(chunk.text().unwrap_or_default());
                    }
                } else if item.has_tag_name((a, "br")) {
                    text.push('\n');
                } else if !item.has_tag_name((a, "pPr")) && !item.has_tag_name((a, "endParaRPr")) {
                    // A field (date/number/etc.) can hold an outdated value.
                    // Dropping only the field could join its neighbors.
                    self.out.warn(Warning::UnsupportedPart);
                    continue 'paragraph;
                }
            }
            self.out.text(
                Method::Office,
                format!("{place} / paragraph {}", i + 1),
                text,
            );
        }
        Ok(())
    }
}
