//! Read fields in source order. Each borrowed token refers to the actual
//! upload, so identical amounts never depend on a substring search.
use super::*;
use openemployee_store::file::JsonOrigin;
use serde::{
    Deserializer,
    de::{Error, MapAccess, SeqAccess, Visitor},
};
use serde_json::value::RawValue;
use std::collections::BTreeSet;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;

struct Reader<'a> {
    source: &'a str,
    line: usize,
    cursor: usize,
    budget: usize,
    remaining: usize,
    out: &'a mut Records,
}

pub(super) fn read(format: &str, bytes: &[u8], out: &mut Records) -> anyhow::Result<()> {
    let source = std::str::from_utf8(bytes)?;
    let mut reader = Reader {
        source,
        line: 1,
        cursor: 0,
        budget: MAX_BYTES * 8,
        remaining: 65536,
        out,
    };
    let body = source.strip_prefix('\u{feff}').unwrap_or(source);
    if format == "json" {
        reader.visit(serde_json::from_str(body)?, "$", 0)?;
    } else {
        for (index, line) in body.lines().enumerate() {
            if !line.trim().is_empty() {
                reader.visit(
                    serde_json::from_str(line)?,
                    &format!("Line {} / $", index + 1),
                    0,
                )?;
            }
        }
    }
    Ok(())
}

impl Reader<'_> {
    fn visit(&mut self, value: &RawValue, path: &str, depth: usize) -> anyhow::Result<()> {
        let raw = value.get();
        self.remaining = self
            .remaining
            .checked_sub(1)
            .context("JSON value count limit")?;
        ensure!(depth <= 64 && path.len() <= 512, "JSON field path limit");
        // Walking borrowed subtrees must not multiply the file limit by an
        // arbitrary nesting depth.
        self.budget = self
            .budget
            .checked_sub(raw.len())
            .context("JSON complexity limit")?;
        if matches!(raw.as_bytes()[0], b'[' | b'{') {
            return Ok(
                serde_json::Deserializer::from_str(raw).deserialize_any(Children {
                    reader: self,
                    path,
                    depth,
                })?,
            );
        }
        let text = if raw.starts_with('"') {
            serde_json::to_string(&serde_json::from_str::<String>(raw)?)?
        } else {
            raw.to_owned()
        };
        if self.out.full {
            return Ok(());
        }
        if self.out.result.records.len() >= 2048 || self.out.bytes + text.len() > 1024 * 1024 {
            self.out.warn(if self.out.result.records.len() >= 2048 {
                Warning::RecordLimit
            } else {
                Warning::TextLimit
            });
            self.out.full = true;
            return Ok(());
        }
        let start = raw
            .as_ptr()
            .addr()
            .checked_sub(self.source.as_ptr().addr())
            .context("unbound JSON token")?;
        let gap = self
            .source
            .get(self.cursor..start)
            .context("out of order JSON token")?;
        self.line += gap.bytes().filter(|&b| b == b'\n').count();
        self.cursor = start + raw.len();
        ensure!(self.source.get(start..self.cursor) == Some(raw));
        let mut record = Fragment::new(Method::Table, path.into(), text);
        record.json = Some(
            JsonOrigin::from_literal(self.line, start, raw, &record.text)
                .context("ambiguous JSON field position")?,
        );
        self.out.push(record);
        Ok(())
    }
}

struct Children<'a, 'b> {
    reader: &'a mut Reader<'b>,
    path: &'a str,
    depth: usize,
}

impl<'de> Visitor<'de> for Children<'_, '_> {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON array or object")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        let mut index = 0usize;
        while let Some(item) = seq.next_element::<&RawValue>()? {
            self.reader
                .visit(item, &format!("{}/{index}", self.path), self.depth + 1)
                .map_err(A::Error::custom)?;
            index += 1;
        }
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut names = BTreeSet::new();
        while let Some((key, item)) = map.next_entry::<String, &RawValue>()? {
            if key.chars().any(char::is_control) || key.trim_end() != key {
                return Err(A::Error::custom("unsupported JSON field name"));
            }
            let encoded = key.replace('~', "~0").replace('/', "~1");
            if !names.insert(key) {
                return Err(A::Error::custom("duplicate JSON field"));
            }
            self.reader
                .visit(item, &format!("{}/{encoded}", self.path), self.depth + 1)
                .map_err(A::Error::custom)?;
        }
        Ok(())
    }
}
