//! PowerPoint order comes from the presentation, never the part name.
//! Only read slide-local text in supported shapes and physical table cells.
use super::*;

mod drawing;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
struct Names {
    slide: &'static str,
    drawing: &'static str,
    rel: &'static str,
    table: &'static str,
}

fn namespaces(root: Node<'_, '_>) -> anyhow::Result<Names> {
    ensure!(root.tag_name().name() == "presentation");
    Ok(match root.tag_name().namespace() {
        Some("http://schemas.openxmlformats.org/presentationml/2006/main") => Names {
            slide: "http://schemas.openxmlformats.org/presentationml/2006/main",
            drawing: "http://schemas.openxmlformats.org/drawingml/2006/main",
            rel: "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
            table: "http://schemas.openxmlformats.org/drawingml/2006/table",
        },
        Some("http://purl.oclc.org/ooxml/presentationml/main") => Names {
            slide: "http://purl.oclc.org/ooxml/presentationml/main",
            drawing: "http://purl.oclc.org/ooxml/drawingml/main",
            rel: "http://purl.oclc.org/ooxml/officeDocument/relationships",
            table: "http://purl.oclc.org/ooxml/drawingml/table",
        },
        _ => anyhow::bail!("unsupported presentation namespace"),
    })
}

fn number(value: Option<&str>) -> anyhow::Result<u32> {
    let raw = value.context("missing PowerPoint ID")?;
    let n = raw.parse::<u32>()?;
    ensure!(n > 0 && n.to_string() == raw, "invalid PowerPoint ID");
    Ok(n)
}

fn flag(node: Node<'_, '_>, key: &str, default: bool) -> anyhow::Result<bool> {
    Ok(match node.attribute(key) {
        None => default,
        Some("0" | "false") => false,
        Some("1" | "true") => true,
        _ => anyhow::bail!("invalid PowerPoint visibility"),
    })
}

fn one<'a, 'b>(parent: Node<'a, 'b>, ns: &str, tag: &str) -> anyhow::Result<Node<'a, 'b>> {
    let mut items = parent.children().filter(|n| n.has_tag_name((ns, tag)));
    let node = items.next().context("missing PowerPoint element")?;
    ensure!(items.next().is_none(), "ambiguous PowerPoint element");
    Ok(node)
}

fn relationships<'a, 'b>(root: Node<'a, 'b>) -> anyhow::Result<BTreeMap<&'a str, Node<'a, 'b>>> {
    ensure!(root.has_tag_name((PACKAGE, "Relationships")));
    let mut links = BTreeMap::new();
    for node in root.children().filter(Node::is_element) {
        ensure!(node.has_tag_name((PACKAGE, "Relationship")));
        let id = node.attribute("Id").context("missing relationship ID")?;
        ensure!(
            !id.is_empty() && links.insert(id, node).is_none(),
            "ambiguous relationship"
        );
    }
    Ok(links)
}

fn local<'a>(node: Node<'a, '_>) -> anyhow::Result<&'a str> {
    ensure!(
        node.attribute("TargetMode").is_none_or(|m| m == "Internal"),
        "external slide"
    );
    node.attribute("Target").context("missing PowerPoint part")
}

pub(super) fn read(
    archive: &mut Archive<'_>,
    names: &BTreeSet<String>,
    out: &mut Records,
) -> anyhow::Result<()> {
    let presentation = part(archive, "ppt/presentation.xml")?;
    let doc = xml(&presentation)?;
    let root = doc.root_element();
    let ns = namespaces(root)?;
    let package = part(archive, "_rels/.rels")?;
    let package = xml(&package)?;
    let roots = relationships(package.root_element())?;
    let main = format!("{}/officeDocument", ns.rel);
    let mut decks = roots
        .values()
        .filter(|n| n.attribute("Type") == Some(main.as_str()));
    let deck = local(*decks.next().context("missing presentation relationship")?)?;
    ensure!(
        matches!(deck, "ppt/presentation.xml" | "/ppt/presentation.xml") && decks.next().is_none(),
        "ambiguous presentation"
    );
    let source = part(archive, "ppt/_rels/presentation.xml.rels")?;
    let doc = xml(&source)?;
    let links = relationships(doc.root_element())?;
    let kind = format!("{}/slide", ns.rel);
    let mut parts = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut order = Vec::new();
    for slide in one(root, ns.slide, "sldIdLst")?
        .children()
        .filter(Node::is_element)
    {
        ensure!(
            slide.has_tag_name((ns.slide, "sldId")),
            "unknown slide reference"
        );
        ensure!(
            ids.insert(number(slide.attribute("id"))?),
            "duplicate slide ID"
        );
        let key = slide
            .attribute((ns.rel, "id"))
            .context("missing slide relationship")?;
        let link = *links.get(key).context("unresolved slide relationship")?;
        ensure!(
            link.attribute("Type") == Some(kind.as_str()),
            "wrong slide relationship"
        );
        let path = local(link)?;
        let target = path.strip_prefix("/ppt/").unwrap_or(path);
        let part_id = number(
            target
                .strip_prefix("slides/slide")
                .and_then(|s| s.strip_suffix(".xml")),
        )?;
        ensure!(
            parts.insert(format!("ppt/{target}")),
            "duplicate slide part"
        );
        ensure!(
            names.contains(&format!("ppt/{target}")),
            "missing slide part"
        );
        order.push(part_id);
    }
    ensure!(!order.is_empty(), "empty presentation");
    if names.iter().any(|name| {
        (name.starts_with("ppt/slides/slide") && name.ends_with(".xml") && !parts.contains(name))
            || name.starts_with("ppt/notesSlides/")
            || name.starts_with("ppt/comments/")
    }) {
        out.warn(Warning::UnsupportedPart);
    }
    for (index, part_id) in order.into_iter().enumerate() {
        if out.full {
            break;
        }
        let source = part(archive, &format!("ppt/slides/slide{part_id}.xml"))?;
        let slide = xml(&source)?;
        let root = slide.root_element();
        ensure!(root.has_tag_name((ns.slide, "sld")));
        if !flag(root, "show", true)? {
            out.warn(Warning::UnsupportedPart);
            continue;
        }
        let tree = one(one(root, ns.slide, "cSld")?, ns.slide, "spTree")?;
        drawing::read(
            tree,
            &ns,
            &format!("Slide {} / part {part_id}", index + 1),
            out,
        )?;
    }
    Ok(())
}
