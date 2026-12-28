use super::*;
pub(super) use openemployee_domain::calculation::column;
use scraper::{Html, Selector};

mod email;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod email_tests;
mod fields;

pub(super) fn read(format: &str, bytes: &[u8], out: &mut Records) -> anyhow::Result<()> {
    ensure!(!bytes.contains(&0));
    let raw = std::str::from_utf8(bytes)?.trim_start_matches('\u{feff}');
    match format {
        "csv" | "tsv" => {
            let mut csv = csv::ReaderBuilder::new()
                .has_headers(false)
                .delimiter(if format == "csv" { b',' } else { b'\t' })
                .from_reader(raw.as_bytes());
            for (i, row) in csv.records().enumerate() {
                let row = row?;
                ensure!(row.len() <= 256);
                let cells = row
                    .iter()
                    .enumerate()
                    .map(|(j, v)| format!("{}: {v}", column(j)))
                    .collect::<Vec<_>>()
                    .join("\t");
                out.text(
                    Method::Table,
                    format!("Row {} / A:{}", i + 1, column(row.len().saturating_sub(1))),
                    cells,
                );
                if out.full {
                    break;
                }
            }
        }
        "json" | "jsonl" => fields::read(format, bytes, out)?,
        "html" | "htm" => html(raw, "HTML", out)?,
        "eml" => email::read(raw, out)?,
        "txt" | "md" => {
            let mut section = String::new();
            for (i, line) in raw.lines().enumerate() {
                if format == "md" && line.starts_with('#') {
                    section = line
                        .trim_start_matches('#')
                        .trim()
                        .chars()
                        .take(96)
                        .collect();
                }
                let mut loc = format!("Line {}", i + 1);
                if !section.is_empty() {
                    loc.push_str(" / ");
                    loc.push_str(&section)
                }
                out.text(Method::Native, loc, line.to_owned());
                if out.full {
                    break;
                }
            }
        }
        _ => anyhow::bail!("unsupported file format"),
    }
    Ok(())
}

fn html(raw: &str, prefix: &str, out: &mut Records) -> anyhow::Result<()> {
    ensure!(raw.len() <= 2 * 1024 * 1024);
    let page = Html::parse_document(raw);
    let selector = Selector::parse("body").map_err(|_| anyhow::anyhow!("invalid selector"))?;
    let body = page.select(&selector).next().context("missing body")?;
    let mut index = 0;
    let mut heading = String::new();
    for chunk in body.descendants().filter(|n| n.value().is_text()) {
        let value = chunk.value().as_text().context("text")?.trim();
        if value.is_empty() {
            continue;
        }
        let mut visible = true;
        let mut is_heading = false;
        for ancestor in chunk.ancestors().take(128) {
            let Some(el) = ancestor.value().as_element() else {
                continue;
            };
            if matches!(
                el.name(),
                "script" | "style" | "template" | "noscript" | "svg" | "iframe" | "object" | "form"
            ) || el.attr("hidden").is_some()
                || el.attr("aria-hidden") == Some("true")
            {
                visible = false;
                break;
            }
            is_heading |= matches!(el.name(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
        }
        if chunk.ancestors().take(129).count() > 128 {
            anyhow::bail!("HTML nesting limit")
        }
        if !visible {
            continue;
        }
        if is_heading {
            heading = value.chars().take(96).collect()
        }
        index += 1;
        let mut loc = format!("{prefix} / text {index}");
        if !heading.is_empty() {
            loc.push_str(" / ");
            loc.push_str(&heading)
        }
        out.text(Method::Html, loc, value.into());
        if out.full {
            break;
        }
    }
    Ok(())
}
