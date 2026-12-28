use super::*;

/// The isolated reader can see the original token. Save only the source
/// boundaries needed to open the reviewed passages, not the upload.
#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct JsonOrigin {
    pub line: usize,
    pub ranges: Vec<[usize; 2]>,
}

impl JsonOrigin {
    pub(super) fn pointer<'a>(&self, format: &str, locator: &'a str) -> Result<&'a str, Error> {
        let invalid = || Error::Invalid("JSON field path");
        let path = match format {
            "json" => locator.strip_prefix('$'),
            "jsonl" => locator.strip_prefix(&format!("Line {} / $", self.line)),
            _ => None,
        }
        .ok_or_else(invalid)?;
        if (!path.is_empty() && !path.starts_with('/'))
            || path.split('~').skip(1).any(|s| !s.starts_with(['0', '1']))
        {
            return Err(invalid());
        }
        Ok(path)
    }

    pub fn from_literal(line: usize, offset: usize, raw: &str, text: &str) -> Option<Self> {
        let spans = super::super::publish::passage_spans(text);
        let ranges = if raw == text {
            spans
                .into_iter()
                .map(|r| [offset + r.start, offset + r.end])
                .collect()
        } else {
            // A literal "\u00e9" may occupy only two displayed UTF-8 bytes.
            // Walk the two encodings together. Repeated or overlapping text
            // cannot be mapped back by searching for the excerpt.
            let mut boundaries = std::collections::BTreeMap::new();
            for r in &spans {
                boundaries.insert(r.start, 0);
                boundaries.insert(r.end, 0);
            }
            let (mut at, mut source) = (0, 0);
            for (&pos, original) in &mut boundaries {
                while at < pos {
                    let stored = unit(&text.as_bytes()[at..])?;
                    let uploaded = unit(&raw.as_bytes()[source..])?;
                    if at + stored > pos && stored != uploaded {
                        // A boundary inside a shortened escape is ambiguous.
                        return None;
                    }
                    let width = stored.min(pos - at);
                    at += width;
                    source += if width == stored { uploaded } else { width };
                    if source > raw.len() {
                        return None;
                    }
                }
                *original = offset + source;
            }
            if source != raw.len() || at != text.len() {
                return None;
            }
            spans
                .into_iter()
                .map(|r| [boundaries[&r.start], boundaries[&r.end]])
                .collect()
        };
        Some(Self { line, ranges })
    }
}

impl Extraction {
    pub(super) fn validate_fields(&self, file: &FileMetadata, pending: bool) -> Result<(), Error> {
        let is_json = matches!(file.format.as_str(), "json" | "jsonl");
        if self.records.iter().all(|f| f.json.is_none()) && (pending || !is_json) {
            // A review staged by an earlier reader has no original byte positions.
            return Ok(());
        }
        let invalid = || Error::Invalid("JSON field location");
        let mut paths = std::collections::BTreeSet::new();
        let (mut line, mut end) = (1, 0);
        for f in &self.records {
            let field = f.json.as_ref().ok_or_else(invalid)?;
            field.pointer(&file.format, &f.locator)?;
            let spans = super::super::publish::passage_spans(&f.text);
            if f.method != Method::Table
                || !paths.insert(&f.locator)
                || field.line < line
                || field.ranges.len() != spans.len()
                || field.ranges.is_empty()
            {
                return Err(invalid());
            }
            let mut previous = None;
            for (&[start, stop], span) in field.ranges.iter().zip(spans) {
                if start < end
                    || field.line > start.saturating_add(1)
                    || stop > file.bytes
                    || stop.saturating_sub(start) < span.len()
                    || previous.is_some_and(|(a, b)| start <= a || stop <= b)
                {
                    return Err(invalid());
                }
                previous = Some((start, stop));
            }
            line = field.line;
            end = previous.ok_or_else(invalid)?.1;
        }
        Ok(())
    }
}

// Both strings have already passed JSON string decoding. Count a pair of
// escaped UTF-16 surrogates as one scalar, just as UTF-8 does.
fn unit(bytes: &[u8]) -> Option<usize> {
    match bytes {
        [b'\\', b'u', digits @ ..] => {
            let code = u16::from_str_radix(std::str::from_utf8(digits.get(..4)?).ok()?, 16).ok()?;
            Some(if (0xd800..=0xdbff).contains(&code) {
                12
            } else {
                6
            })
        }
        [b'\\', ..] => Some(2),
        [first, ..] => Some(match first {
            0..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return None,
        }),
        [] => None,
    }
}
