//! A label is context for finding a cell, never a second copy of its value.
use super::*;

pub(super) struct Table {
    width: usize,
    named_rows: bool,
    named_columns: bool,
    header: Option<Header>,
}

// Keep label bytes out of the continuation. The complete source fields,
// including gaps and text too long to display, determine its digest.
struct Header {
    id: String,
    labels: Vec<String>,
    digest: String,
    has_data: bool,
}

fn labels(row: &Value, width: usize) -> Result<Vec<String>> {
    if row["type"] != "table_row" || row["has_children"] != false {
        return Err(Error::Malformed);
    }
    row["table_row"]["cells"]
        .as_array()
        .filter(|cells| cells.len() == width)
        .ok_or(Error::Malformed)?
        .iter()
        .map(rich)
        .collect()
}

fn label(text: &str) -> Option<String> {
    let cleaned = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || cleaned.chars().any(char::is_control) {
        return None;
    }
    // Leave room for both labels and the immutable column coordinate.
    let display = serde_json::to_string(&cleaned).ok()?;
    (display.len() <= 160).then_some(display)
}

impl Header {
    fn parse(row: &Value, table: &str, width: usize, has_data: bool) -> Result<Self> {
        let key = id(row)?;
        if !live(row)?
            || key == table
            || row["parent"]["type"] != "block_id"
            || row["parent"]["block_id"] != table
        {
            return Err(Error::Malformed);
        }
        let edited = string(row, "last_edited_time")?;
        timestamp(edited)?;
        let labels = labels(row, width)?;
        let fields = [key, edited, if has_data { "data" } else { "header_only" }]
            .into_iter()
            .chain(labels.iter().map(String::as_str))
            .collect::<Vec<_>>();
        Ok(Self {
            id: key.to_owned(),
            digest: revision(&fields),
            labels,
            has_data,
        })
    }
}

impl Table {
    pub(super) fn parse(row: &Value) -> Result<Self> {
        let table = &row["table"];
        let width = table["table_width"]
            .as_u64()
            .filter(|w| (1..=2048).contains(w))
            .ok_or(Error::Malformed)? as usize;
        let flag = |name: &str| match table.get(name) {
            Some(v) => v.as_bool().ok_or(Error::Malformed),
            None => Ok(false),
        };
        Ok(Self {
            width,
            named_columns: flag("has_column_header")?,
            named_rows: flag("has_row_header")?,
            header: None,
        })
    }

    pub(super) fn layout(&self) -> String {
        if self.labeled() {
            format!("{}:{}:{}", self.width, self.named_columns, self.named_rows)
        } else {
            self.width.to_string()
        }
    }

    pub(super) fn labeled(&self) -> bool {
        self.named_columns || self.named_rows
    }

    pub(super) fn digest(&self) -> Option<&str> {
        self.header.as_ref().map(|h| h.digest.as_str())
    }

    pub(super) async fn load(
        &mut self,
        http: &Transport,
        root: &str,
        parents: &[String],
    ) -> Result<()> {
        if !self.named_columns {
            return Ok(());
        }
        let table = parents.first().ok_or(Error::Malformed)?;
        let request = http
            .get(&["blocks", table, "children"])?
            .header("Notion-Version", VERSION)
            .query(&[("page_size", "1")]);
        let data = http.fetch_unique(request).await?;
        let page = walk::block_list(&data, None)?;
        let [first] = page.items.as_slice() else {
            return Err(Error::Malformed);
        };
        let header = Header::parse(first, table, self.width, page.next.is_some())?;
        if header.id == root || parents.contains(&header.id) {
            return Err(Error::Malformed);
        }
        for item in &header.labels {
            http.check_text(item)?;
        }
        self.header = Some(header);
        Ok(())
    }

    pub(super) fn check_batch(&self, rows: &Page<Value>, start: Option<&str>) -> Result<()> {
        if let Some(header) = &self.header {
            let first = rows.items.first().map(id).transpose()?;
            if start.is_none() && first != Some(header.id.as_str()) {
                return Err(Error::CursorExpired);
            }
            if start.is_none()
                && (!live(&rows.items[0])?
                    || header.has_data != (rows.items.len() > 1 || rows.next.is_some()))
            {
                return Err(Error::CursorExpired);
            }
            if rows
                .items
                .iter()
                .skip(usize::from(start.is_none()))
                .any(|r| r["id"] == header.id)
            {
                return Err(Error::CursorExpired);
            }
        }
        Ok(())
    }

    pub(super) fn project(&self, row: &Value, key: &str) -> Result<(String, Vec<SourceRecord>)> {
        let cells = labels(row, self.width)?;
        let heading = self.header.as_ref().is_some_and(|h| h.id == key);
        if let Some(header) = &self.header {
            if !heading && !header.has_data {
                return Err(Error::CursorExpired);
            }
            if heading {
                let parent = string(&row["parent"], "block_id")?;
                if Header::parse(row, parent, self.width, header.has_data)?.digest != header.digest
                {
                    return Err(Error::CursorExpired);
                }
            }
        }
        let row_name = if self.named_rows && !heading {
            label(&cells[0])
        } else {
            None
        };
        let body = cells.join("\t");
        let mut records = Vec::new();
        for (n, text) in cells.into_iter().enumerate() {
            if text.trim().is_empty() {
                continue;
            }
            let mut locator = format!("Table row {key}, column {}", n + 1);
            if !heading && let Some(title) = self.header.as_ref().and_then(|h| label(&h.labels[n]))
            {
                locator.push_str(&format!(" / {title}"));
            }
            if n != 0
                && let Some(name) = &row_name
            {
                locator.push_str(&format!(" / row {name}"));
            }
            if locator.len() > 512 {
                return Err(Error::ResponseTooLarge);
            }
            records.push(SourceRecord { locator, text });
        }
        Ok((body, records))
    }
}
