use super::{Error, Fragment, Method, Value, json};
use std::collections::BTreeSet;

/// One physical slide can supply many shapes or cells, but its package part
/// must stay unique. Blank and hidden slides can leave gaps in deck order.
#[derive(Default)]
pub(super) struct Slides {
    current: Option<(u32, u32)>,
    parts: BTreeSet<u32>,
    seen: BTreeSet<String>,
}

impl Slides {
    pub(super) fn append(
        &mut self,
        f: &Fragment,
        mut location: Value,
        locations: &mut Vec<Value>,
    ) -> Result<(), Error> {
        let invalid = || Error::Invalid("PowerPoint passage location");
        let number = |raw: &str, prefix: &str, limit: u32| -> Result<u32, Error> {
            let value = raw.strip_prefix(prefix).ok_or_else(invalid)?;
            let n = value.parse::<u32>().map_err(|_| invalid())?;
            if n == 0 || n > limit || n.to_string() != value {
                return Err(invalid());
            }
            Ok(n)
        };
        if f.method != Method::Office || !self.seen.insert(f.locator.clone()) {
            return Err(invalid());
        }
        let pieces = f.locator.split(" / ").collect::<Vec<_>>();
        let [slide, part, shape, rest @ ..] = pieces.as_slice() else {
            // The old archive scan did not establish membership, visibility
            // or display order. It is not safe to publish that staged text.
            return Err(Error::Conflict(
                "Extract the presentation again before publishing.",
            ));
        };
        let slide = number(slide, "Slide ", 512)?;
        let part = number(part, "part ", u32::MAX)?;
        if self.current != Some((slide, part)) {
            if self.current.is_some_and(|(last, _)| last >= slide) || !self.parts.insert(part) {
                return Err(invalid());
            }
            self.current = Some((slide, part));
        }
        let mut field =
            json!({"slide":slide,"part":part,"shape_id":number(shape,"shape ",u32::MAX)?});
        let paragraph = match rest {
            [p] => p,
            [row, cell, p] => {
                field["row"] = json!(number(row, "row ", 50000)?);
                field["cell"] = json!(number(cell, "cell ", 50000)?);
                p
            }
            _ => return Err(invalid()),
        };
        field["paragraph"] = json!(number(paragraph, "paragraph ", 50000)?);
        for span in super::super::publish::passage_spans(&f.text) {
            field["start_byte"] = json!(span.start);
            field["end_byte"] = json!(span.end);
            location["pptx"] = field.clone();
            location["passage_ordinal"] = json!(locations.len());
            locations.push(location.clone());
        }
        Ok(())
    }
}
