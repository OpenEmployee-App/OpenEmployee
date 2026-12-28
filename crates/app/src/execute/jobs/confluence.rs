//! Compare an exact current page with a separately versioned review marker.
//! The provider never receives a replacement page or a rewritten draft.
use openemployee_domain::{
    Effect,
    presets::jobs::confluence::{
        self, KEY, RESTORE, REVIEW, id, scope, title, valid_review, version,
    },
    sha256,
};
use roxmltree::{Document, ParsingOptions};
use serde_json::{Value, json};

fn storage(body: &Value) -> Option<&str> {
    let source = body.pointer("/body/storage")?;
    if source["representation"] != "storage" {
        return None;
    }
    source["value"]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('\0'))
}

// No partial projection of tables, mentions, macros, links or embedded
// documents. The reviewer must be able to inspect all the page text.
pub(super) fn text(body: &Value) -> Option<String> {
    let source = storage(body)?;
    if source.len() > 16_384 || source.contains("<!") || source.contains("<?") {
        return None;
    }
    let xml = format!("<page>{source}</page>");
    let doc = Document::parse_with_options(
        &xml,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 1024,
            ..Default::default()
        },
    )
    .ok()?;
    let mut lines = Vec::new();
    for item in doc.root_element().children() {
        if item.is_text() && item.text()?.trim().is_empty() {
            continue;
        }
        if !item.is_element()
            || item.tag_name().namespace().is_some()
            || !matches!(
                item.tag_name().name(),
                "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            )
            || item.attributes().next().is_some()
            || item.children().any(|node| !node.is_text())
        {
            return None;
        }
        lines.push(item.text().unwrap_or_default());
    }
    let joined = lines.join("\n");
    (!joined.trim().is_empty() && joined.len() <= 4096).then_some(joined)
}

struct Page<'a> {
    title: &'a str,
    version: i64,
    digest: String,
}

fn page<'a>(body: &'a Value, effect: &Effect) -> Option<Page<'a>> {
    let (space, page) = scope(&effect.target.resource)?;
    if body["id"] != page
        || body["spaceId"] != space
        || body["status"] != "current"
        || body.get("errors").is_some()
        || body.get("error").is_some()
    {
        return None;
    }
    Some(Page {
        title: body["title"].as_str().filter(|s| title(s))?,
        version: version(&body["version"]["number"])?,
        digest: sha256(storage(body)?.as_bytes()),
    })
}

fn property(body: &Value) -> Option<&Value> {
    // The expansion is capped at 50. A partial list cannot establish an
    // unambiguous current value, and no provider pagination URL is followed.
    let props = body.get("properties")?;
    if props["meta"]["hasMore"] != false || !props["_links"]["next"].is_null() {
        return None;
    }
    let rows = props["results"].as_array().filter(|v| v.len() <= 50)?;
    let mut matches = rows.iter().filter(|r| r["key"] == KEY);
    let prop = matches.next()?;
    if matches.next().is_some()
        || rows.iter().filter(|r| r["id"] == prop["id"]).count() != 1
        || !prop["id"].as_str().is_some_and(id)
        || version(&prop["version"]["number"]).is_none()
        || !valid_review(&prop["value"], true)
    {
        return None;
    }
    Some(prop)
}

fn compared(body: &Value, effect: &Effect, after: bool) -> Option<Value> {
    let current = page(body, effect)?;
    let prop = property(body)?;
    let args = &effect.arguments;
    let restoring = effect.capability == RESTORE;
    let review = args.get(if restoring {
        "previous_review"
    } else {
        "review"
    })?;
    let (expected_version, expected_review) = if after {
        ("new_version", "review")
    } else {
        ("previous_version", "previous_review")
    };
    if text(body).is_none()
        || args.get("property_id")? != &prop["id"]
        || args.get("page_title")? != current.title
        || review["page_version"] != current.version
        || review["storage_sha256"] != current.digest
        || args.get(expected_version)? != &prop["version"]["number"]
        || args.get(expected_review)? != &prop["value"]
        || (restoring && after && args.get("version_message")? != &prop["version"]["message"])
    {
        return None;
    }
    if after {
        confluence::receipt(effect, false)
    } else {
        Some(Value::Null)
    }
}

pub(super) fn can_review(body: &Value, effect: &Effect) -> bool {
    matches!(effect.capability.as_str(), REVIEW | RESTORE)
        && compared(body, effect, false).is_some()
}

// A read-back alone can match someone else's edit after a timeout.
// Only a matching successful PUT plus that independent read is reversible.
pub(in crate::execute) fn acknowledged(effect: &Effect, response: &Value) -> bool {
    let args = &effect.arguments;
    effect.capability == REVIEW
        && response.get("errors").is_none()
        && response.get("error").is_none()
        && response["key"] == KEY
        && response.get("id") == args.get("property_id")
        && response.get("value") == args.get("review")
        && response.pointer("/version/number") == args.get("new_version")
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    if matches!(effect.capability.as_str(), REVIEW | RESTORE) {
        return compared(body, effect, true);
    }
    if effect.capability != "knowledge.page.read" {
        return None;
    }
    let page = page(body, effect)?;
    let full = text(body);
    let marker = property(body);
    let mut result = json!({"page_id":body["id"],"space_id":body["spaceId"],"page_title":page.title,
        "page_version":page.version,"storage_sha256":page.digest,"text":full,
        "reviewable":full.is_some() && marker.is_some()});
    if let Some(prop) = marker {
        result["property_id"] = prop["id"].clone();
        result["property_version"] = prop["version"]["number"].clone();
        result["review"] = prop["value"].clone();
    }
    Some(result)
}
