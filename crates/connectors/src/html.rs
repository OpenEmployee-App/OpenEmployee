use super::*;

// This is text extraction, not rendering. No browser, external resources,
// scripts, forms or attachment references are evaluated.
pub(super) fn visible(source: &str) -> Result<String> {
    if source.len() > 512 * 1024 || source.matches('<').count() > 20_000 {
        return Err(Error::ResponseTooLarge);
    }
    let html = scraper::Html::parse_fragment(source);
    let mut text = String::new();
    for node in html.tree.nodes() {
        let Some(s) = node.value().as_text() else {
            continue;
        };
        if node.ancestors().enumerate().any(|(depth, a)| {
            depth >= 64
                || a.value().as_element().is_some_and(|el| {
                    matches!(
                        el.name(),
                        "script"
                            | "style"
                            | "template"
                            | "noscript"
                            | "object"
                            | "svg"
                            | "iframe"
                            | "form"
                            | "head"
                            | "attachment"
                    ) || el.attr("hidden").is_some()
                        || el.attr("aria-hidden") == Some("true")
                })
        }) {
            continue;
        }
        for word in s.split_whitespace() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(word);
        }
    }
    Ok(text)
}
