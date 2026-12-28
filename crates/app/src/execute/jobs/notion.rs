//! One predeclared transition. The schema and page must agree on both
//! sides of the write. A PATCH response is never a read-back receipt.
use super::{Runtime, checked_endpoint, rejected, unique_record};
use chrono::DateTime;
use openemployee_domain::{
    Effect, canonical_json,
    presets::jobs::{
        NOTION, canonical_uid,
        notion::{self, Workflow},
    },
    sha256,
};
use openemployee_store::{Human, Lease, LivePermit, ProviderResult, Store};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};

enum Authority<'a> {
    Live(&'a Lease),
    Recovery(&'a Human),
}

struct Reader<'a> {
    runtime: &'a Runtime,
    store: &'a Store,
    permit: &'a LivePermit,
    authority: Authority<'a>,
    token: &'a str,
}

fn valid_bot(v: &Value, w: &Workflow) -> bool {
    v["object"] == "user"
        && v["type"] == "bot"
        && v["id"] == w.bot_id
        && v["bot"]["workspace_id"] == w.workspace_id
        && v["bot"]["owner"]["type"] == "workspace"
        && v["bot"]["owner"]["workspace"] == true
}

fn property<'a>(v: &'a Value, w: &Workflow) -> Option<&'a Value> {
    let props = v["properties"].as_object()?;
    let item = props.get(&w.property_name)?;
    // The PATCH key can denote an ID or a name. Reject a second property
    // whose display name collides with the raw or decoded stable ID.
    let raw = percent_encoding::percent_decode_str(&w.property_id)
        .decode_utf8()
        .ok()?;
    if props.iter().any(|(name, other)| {
        name != &w.property_name
            && (name == &w.property_id
                || name.as_str() == raw.as_ref()
                || other["id"] == w.property_name)
    }) {
        return None;
    }
    (item["type"] == "status"
        && item["id"] == w.property_id
        && props.values().filter(|p| p["id"] == w.property_id).count() == 1)
        .then_some(item)
}

fn schema(v: &Value, source: &str, w: &Workflow) -> Option<String> {
    let prop = property(v, w)?;
    if v["object"] != "data_source"
        || v["id"] != source
        || v["in_trash"] != false
        || v["parent"]["type"] != "database_id"
        || v["parent"]["database_id"] != w.database_id
        || prop["name"] != w.property_name
    {
        return None;
    }
    let options = prop["status"]["options"].as_array()?;
    let groups = prop["status"]["groups"].as_array()?;
    for status in [&w.from, &w.to] {
        let mut choices = options
            .iter()
            .filter(|o| o["id"] == status.id || o["name"] == status.name);
        let option = choices.next()?;
        if choices.next().is_some() || option["id"] != status.id || option["name"] != status.name {
            return None;
        }
        let mut found = false;
        for group in groups {
            let expected = group["id"] == status.group_id;
            if expected && (group["name"] != status.group_name || found) {
                return None;
            }
            let count = group["option_ids"]
                .as_array()?
                .iter()
                .filter(|id| **id == status.id)
                .count();
            if count != usize::from(expected) {
                return None;
            }
            found |= expected;
        }
        if !found {
            return None;
        }
    }
    Some(sha256(&canonical_json(prop)))
}

fn title(v: &Value) -> Option<String> {
    let mut titles = v["properties"]
        .as_object()?
        .values()
        .filter(|p| p["id"] == "title" || p["type"] == "title");
    let t = titles.next()?;
    if titles.next().is_some() || t["type"] != "title" || t["id"] != "title" {
        return None;
    }
    let items = t["title"].as_array()?;
    if items.len() > 24 {
        return None;
    }
    let mut value = String::new();
    for item in items {
        let text = item["plain_text"].as_str()?;
        if item["type"] != "text"
            || item["text"]["content"] != text
            || !item["text"]["link"].is_null()
            || !item["href"].is_null()
        {
            return None;
        }
        value.push_str(text);
    }
    notion::label(&value).then_some(value)
}

fn inspect(page: &Value, w: &Workflow, e: &Effect, digest: &str, after: bool) -> Option<Value> {
    let (source, page_id) = notion::scope(&e.target.resource)?;
    let actor = &page["last_edited_by"];
    let editor = actor["id"].as_str().filter(|s| canonical_uid(s))?;
    let stamp = page["last_edited_time"].as_str()?;
    let at = DateTime::parse_from_rfc3339(stamp).ok()?;
    if page["object"] != "page"
        || page["id"] != page_id
        || page["in_trash"] != false
        || page["is_archived"] != false
        || page["is_locked"] != false
        || actor["object"] != "user"
        || page["parent"]["type"] != "data_source_id"
        || page["parent"]["data_source_id"] != source
        || page["parent"]["database_id"] != w.database_id
    {
        return None;
    }
    let name = title(page)?;
    let status = &property(page, w)?["status"];
    let current = status["id"].as_str().filter(|s| canonical_uid(s))?;
    let status_name = status["name"].as_str().filter(|s| notion::label(s))?;
    let from = current == w.from.id && status_name == w.from.name;
    if e.capability == "knowledge.page.read" {
        if !(from || current == w.to.id && status_name == w.to.name) {
            return None;
        }
        return Some(
            json!({"data_source_id":source,"page_id":page_id,"page_title":name,
            "previous_time":stamp,"previous_editor":editor,"schema_sha256":digest,"property_id":w.property_id,
            "status":{"id":current,"name":status_name},"reviewable":from}),
        );
    }
    let args = &e.arguments;
    if e.capability != "knowledge.page.review"
        || args.get("page_title")? != &name
        || args.get("schema_sha256")? != digest
        || args.get("properties")? != &w.properties()
    {
        return None;
    }
    let before = args.get("previous_time")?.as_str()?;
    if after {
        if current != w.to.id
            || status_name != w.to.name
            || editor != w.bot_id
            || at <= DateTime::parse_from_rfc3339(before).ok()?
        {
            return None;
        }
    } else if !from || stamp != before || args.get("previous_editor")? != editor {
        return None;
    }
    Some(
        json!({"data_source_id":source,"page_id":page_id,"properties":w.properties(),
        "property_name":w.property_name,"previous_status":w.from.name,"status":w.to.name,
        "schema_sha256":digest,"last_edited_by":editor,"last_edited_time":stamp}),
    )
}

impl Reader<'_> {
    async fn check(&self) -> Option<()> {
        match self.authority {
            Authority::Live(lease) => self.store.recheck_record(lease, self.permit).await.ok(),
            Authority::Recovery(actor) => self
                .store
                .recheck_record_reconciliation(actor, self.permit)
                .await
                .ok(),
        }
    }

    fn request(&self, parts: &[&str], patch: bool) -> Option<RequestBuilder> {
        let mut url = checked_endpoint(&self.permit.connection().endpoint).ok()?;
        url.path_segments_mut().ok()?.pop_if_empty().extend(parts);
        if parts.first() == Some(&"pages") {
            // Use the approved display name as a query value. Stable IDs
            // can contain percent escapes and are checked on the response.
            let property =
                self.permit.effect().arguments.get("workflow")?["property_name"].as_str()?;
            url.query_pairs_mut()
                .append_pair("filter_properties", "title")
                .append_pair("filter_properties", property);
        }
        let client = &self.runtime.client;
        let request = if patch {
            client.patch(url)
        } else {
            client.get(url)
        };
        Some(
            request
                .bearer_auth(self.token)
                .header("Notion-Version", notion::VERSION)
                .header("accept", "application/json"),
        )
    }

    async fn get(&self, path: &[&str]) -> Option<Value> {
        let request = self.request(path, false)?;
        self.check().await?;
        let response = request
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .ok()?;
        if !super::complete_record(&response) {
            return None;
        }
        let body = unique_record(response, 256_000, Some(self.token)).await?;
        if body.get("error").is_some()
            || body.get("errors").is_some()
            || body.get("has_more").is_some_and(|more| more != false)
            || !body["next_cursor"].is_null()
        {
            return None;
        }
        Some(body)
    }

    async fn observe(&self, after: bool) -> Option<Value> {
        let effect = self.permit.effect();
        let (source, page_id) = notion::scope(&effect.target.resource)?;
        let workflow = Workflow::parse(effect.arguments.get("workflow")?)?;
        if !valid_bot(&self.get(&["users", "me"]).await?, &workflow) {
            return None;
        }
        let digest = schema(
            &self.get(&["data_sources", source]).await?,
            source,
            &workflow,
        )?;
        let page = self.get(&["pages", page_id]).await?;
        let receipt = inspect(&page, &workflow, effect, &digest, after)?;
        if super::super::contains_credential(&receipt, self.token) {
            return None;
        }
        self.check().await?;
        Some(receipt)
    }
}

pub(in crate::execute) async fn exchange(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> ProviderResult {
    let Some(token) = token else {
        return ProviderResult::NotDispatched;
    };
    let reader = Reader {
        runtime,
        store,
        permit,
        authority: Authority::Live(lease),
        token,
    };
    let effect = permit.effect();
    let Some(before) = reader.observe(false).await else {
        return if effect.capability == "knowledge.page.read" {
            ProviderResult::NotDispatched
        } else {
            ProviderResult::WritePreflightFailed
        };
    };
    if effect.capability == "knowledge.page.read" {
        return ProviderResult::Verified { evidence: before };
    }
    let Some((_, page)) = notion::scope(&effect.target.resource) else {
        return ProviderResult::NotDispatched;
    };
    let Some(request) = reader.request(&["pages", page], true) else {
        return ProviderResult::NotDispatched;
    };
    let request = request.json(&json!({"properties":effect.arguments["properties"]}));
    if store.recheck_job_dispatch(lease, permit).await.is_err() {
        return ProviderResult::NotDispatched;
    }
    // A provider refusal cannot be rescued by a coincidental later value.
    // Lost responses have no server-side compare-and-set stamp to replay.
    match request.send().await {
        Ok(response) if rejected(NOTION, response.status()) => {
            return super::write_refusal(response.status());
        }
        Ok(response) if response.status() == StatusCode::OK => (),
        _ => return ProviderResult::Uncertain,
    }
    match reader.observe(true).await {
        Some(evidence) => ProviderResult::Verified { evidence },
        None => ProviderResult::Uncertain,
    }
}

pub(in crate::execute) async fn reconcile(
    runtime: &Runtime,
    store: &Store,
    human: &Human,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    Reader {
        runtime,
        store,
        permit,
        authority: Authority::Recovery(human),
        token: token?,
    }
    .observe(true)
    .await
}
