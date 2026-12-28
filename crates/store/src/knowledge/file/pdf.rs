use super::{Error, Fragment, Method, Value, json};

/// Native pages have one record; OCR has ordered lines within a page.
/// Skipped pages are legitimate and must not renumber later evidence.
#[derive(Default)]
pub(super) struct Pages {
    previous: Option<(u32, Option<[u32; 3]>)>,
}

impl Pages {
    pub(super) fn append(
        &mut self,
        record: &Fragment,
        mut location: Value,
        locations: &mut Vec<Value>,
    ) -> Result<(), Error> {
        let invalid = || Error::Invalid("PDF passage location");
        let number = |part: &str, prefix: &str| -> Result<u32, Error> {
            let raw = part.strip_prefix(prefix).ok_or_else(invalid)?;
            let n = raw.parse::<u32>().map_err(|_| invalid())?;
            if n == 0 || raw != n.to_string() {
                return Err(invalid());
            }
            Ok(n)
        };
        let parts = record.locator.split(" / ").collect::<Vec<_>>();
        let (page, scan) = match (record.method, parts.as_slice()) {
            (Method::PdfText, [page]) => (number(page, "Page ")?, None),
            (Method::Ocr, [page, block, paragraph, line])
                if record.region.is_some() && record.confidence_percent.is_some() =>
            {
                (
                    number(page, "Page ")?,
                    Some([
                        number(block, "block ")?,
                        number(paragraph, "paragraph ")?,
                        number(line, "line ")?,
                    ]),
                )
            }
            _ => return Err(invalid()),
        };
        if page > 16
            || self.previous.is_some_and(|(prior, last)| {
                page < prior
                    || (page == prior && !matches!((last, scan), (Some(a), Some(b)) if a < b))
            })
        {
            return Err(invalid());
        }
        self.previous = Some((page, scan));
        // Walk starts monotonically, including line breaks skipped between
        // windows. Overlapping or identical excerpts have independent offsets.
        let mut previous_start = 0;
        let mut line = 1;
        for span in super::super::publish::passage_spans(&record.text) {
            let mut pdf = json!({"page": page, "start_byte": span.start, "end_byte": span.end});
            if let Some([block, paragraph, index]) = scan {
                pdf["block"] = json!(block);
                pdf["paragraph"] = json!(paragraph);
                pdf["line"] = json!(index);
            } else {
                line += record.text[previous_start..span.start]
                    .matches('\n')
                    .count();
                previous_start = span.start;
                pdf["start_line"] = json!(line);
                pdf["end_line"] = json!(line + record.text[span].matches('\n').count());
            }
            location["passage_ordinal"] = json!(locations.len());
            location["pdf"] = pdf;
            locations.push(location.clone());
        }
        Ok(())
    }
}
