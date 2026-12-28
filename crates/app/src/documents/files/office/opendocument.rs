//! Read only body text. A nested annotation, cached field or presentation
//! note must never become part of the surrounding paragraph's quotation.
use super::*;
use openemployee_store::file::OpenDocumentOrigin;

const OFFICE: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const TEXT: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const DRAW: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const TABLE: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const STYLE: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const PRESENTATION: &str = "urn:oasis:names:tc:opendocument:xmlns:presentation:1.0";

fn hidden(n: Node<'_, '_>) -> bool {
    n.attributes().any(|a| match a.name() {
        "visibility" => a.value() != "visible",
        "display" => !matches!(a.value(), "true" | "1" | "always"),
        "is-hidden" => !matches!(a.value(), "false" | "0"),
        "condition" => true,
        _ => false,
    })
}

#[derive(Default)]
struct Styles {
    parents: BTreeMap<String, BTreeSet<String>>,
    omitted: BTreeSet<String>,
}

impl Styles {
    fn load(&mut self, doc: &roxmltree::Document<'_>) {
        for style in doc
            .descendants()
            .filter(|n| n.has_tag_name((STYLE, "style")))
        {
            let Some(name) = style.attribute((STYLE, "name")) else {
                continue;
            };
            if style.children().any(hidden) {
                self.omitted.insert(name.into());
            }
            if let Some(parent) = style.attribute((STYLE, "parent-style-name")) {
                self.parents
                    .entry(name.into())
                    .or_default()
                    .insert(parent.into());
            }
        }
    }

    fn includes(&self, node: Node<'_, '_>) -> bool {
        !hidden(node)
            && !node
                .attributes()
                .any(|attr| attr.name() == "style-name" && self.omitted.contains(attr.value()))
    }

    fn resolve(&mut self) -> anyhow::Result<()> {
        // Family name collisions can only suppress additional content.
        for _ in 0..32 {
            let mut changed = false;
            for (name, parents) in &self.parents {
                if !self.omitted.contains(name) && !parents.is_disjoint(&self.omitted) {
                    self.omitted.insert(name.clone());
                    changed = true;
                }
            }
            if !changed {
                return Ok(());
            }
        }
        anyhow::bail!("excessive OpenDocument style inheritance")
    }
}

fn paragraph(
    n: Node<'_, '_>,
    styles: &Styles,
    text: &mut String,
    spaces: &mut usize,
    depth: u8,
) -> anyhow::Result<bool> {
    ensure!(depth < 32, "excessive OpenDocument text nesting");
    for child in n.children() {
        if child.is_text() {
            text.push_str(child.text().unwrap_or_default());
            continue;
        }
        if !child.is_element() {
            continue;
        }
        if !styles.includes(child) || child.tag_name().namespace() != Some(TEXT) {
            return Ok(false);
        }
        match child.tag_name().name() {
            "span" | "a" => {
                if !paragraph(child, styles, text, spaces, depth + 1)? {
                    return Ok(false);
                }
            }
            "tab" => text.push('\t'),
            "line-break" => text.push('\n'),
            "s" => {
                let count = child
                    .attribute((TEXT, "c"))
                    .unwrap_or("1")
                    .parse::<usize>()?;
                ensure!((1..=16_384).contains(&count));
                *spaces += count;
                ensure!(*spaces <= 1_048_576, "excessive OpenDocument whitespace");
                text.extend(std::iter::repeat_n(' ', count));
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

fn omitted(node: Node<'_, '_>, styles: &Styles) -> bool {
    !styles.includes(node)
        || node.has_tag_name((OFFICE, "annotation"))
        || node.has_tag_name((PRESENTATION, "notes"))
        || node.has_tag_name((TABLE, "covered-table-cell"))
        || node.has_tag_name((DRAW, "object"))
        || node.has_tag_name((DRAW, "object-ole"))
        || node.has_tag_name((DRAW, "plugin"))
        || node.has_tag_name((TEXT, "tracked-changes"))
        || node.has_tag_name((TEXT, "note"))
        || node.has_tag_name((TEXT, "hidden-text"))
        || node.has_tag_name((TEXT, "hidden-paragraph"))
        || node.has_tag_name((TEXT, "deletion"))
        || node.has_tag_name((TEXT, "conditional-text"))
}

pub(super) fn read(
    format: &str,
    archive: &mut Archive<'_>,
    names: &BTreeSet<String>,
    out: &mut Records,
) -> anyhow::Result<()> {
    let presentation = format == "odp";
    let kind = if presentation { "presentation" } else { "text" };
    if names.contains("mimetype") {
        ensure!(
            part(archive, "mimetype")? == format!("application/vnd.oasis.opendocument.{kind}"),
            "wrong OpenDocument type"
        );
    }
    let mut styles = Styles::default();
    if names.contains("styles.xml") {
        styles.load(&xml(&part(archive, "styles.xml")?)?);
    }
    let source = part(archive, "content.xml")?;
    let doc = xml(&source)?;
    styles.load(&doc);
    styles.resolve()?;
    let root = doc.root_element();
    ensure!(root.has_tag_name((OFFICE, "document-content")));
    let mut bodies = root.children().filter(|n| n.has_tag_name((OFFICE, "body")));
    let body = bodies.next().context("missing OpenDocument body")?;
    ensure!(bodies.next().is_none());
    let mut items = body.children().filter(Node::is_element);
    let item = items.next().context("missing OpenDocument content")?;
    ensure!(items.next().is_none() && item.has_tag_name((OFFICE, kind)));
    let mut slide = 0;
    let mut number = 0;
    let mut spaces = 0;
    for node in item.descendants().filter(Node::is_element) {
        if node.has_tag_name((DRAW, "page")) && node.parent() == Some(item) {
            slide += 1;
        }
        if !node.has_tag_name((TEXT, "p")) && !node.has_tag_name((TEXT, "h")) {
            continue;
        }
        number += 1;
        ensure!(
            node.ancestors().take(129).count() <= 128,
            "excessive OpenDocument nesting"
        );
        let ancestors = || node.ancestors().take_while(|n| *n != body);
        let page = ancestors().find(|n| n.has_tag_name((DRAW, "page")));
        if (presentation && page.is_none_or(|n| n.parent() != Some(item)))
            || ancestors().any(|a| omitted(a, &styles))
            || ancestors()
                .skip(1)
                .any(|a| a.has_tag_name((TEXT, "p")) || a.has_tag_name((TEXT, "h")))
        {
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        if ancestors().any(|n| n.attributes().any(|a| a.name() == "formula")) {
            out.warn(Warning::SkippedFormula);
            continue;
        }
        let mut text = String::new();
        if !paragraph(node, &styles, &mut text, &mut spaces, 0)? {
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        let caption = ancestors()
            .find_map(|n| {
                if n.has_tag_name((TABLE, "table")) {
                    n.attribute((TABLE, "name"))
                } else if n.has_tag_name((DRAW, "page")) {
                    n.attribute((DRAW, "name"))
                } else {
                    None
                }
            })
            .unwrap_or("Document");
        let mut fragment = Fragment::new(
            Method::Office,
            format!("{caption} / paragraph {number}"),
            text,
        );
        fragment.odf = Some(OpenDocumentOrigin {
            paragraph: number,
            slide: presentation.then_some(slide),
        });
        out.push(fragment);
        if out.full {
            break;
        }
    }
    Ok(())
}
