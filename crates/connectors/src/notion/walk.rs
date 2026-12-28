use super::*;

pub(super) const DEPTH: usize = 8;
const CURSOR_PREFIX: &str = "notion:6:";

// Save continuation evidence, not the remaining siblings or their content.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    container: String,
    lineage: String,
    start: Option<String>,
    resume: Option<(usize, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<(Option<String>, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    header: Option<String>,
}

impl Frame {
    fn at(block: &str, lineage: String) -> Self {
        Self {
            container: block.into(),
            lineage,
            start: None,
            resume: None,
            previous: None,
            header: None,
        }
    }

    fn advance(&mut self, next: String, shape: String) {
        self.previous = Some((self.start.replace(next), shape));
    }

    async fn check_path(&self, http: &Transport, root: &str) -> Result<Branch> {
        let block = (root != self.container).then(|| self.container.clone());
        let parents = ancestry(http, root, block).await.map_err(|e| match e {
            Error::Denied | Error::Missing => Error::CursorExpired,
            other => other,
        })?;
        if self.lineage != parents.lineage(None) {
            return Err(Error::CursorExpired);
        }
        Ok(parents)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Walk {
    stamp: String,
    pending: Vec<Frame>,
}

impl Walk {
    fn open(page: &Selected, cursor: Option<&str>) -> Result<Self> {
        let Some(cursor) = cursor else {
            return Ok(Self {
                stamp: page.stamp.clone(),
                pending: vec![Frame::at(&page.page.id, revision(&[]))],
            });
        };
        // Earlier checkpoints did not bind the table's heading row.
        let data = cursor
            .strip_prefix(CURSOR_PREFIX)
            .ok_or(Error::CursorExpired)?;
        let walk: Self = serde_json::from_str(data).map_err(|_| Error::CursorExpired)?;
        if walk.stamp != page.stamp || !(1..=DEPTH + 1).contains(&walk.pending.len()) {
            return Err(Error::CursorExpired);
        }
        for frame in &walk.pending {
            check_id(&frame.container)?;
            validate_cursor(frame.start.as_deref())?;
            if frame.previous.is_some() != (frame.start.is_some() && frame.resume.is_none()) {
                return Err(Error::CursorExpired);
            }
            if let Some((start, _)) = &frame.previous {
                validate_cursor(start.as_deref())?;
            }
        }
        Ok(walk)
    }
    fn next(self) -> Result<Option<String>> {
        if self.pending.is_empty() {
            return Ok(None);
        }
        let cursor = format!(
            "{CURSOR_PREFIX}{}",
            serde_json::to_string(&self).map_err(|_| Error::Malformed)?
        );
        validate_cursor(Some(&cursor)).map_err(|_| Error::ResponseTooLarge)?;
        Ok(Some(cursor))
    }
}

fn shape(
    rows: &Page<Value>,
    projected: &[Option<LocatedDocument>],
    containers: &[Option<String>],
) -> Result<String> {
    let mut seen = BTreeSet::new();
    // A provider may repeat the same block IDs after an edit. Reusing the
    // old offset would then skip changed evidence or all later pages.
    let mut fields = vec![rows.next.as_deref().unwrap_or("")];
    for ((row, doc), stamp) in rows.items.iter().zip(projected).zip(containers) {
        let key = id(row)?;
        if !seen.insert(key) {
            return Err(Error::Malformed);
        }
        fields.extend_from_slice(&[
            key,
            string(row, "type")?,
            doc.as_ref().map_or("", |d| d.document.revision.as_str()),
            stamp.as_deref().unwrap_or(""),
            if live(row)? { "live" } else { "trash" },
            row["last_edited_time"].as_str().unwrap_or(""),
            if row["has_children"] == true {
                "children"
            } else {
                "leaf"
            },
        ]);
    }
    Ok(revision(&fields))
}

struct Children {
    rows: Page<Value>,
    projected: Vec<Option<LocatedDocument>>,
    containers: Vec<Option<String>>,
    digest: String,
}

pub(super) fn block_list(data: &Value, start: Option<&str>) -> Result<Page<Value>> {
    // An absent next_cursor is not an explicit end-of-list.
    if data["object"] != "list"
        || data.get("next_cursor").is_none()
        || data.get("type").is_some_and(|kind| kind != "block")
    {
        return Err(Error::Malformed);
    }
    results(data, start)
}

async fn children(
    http: &Transport,
    current: &Selected,
    parents: &Branch,
    block: &str,
    start: Option<&str>,
) -> Result<Children> {
    let mut request = http
        .get(&["blocks", block, "children"])?
        .header("Notion-Version", VERSION)
        .query(&[("page_size", "50")]);
    if let Some(token) = start {
        request = request.query(&[("start_cursor", token)]);
    }
    let data = http.fetch_unique(request).await?;
    let rows = block_list(&data, start)?;
    if let Some(table) = &parents.table {
        table.check_batch(&rows, start)?;
    }
    let projected = rows
        .items
        .iter()
        .map(|row| document(http, row, current, parents))
        .collect::<Result<Vec<_>>>()?;
    let containers = rows
        .items
        .iter()
        .map(|row| {
            if live(row)? && container(row)? {
                Ok(Some(container_stamp(row)?))
            } else {
                Ok(None)
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let digest = shape(&rows, &projected, &containers)?;
    Ok(Children {
        rows,
        projected,
        containers,
        digest,
    })
}

pub(super) async fn batch(
    http: &Transport,
    current: &Selected,
    cursor: Option<&str>,
    skips: &mut Vec<NotionSkip>,
) -> Result<Page<LocatedDocument>> {
    let mut walk = Walk::open(current, cursor)?;
    let mut frame = walk.pending.pop().ok_or(Error::CursorExpired)?;
    let root = current.page.id.as_str();
    let mut parents = frame.check_path(http, root).await?;
    let header = parents.header(http, root).await?;
    if frame.start.is_some() && header != frame.header {
        return Err(Error::CursorExpired);
    }
    frame.header = header;
    let Children {
        rows,
        projected,
        containers,
        digest,
    } = children(
        http,
        current,
        &parents,
        &frame.container,
        frame.start.as_deref(),
    )
    .await?;
    // A block can move behind an opaque token while we're reading the
    // next page. Compare the prior batch after that request, even if the
    // selected page and the enclosing branch still have the same stamps.
    if let Some((prior, expected)) = frame.previous.take() {
        let previous =
            children(http, current, &parents, &frame.container, prior.as_deref()).await?;
        if previous.rows.next != frame.start || previous.digest != expected {
            return Err(Error::CursorExpired);
        }
    }
    if !parents.ids.is_empty() {
        let mut after = frame.check_path(http, root).await?;
        if frame.header != after.header(http, root).await? {
            return Err(Error::CursorExpired);
        }
    }
    let offset = match frame.resume.take() {
        None => 0,
        Some((position, expected))
            if expected == digest && (1..rows.items.len()).contains(&position) =>
        {
            position
        }
        _ => return Err(Error::CursorExpired),
    };
    let mut items = Vec::new();
    for (i, (row, doc)) in rows.items.iter().zip(projected).enumerate().skip(offset) {
        let key = id(row)?;
        if key == root || parents.ids.iter().any(|p| p == key) {
            return Err(Error::Malformed);
        }
        if let Some(doc) = doc {
            items.push(doc);
        } else if let Some(reason) = skipped(row)? {
            // Only this loop consumes rows. Projection and look-back can
            // visit the same page many times before the walk advances.
            skips.push(NotionSkip {
                id: key.to_owned(),
                reason,
            });
        }
        if let Some(stamp) = &containers[i] {
            if parents.ids.len() >= DEPTH {
                return Err(Error::ResponseTooLarge);
            }
            if i + 1 < rows.items.len() {
                frame.resume = Some((i + 1, digest));
                walk.pending.push(frame);
            } else if let Some(next) = rows.next {
                frame.advance(next, digest);
                walk.pending.push(frame);
            }
            walk.pending
                .push(Frame::at(key, parents.lineage(Some(stamp))));
            return Ok(Page {
                items,
                next: walk.next()?,
            });
        }
    }
    if let Some(next) = rows.next {
        frame.advance(next, digest);
        walk.pending.push(frame);
    }
    Ok(Page {
        items,
        next: walk.next()?,
    })
}
