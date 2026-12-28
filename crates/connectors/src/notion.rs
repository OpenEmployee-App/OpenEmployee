use super::*;
use serde_json::json;
use std::collections::BTreeSet;

mod departure;
mod table;
mod walk;
use table::Table;

const VERSION: &str = "2026-12-01";

/// Only for duplicate checks within this scan. Never project an excluded
/// block's ID, text, URL or provider-supplied type into operator diagnostics.
pub struct NotionSkip {
    pub id: String,
    pub reason: NotionSkipReason,
}

pub enum NotionSkipReason {
    Archived,
    SeparateScope,
    Media,
    EmptyText,
    Unsupported,
}

fn skipped(row: &Value) -> Result<Option<NotionSkipReason>> {
    use NotionSkipReason::*;
    if !live(row)? {
        return Ok(Some(Archived));
    }
    Ok(match string(row, "type")? {
        // These are structural nodes. We walk their children.
        "column" | "column_list" | "table" => None,
        "child_page" | "child_database" | "link_to_page" | "synced_block" => Some(SeparateScope),
        "audio" | "file" | "image" | "pdf" | "video" => Some(Media),
        kind if prose(kind) || matches!(kind, "table_row" | "code") => Some(EmptyText),
        _ => Some(Unsupported),
    })
}

fn rich(parts: &Value) -> Result<String> {
    let mut out = String::new();
    for part in parts.as_array().ok_or(Error::Malformed)? {
        let text = part["plain_text"].as_str().ok_or(Error::Malformed)?;
        if text.contains('\0') {
            return Err(Error::Malformed);
        }
        out.push_str(text);
    }
    Ok(out)
}

fn prose(kind: &str) -> bool {
    matches!(
        kind,
        "paragraph"
            | "bulleted_list_item"
            | "numbered_list_item"
            | "quote"
            | "callout"
            | "heading_1"
            | "heading_2"
            | "heading_3"
            | "heading_4"
            | "toggle"
            | "to_do"
    )
}

fn project(
    row: &Value,
    kind: &str,
    id: &str,
    table: Option<&Table>,
) -> Result<Option<(String, Vec<SourceRecord>)>> {
    let value = &row[kind];
    if kind == "table_row" || table.is_some() {
        return table.ok_or(Error::Malformed)?.project(row, id).map(Some);
    }
    // Do not treat arbitrary provider objects (notably linked pages and
    // synced copies) as ordinary content merely because they contain text.
    let text = match kind {
        "equation" => string(value, "expression")?.to_owned(),
        "code" => {
            let body = rich(&value["rich_text"])?;
            match value.get("caption").map(rich).transpose()? {
                Some(caption) if !caption.trim().is_empty() => format!("{caption}\n{body}"),
                _ => body,
            }
        }
        "to_do" => {
            let checked = value["checked"].as_bool().ok_or(Error::Malformed)?;
            let content = rich(&value["rich_text"])?;
            if content.trim().is_empty() {
                return Ok(None);
            }
            format!("[{}] {content}", if checked { "x" } else { " " })
        }
        kind if prose(kind) => rich(&value["rich_text"])?,
        _ => return Ok(None),
    };
    let label = match kind {
        "heading_1" => "Heading 1",
        "heading_2" => "Heading 2",
        "heading_3" => "Heading 3",
        "heading_4" => "Heading 4",
        "paragraph" => "Paragraph",
        "bulleted_list_item" => "Bulleted item",
        "numbered_list_item" => "Numbered item",
        "to_do" => "Checklist item",
        "quote" => "Quote",
        "toggle" => "Toggle",
        "callout" => "Callout",
        "code" => "Code",
        "equation" => "Equation",
        _ => return Err(Error::Malformed),
    };
    let record = SourceRecord {
        locator: format!("{label} {id}"),
        text: text.clone(),
    };
    Ok(Some((text, vec![record])))
}

fn check_object(row: &Value) -> Result<()> {
    if row.get("error").is_some()
        || row.get("errors").is_some()
        || row.get("archived").is_some_and(|value| !value.is_boolean())
    {
        return Err(Error::Malformed);
    }
    Ok(())
}

fn page(http: &Transport, row: &Value) -> Result<Collection> {
    check_object(row)?;
    if row["object"] != "page" || row["in_trash"] != false || row["archived"] == true {
        return Err(Error::Denied);
    }
    let id = string(row, "id")?;
    check_id(id).map_err(|_| Error::Malformed)?;
    let props = row["properties"].as_object().ok_or(Error::Malformed)?;
    let name = props
        .values()
        .find(|p| p["type"] == "title")
        .map(|p| rich(&p["title"]))
        .transpose()?
        .unwrap_or_default();
    http.check_text(&name)?;
    Ok(Collection {
        id: id.into(),
        name: if name.trim().is_empty() {
            format!("Notion page {id}")
        } else {
            name
        },
    })
}

fn results(v: &Value, cursor: Option<&str>) -> Result<Page<Value>> {
    if v.get("object").is_some_and(|value| value != "list")
        || v.get("error").is_some()
        || v.get("errors").is_some()
        || (v["has_more"] == false && !v["next_cursor"].is_null())
    {
        return Err(Error::Malformed);
    }
    let items = v["results"]
        .as_array()
        .filter(|a| a.len() <= 50)
        .ok_or(Error::Malformed)?
        .to_owned();
    let next = if v["has_more"].as_bool().ok_or(Error::Malformed)? {
        let token = string(v, "next_cursor")?;
        if Some(token) == cursor || validate_cursor(Some(token)).is_err() {
            return Err(Error::Malformed);
        }
        Some(token.into())
    } else {
        None
    };
    Ok(Page { items, next })
}

pub(super) async fn discover(http: &Transport, cursor: Option<&str>) -> Result<Page<Collection>> {
    titles(http, None, cursor).await
}

pub(super) async fn titles(
    http: &Transport,
    query: Option<&str>,
    cursor: Option<&str>,
) -> Result<Page<Collection>> {
    let mut body = json!({"filter":{"property":"object","value":"page"},"page_size":50});
    if let Some(query) = query {
        if query.trim().is_empty() || query.len() > 256 || query.chars().any(char::is_control) {
            return Err(Error::InvalidInput);
        }
        body["query"] = query.into();
    }
    if let Some(c) = cursor {
        body["start_cursor"] = c.into();
    }
    let data = http
        .fetch_unique(
            http.post(&["search"])?
                .header("Notion-Version", VERSION)
                .json(&body),
        )
        .await?;
    let rows = results(&data, cursor)?;
    let mut items = Vec::new();
    let mut seen = BTreeSet::new();
    for row in &rows.items {
        if row["object"] == "page" && (row["in_trash"] == true || row["archived"] == true) {
            continue;
        }
        let mut choice = page(http, row)?;
        if !seen.insert(choice.id.clone()) {
            return Err(Error::Malformed);
        }
        choice.name = choice.name.split_whitespace().collect::<Vec<_>>().join(" ");
        choice.name.truncate(choice.name.floor_char_boundary(160));
        items.push(choice);
    }
    Ok(Page {
        items,
        next: rows.next,
    })
}

pub(super) async fn verify_page(http: &Transport, page_id: &str) -> Result<()> {
    current(http, page_id).await.map(|_| ())
}

struct Selected {
    page: Collection,
    url: Option<String>,
    stamp: String,
}

async fn current(http: &Transport, collection: &str) -> Result<Selected> {
    let request = http
        .get(&["pages", collection])?
        .header("Notion-Version", VERSION)
        .query(&[("filter_properties", "title")]);
    let row = http.fetch_unique(request).await?;
    let current = page(http, &row)?;
    if current.id != collection {
        return Err(Error::Denied);
    }
    let edited = string(&row, "last_edited_time")?;
    timestamp(edited)?;
    let url = source_url(&row, "url");
    // Moving the selected page need not change its URL or edit time. Bind
    // the provider's parent reference without storing it in the checkpoint.
    let mut parent = row["parent"].clone();
    parent.sort_all_objects();
    let stamp = revision(&[
        collection,
        &current.name,
        edited,
        url.as_deref().unwrap_or(""),
        &parent.to_string(),
    ]);
    Ok(Selected {
        page: current,
        url,
        stamp,
    })
}

fn id(row: &Value) -> Result<&str> {
    check_object(row)?;
    if row["object"] != "block" {
        return Err(Error::Malformed);
    }
    // Child lists, table headings and direct reads must agree on the
    // parent boundary; the type tag cannot disambiguate conflicting IDs.
    let owner = &row["parent"];
    if [
        "page_id",
        "block_id",
        "database_id",
        "data_source_id",
        "workspace",
    ]
    .iter()
    .any(|key| owner.get(key).is_some() && owner["type"] != *key)
    {
        return Err(Error::Malformed);
    }
    let id = string(row, "id")?;
    check_id(id).map_err(|_| Error::Malformed)?;
    Ok(id)
}

fn live(row: &Value) -> Result<bool> {
    let trashed = row["in_trash"].as_bool().ok_or(Error::Malformed)?;
    Ok(!trashed && row["archived"] != true)
}

fn parent<'a>(row: &'a Value, page: &str) -> Result<Option<&'a str>> {
    let parent = &row["parent"];
    match parent["type"].as_str() {
        Some("page_id") if parent["page_id"] == page => Ok(None),
        Some("block_id") => {
            let id = string(parent, "block_id")?;
            check_id(id).map_err(|_| Error::Malformed)?;
            Ok(Some(id))
        }
        _ => Err(Error::Denied),
    }
}

fn container(row: &Value) -> Result<bool> {
    let kind = string(row, "type")?;
    Ok(
        (prose(kind) || matches!(kind, "column" | "column_list" | "table"))
            && row["has_children"].as_bool().ok_or(Error::Malformed)?,
    )
}

async fn fetch_block(http: &Transport, block: &str) -> Result<Value> {
    let row = http
        .fetch_unique(
            http.get(&["blocks", block])?
                .header("Notion-Version", VERSION),
        )
        .await?;
    if id(&row)? != block {
        return Err(Error::Denied);
    }
    Ok(row)
}

async fn get_block(http: &Transport, block: &str) -> Result<Value> {
    let row = fetch_block(http, block).await?;
    if !live(&row)? {
        return Err(Error::Missing);
    }
    Ok(row)
}

#[derive(Default)]
struct Branch {
    ids: Vec<String>,
    stamps: Vec<String>,
    table: Option<Table>,
}

impl Branch {
    async fn header(&mut self, http: &Transport, page: &str) -> Result<Option<String>> {
        let Some(table) = &mut self.table else {
            return Ok(None);
        };
        table.load(http, page, &self.ids).await?;
        Ok(table.digest().map(str::to_owned))
    }

    fn lineage(&self, child: Option<&str>) -> String {
        revision(
            &child
                .into_iter()
                .chain(self.stamps.iter().map(String::as_str))
                .collect::<Vec<_>>(),
        )
    }
}

// A provider can preserve a block ID and page timestamp across a layout
// change. Pin the actual container and the width used to interpret its rows.
fn container_stamp(row: &Value) -> Result<String> {
    let kind = string(row, "type")?;
    let edited = string(row, "last_edited_time")?;
    timestamp(edited)?;
    let width = if kind == "table" {
        Table::parse(row)?.layout()
    } else {
        String::new()
    };
    Ok(revision(&[id(row)?, kind, edited, &width]))
}

// A reader must still be able to walk all the way to this page. In
// particular a child page or a synced copy is a new permission boundary.
async fn ancestry(http: &Transport, page: &str, mut next: Option<String>) -> Result<Branch> {
    let mut parents = Branch::default();
    while let Some(block) = next {
        if parents.ids.len() >= walk::DEPTH {
            return Err(Error::ResponseTooLarge);
        }
        if block == page || parents.ids.contains(&block) {
            return Err(Error::Malformed);
        }
        let row = get_block(http, &block).await?;
        if !container(&row)? {
            return Err(Error::Denied);
        }
        if row["type"] == "table" {
            if !parents.ids.is_empty() {
                return Err(Error::Malformed);
            }
            parents.table = Some(Table::parse(&row)?);
        }
        parents.stamps.push(container_stamp(&row)?);
        next = parent(&row, page)?.map(str::to_owned);
        parents.ids.push(block);
    }
    Ok(parents)
}

pub(super) async fn scan(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<Page<LocatedDocument>> {
    measured(http, collection, cursor)
        .await
        .map(|(page, _)| page)
}

impl Client {
    /// Scans one page and returns only exclusions consumed at this step.
    pub async fn scan_notion_with_skips(
        &self,
        collection: &str,
        cursor: Option<&str>,
    ) -> Result<(Page<LocatedDocument>, Vec<NotionSkip>)> {
        check_id(collection)?;
        validate_cursor(cursor)?;
        match &self.0 {
            Backend::Http(client) if client.provider == "notion" => {
                measured(&client.http, collection, cursor).await
            }
            _ => Err(Error::Unsupported),
        }
    }
}

async fn measured(
    http: &Transport,
    collection: &str,
    cursor: Option<&str>,
) -> Result<(Page<LocatedDocument>, Vec<NotionSkip>)> {
    let start = current(http, collection).await?;
    let mut skips = Vec::new();
    let batch = walk::batch(http, &start, cursor, &mut skips).await?;
    // A terminal batch authorizes removal of unseen blocks. Unlike an
    // intermediate batch, there is no next cursor to recheck this stamp.
    if batch.next.is_none() && current(http, collection).await?.stamp != start.stamp {
        return Err(Error::CursorExpired);
    }
    Ok((batch, skips))
}

pub(super) async fn read(http: &Transport, collection: &str, id: &str) -> Result<LocatedDocument> {
    let current = current(http, collection).await?;
    let block = get_block(http, id).await?;
    let mut parents = ancestry(
        http,
        collection,
        parent(&block, collection)?.map(str::to_owned),
    )
    .await?;
    if parents.header(http, collection).await?.is_some() {
        // The first row may have been fetched while a table moved. Do
        // not attach its labels until the reader proves the same path.
        let after = ancestry(http, collection, parents.ids.first().cloned()).await?;
        if after.stamps != parents.stamps {
            return Err(Error::Denied);
        }
    }
    let original = document(http, &block, &current, &parents)?.ok_or(Error::Missing)?;
    if !parents.ids.is_empty() {
        // The target can move or be withdrawn while its former ancestors
        // still validate. Compare the visible projection, not response metadata.
        let latest = get_block(http, id).await?;
        let confirmed = document(http, &latest, &current, &parents)?.ok_or(Error::Missing)?;
        if confirmed != original {
            return Err(Error::Denied);
        }
    }
    Ok(original)
}

fn document(
    http: &Transport,
    row: &Value,
    current: &Selected,
    parents: &Branch,
) -> Result<Option<LocatedDocument>> {
    let Selected { page, url, .. } = current;
    if parent(row, &page.id)? != parents.ids.first().map(String::as_str) {
        return Err(Error::Denied);
    }
    if !live(row)? {
        return Ok(None);
    }
    let id = id(row)?;
    let kind = string(row, "type")?;
    let Some((text, records)) = project(row, kind, id, parents.table.as_ref())? else {
        return Ok(None);
    };
    if text.trim().is_empty() {
        return Ok(None);
    }
    http.check_text(&text)?;
    for record in &records {
        http.check_text(&record.locator)?;
    }
    let updated = string(row, "last_edited_time")?;
    // A prior Body-only scan must become a new revision on upgrade. Bind
    // boundaries as well as the joined text so identical flattened rows
    // cannot validate another arrangement of the same bytes.
    let boundaries = revision(
        &records
            .iter()
            .flat_map(|r| [r.locator.as_str(), r.text.as_str()])
            .collect::<Vec<_>>(),
    );
    let boundaries = match &parents.table {
        Some(table) if table.labeled() => {
            revision(&[&boundaries, &table.layout(), table.digest().unwrap_or("")])
        }
        _ => boundaries,
    };
    let document = Document {
        id: id.into(),
        collection: page.id.clone(),
        title: page.name.clone(),
        revision: revision(&[
            "notion:located:1",
            &boundaries,
            updated,
            &page.name,
            kind,
            &text,
            &parents.ids.join("/"),
            url.as_deref().unwrap_or(""),
        ]),
        text,
        updated_at: Some(timestamp(updated)?),
        access: Access::Revalidate,
        url: url.as_ref().map(|p| format!("{p}#{}", id.replace('-', ""))),
    };
    Ok(Some(LocatedDocument { document, records }))
}
