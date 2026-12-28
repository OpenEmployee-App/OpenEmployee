//! A conservative UTF-8 EML subset. Field names and MIME part numbers
//! determine locations; attachments never become message body records.
use super::{Method, Records, Warning, html};
use anyhow::{Context, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::collections::BTreeMap;

const FIELDS: [&str; 6] = ["From", "To", "Date", "Subject", "Message-ID", "In-Reply-To"];
const MAX_PARTS: usize = 64;
const MAX_DEPTH: usize = 4;

pub(super) fn read(raw: &str, out: &mut Records) -> anyhow::Result<()> {
    let message = raw.replace("\r\n", "\n");
    ensure!(!message.contains('\r'), "invalid EML line ending");
    let mut count = 0;
    part(&message, "Message", 0, "text/plain", &mut count, out)
}

fn headers(raw: &str) -> anyhow::Result<BTreeMap<String, String>> {
    ensure!(raw.len() <= 32_768, "message headers too large");
    let mut fields = BTreeMap::new();
    let unfolded = raw.replace("\n ", " ").replace("\n\t", " ");
    for line in unfolded.lines() {
        let (key, value) = line.split_once(':').context("malformed message header")?;
        ensure!(
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_graphic()),
            "invalid message header"
        );
        if matches!(
            key.to_ascii_lowercase().as_str(),
            "content-type" | "content-disposition" | "content-transfer-encoding"
        ) || FIELDS.iter().any(|k| k.eq_ignore_ascii_case(key))
        {
            ensure!(
                fields
                    .insert(key.to_ascii_lowercase(), value.trim().to_owned())
                    .is_none(),
                "ambiguous message header"
            );
        }
    }
    Ok(fields)
}

#[derive(Default)]
struct Mime {
    kind: String,
    named: bool,
    boundary: Option<String>,
    charset: Option<String>,
}

fn mime(value: &str) -> anyhow::Result<Mime> {
    let (kind, parameters) = value.split_once(';').unwrap_or((value, ""));
    let mut result = Mime {
        kind: kind.trim().to_ascii_lowercase(),
        ..Default::default()
    };
    let (mut quoted, mut escaped, mut start) = (false, false, 0);
    for (pos, c) in parameters
        .char_indices()
        .chain(std::iter::once((parameters.len(), ';')))
    {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => {
                let pair = parameters[start..pos].trim();
                start = pos + 1;
                if pair.is_empty() {
                    continue;
                }
                let (key, value) = pair.split_once('=').context("invalid MIME parameter")?;
                let key = key.trim().to_ascii_lowercase();
                ensure!(
                    !key.is_empty()
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_-.*".contains(&b)),
                    "invalid MIME parameter name"
                );
                // Include RFC 2231 extended and continued filenames.
                if matches!(key.split('*').next(), Some("name" | "filename")) {
                    result.named = true;
                }
                let raw = value.trim();
                let parameter = raw
                    .strip_prefix('"')
                    .and_then(|n| n.strip_suffix('"'))
                    .unwrap_or(raw);
                if key.split('*').next() == Some("charset") {
                    ensure!(
                        key == "charset" && result.charset.is_none(),
                        "ambiguous MIME charset"
                    );
                    result.charset = Some(parameter.to_ascii_lowercase());
                }
                if key == "boundary" {
                    let boundary = parameter;
                    ensure!(
                        !boundary.is_empty()
                            && boundary.len() <= 70
                            && !boundary.ends_with(' ')
                            && boundary
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b))
                            && result.boundary.is_none(),
                        "invalid MIME boundary"
                    );
                    result.boundary = Some(boundary.to_owned());
                }
            }
            _ => {}
        }
    }
    ensure!(!quoted && !escaped, "unfinished MIME parameter");
    Ok(result)
}

fn part(
    raw: &str,
    location: &str,
    depth: usize,
    default_type: &str,
    count: &mut usize,
    out: &mut Records,
) -> anyhow::Result<()> {
    ensure!(depth <= MAX_DEPTH, "MIME nesting limit");
    let (head, body) = if let Some(body) = raw.strip_prefix('\n') {
        ("", body)
    } else {
        raw.split_once("\n\n").context("missing message body")?
    };
    let fields = headers(head)?;
    let field = |key: &str| fields.get(key).map(String::as_str);
    let content = mime(field("content-type").unwrap_or(default_type))?;
    let disposition = mime(field("content-disposition").unwrap_or("inline"))?;
    if disposition.kind != "inline"
        || disposition.named
        || content.named
        || content.kind.starts_with("message/")
    {
        out.warn(Warning::ExcludedAttachment);
        return Ok(());
    }
    if depth == 0 {
        for name in FIELDS {
            if let Some(value) = field(&name.to_ascii_lowercase()) {
                out.text(Method::Email, format!("Message / {name}"), value.into());
            }
        }
    }
    let transfer = field("content-transfer-encoding")
        .unwrap_or("8bit")
        .to_ascii_lowercase();
    if content.kind.starts_with("multipart/") {
        ensure!(
            matches!(transfer.as_str(), "8bit" | "7bit"),
            "unsupported multipart encoding"
        );
        let delimiter = format!("--{}", content.boundary.context("missing MIME boundary")?);
        let end = format!("{delimiter}--");
        let default_type = if content.kind == "multipart/digest" {
            "message/rfc822"
        } else {
            "text/plain"
        };
        let mut last = None;
        let mut index = 0;
        let mut offset = 0;
        for line in body.split_inclusive('\n') {
            let next = offset + line.len();
            let label = line.trim_end_matches(['\n', ' ', '\t']);
            if label == delimiter || label == end {
                if let Some(start) = last {
                    *count += 1;
                    ensure!(*count <= MAX_PARTS, "MIME part limit");
                    index += 1;
                    let section = &body[start..offset];
                    // The line break preceding a delimiter belongs to it.
                    let section = if section.ends_with("\n\n") {
                        section
                    } else {
                        section.strip_suffix('\n').unwrap_or(section)
                    };
                    part(
                        section,
                        &format!("{location} / part {index}"),
                        depth + 1,
                        default_type,
                        count,
                        out,
                    )?;
                }
                if label == end {
                    ensure!(index > 0, "empty multipart message");
                    return Ok(());
                }
                last = Some(next);
            }
            offset = next;
        }
        anyhow::bail!("unfinished message");
    }
    let charset = content.charset.as_deref().unwrap_or("utf-8");
    if !matches!(content.kind.as_str(), "text/plain" | "text/html")
        || !matches!(charset, "utf-8" | "utf8" | "us-ascii" | "ascii")
    {
        out.warn(Warning::UnsupportedPart);
        return Ok(());
    }
    if out.full {
        return Ok(());
    }
    let decoded = decode(body, &transfer)?;
    if matches!(charset, "ascii" | "us-ascii") || transfer == "7bit" {
        ensure!(decoded.is_ascii(), "non-ASCII message part");
    }
    if content.kind == "text/html" {
        html(&decoded, location, out)?;
    } else {
        out.text(Method::Email, format!("{location} / body"), decoded);
    }
    Ok(())
}

fn decode(body: &str, transfer: &str) -> anyhow::Result<String> {
    Ok(match transfer {
        "7bit" | "8bit" => body.to_owned(),
        "base64" => {
            String::from_utf8(STANDARD.decode(body.split_whitespace().collect::<String>())?)?
        }
        "quoted-printable" => {
            let body = body.replace("=\n", "");
            let mut bytes = body.bytes();
            let mut result = Vec::new();
            while let Some(byte) = bytes.next() {
                if byte == b'=' {
                    let pair = [
                        bytes.next().context("bad encoding")?,
                        bytes.next().context("bad encoding")?,
                    ];
                    ensure!(
                        pair.iter().all(u8::is_ascii_hexdigit),
                        "invalid quoted-printable byte"
                    );
                    result.push(u8::from_str_radix(std::str::from_utf8(&pair)?, 16)?);
                } else {
                    result.push(byte);
                }
            }
            String::from_utf8(result)?
        }
        _ => anyhow::bail!("unsupported transfer encoding"),
    })
}
