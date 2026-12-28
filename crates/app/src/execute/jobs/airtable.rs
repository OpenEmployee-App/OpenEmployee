//! Single-record project risk changes. Never GET a record directly:
//! Airtable permits a base-wide fallback outside the named table.
use super::{Runtime, checked_endpoint, rejected, unique_record};
use chrono::DateTime;
use openemployee_domain::{
    Effect, canonical_json,
    presets::jobs::{
        AIRTABLE,
        airtable::{Named, Transition, id, label, scope},
    },
    sha256,
};
use openemployee_store::{Human, Lease, LivePermit, ProviderResult, Store};
use reqwest::{RequestBuilder, StatusCode};
use serde_json::{Value, json};

fn identity(info: &Value, t: &Transition, write: bool) -> bool {
    if info["id"] != t.actor {
        return false;
    }
    // Personal access tokens do not report scopes. The actual reads must
    // still succeed, and a refused PATCH can never be credited by a GET.
    match info.get("scopes") {
        None => true,
        Some(Value::Array(scopes)) => {
            scopes.contains(&json!("schema.bases:read"))
                && scopes.contains(&json!("data.records:read"))
                && (!write || scopes.contains(&json!("data.records:write")))
        }
        _ => false,
    }
}

fn named<'a>(items: &'a [Value], key: &str, name: &str) -> Option<&'a Value> {
    // Airtable accepts IDs or names. A field named like another field's
    // ID must not change the meaning of the reviewed PATCH.
    let mut matches = items.iter().filter(|item| {
        item["id"] == key
            || item["name"] == key
            || item["name"]
                .as_str()
                .is_some_and(|s| s.to_lowercase() == name.to_lowercase())
    });
    let value = matches.next()?;
    (matches.next().is_none() && value["id"] == key && value["name"] == name).then_some(value)
}

fn tracks(column: &Value, t: &Transition) -> bool {
    let options = &column["options"];
    if column["type"] == "lastModifiedTime"
        && (options["isValid"] != true || options["result"]["type"] != "dateTime")
    {
        return false;
    }
    match options.get("referencedFieldIds") {
        Some(Value::Null) => true,
        None => column["type"] == "lastModifiedBy" && options.is_null(),
        Some(Value::Array(ids)) => {
            ids.contains(&json!(t.risk.id)) && ids.contains(&json!(t.marker.id))
        }
        _ => false,
    }
}

fn schema(body: &Value, table_id: &str, t: &Transition) -> Option<String> {
    let table = named(body["tables"].as_array()?, table_id, &t.table)?;
    if table["primaryFieldId"] != t.title.id {
        return None;
    }
    let columns = table["fields"].as_array()?;
    let find = |c: &Named| named(columns, &c.id, &c.name);
    let title = find(&t.title)?;
    let risk = find(&t.risk)?;
    let marker = find(&t.marker)?;
    let edited = find(&t.edited)?;
    let editor = find(&t.editor)?;
    if title["type"] != "singleLineText"
        || risk["type"] != "singleSelect"
        || marker["type"] != "singleLineText"
        || edited["type"] != "lastModifiedTime"
        || editor["type"] != "lastModifiedBy"
        || !tracks(edited, t)
        || !tracks(editor, t)
    {
        return None;
    }
    let options = risk["options"]["choices"].as_array()?;
    for selected in [&t.from, &t.to] {
        named(options, &selected.id, &selected.name)?;
    }
    Some(sha256(&canonical_json(&json!([
        table_id, t.table, title, risk, marker, edited, editor
    ]))))
}

fn stamp(v: &Value) -> Option<&str> {
    let value = v.as_str()?;
    DateTime::parse_from_rfc3339(value).ok()?;
    Some(value)
}

fn inspect(
    body: &Value,
    t: &Transition,
    e: &Effect,
    schema: &str,
    proof: &str,
    after: bool,
) -> Option<Value> {
    let (base, table, record) = scope(&e.target.resource)?;
    let [row] = body["records"].as_array()?.as_slice() else {
        return None;
    };
    let fields = row["fields"].as_object()?;
    let columns = t.columns();
    if row["id"] != record || fields.keys().any(|id| !columns.iter().any(|c| &c.id == id)) {
        return None;
    }
    let title = fields.get(&t.title.id)?.as_str().filter(|s| label(s))?;
    let risk = fields.get(&t.risk.id)?.as_str()?;
    let created = stamp(&row["createdTime"])?;
    let time = stamp(fields.get(&t.edited.id)?)?;
    let editor = fields.get(&t.editor.id)?["id"]
        .as_str()
        .filter(|s| id(s, "usr"))?;
    let marker = fields.get(&t.marker.id);
    if risk != t.from.name && risk != t.to.name {
        return None;
    }
    if e.capability == "project.task.read" {
        let eligible = risk == t.from.name && marker.is_none();
        return Some(
            json!({"base":base,"table":table,"record":record,"title":title,
            "created_time":created,"previous_time":time,"previous_actor":editor,"risk":risk,
            "schema_sha256":schema,"eligible":eligible,"proof":proof,
            "proposed_fields":eligible.then(||t.fields(proof))}),
        );
    }
    let args = &e.arguments;
    let proof = args.get("proof")?.as_str()?;
    if e.capability != "project.risk.update"
        || args.get("fields")? != &t.fields(proof)
        || args.get("title")? != title
        || args.get("created_time")? != created
        || args.get("schema_sha256")? != schema
    {
        return None;
    }
    let before = args.get("previous_time")?.as_str()?;
    if after {
        if risk != t.to.name
            || editor != t.actor
            || marker? != &args["fields"][&t.marker.id]
            || DateTime::parse_from_rfc3339(time).ok()?
                <= DateTime::parse_from_rfc3339(before).ok()?
        {
            return None;
        }
    } else if risk != t.from.name
        || marker.is_some()
        || time != before
        || args.get("previous_actor")? != editor
    {
        return None;
    }
    Some(
        json!({"base":base,"table":table,"record":record,"fields":t.fields(proof),
        "schema_sha256":schema,"previous_risk":t.from.name,"risk":risk,"editor":editor,"modified":time}),
    )
}

enum Actor<'a> {
    Worker(&'a Lease),
    Reviewer(&'a Human),
}
struct Session<'a> {
    runtime: &'a Runtime,
    store: &'a Store,
    actor: Actor<'a>,
    permit: &'a LivePermit,
    token: &'a str,
}

impl Session<'_> {
    async fn current(&self) -> Option<()> {
        match self.actor {
            Actor::Worker(lease) => self.store.recheck_record(lease, self.permit).await.ok(),
            Actor::Reviewer(human) => self
                .store
                .recheck_record_reconciliation(human, self.permit)
                .await
                .ok(),
        }
    }

    fn request(&self, path: &[&str], write: bool) -> Option<RequestBuilder> {
        let mut url = checked_endpoint(&self.permit.connection().endpoint).ok()?;
        url.path_segments_mut().ok()?.pop_if_empty().extend(path);
        let client = &self.runtime.client;
        let request = if write {
            client.patch(url)
        } else {
            client.get(url)
        };
        Some(
            request
                .bearer_auth(self.token)
                .header("accept", "application/json"),
        )
    }

    async fn get(&self, request: RequestBuilder) -> Option<Value> {
        self.current().await?;
        let response = request
            .header(reqwest::header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .ok()?;
        if !super::complete_record(&response) {
            return None;
        }
        let value = unique_record(response, 512_000, Some(self.token)).await?;
        (value.get("offset").is_none()
            && value.get("error").is_none()
            && value.get("errors").is_none())
        .then_some(value)
    }

    async fn observe(&self, after: bool) -> Option<Value> {
        let e = self.permit.effect();
        let (base, table, record) = scope(&e.target.resource)?;
        let t = Transition::parse(e.arguments.get("transition")?)?;
        let who = self.get(self.request(&["meta", "whoami"], false)?).await?;
        if !identity(&who, &t, !after && e.capability == "project.risk.update") {
            return None;
        }
        let meta = self
            .get(self.request(&["meta", "bases", base, "tables"], false)?)
            .await?;
        let digest = schema(&meta, table, &t)?;
        let formula = format!("RECORD_ID()='{record}'");
        let mut list = self.request(&[base, table], false)?.query(&[
            ("filterByFormula", formula.as_str()),
            ("returnFieldsByFieldId", "true"),
            ("pageSize", "2"),
        ]);
        for column in t.columns() {
            list = list.query(&[("fields[]", column.id.as_str())]);
        }
        let rows = self.get(list).await?;
        let evidence = inspect(&rows, &t, e, &digest, &self.permit.id().to_string(), after)?;
        self.current().await?;
        Some(evidence)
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
    let session = Session {
        runtime,
        store,
        actor: Actor::Worker(lease),
        permit,
        token,
    };
    let effect = permit.effect();
    let Some(before) = session.observe(false).await else {
        return if effect.capability == "project.task.read" {
            ProviderResult::NotDispatched
        } else {
            ProviderResult::WritePreflightFailed
        };
    };
    if effect.capability == "project.task.read" {
        return ProviderResult::Verified { evidence: before };
    }
    let Some((base, table, record)) = scope(&effect.target.resource) else {
        return ProviderResult::NotDispatched;
    };
    let Some(request) = session.request(&[base, table, record], true) else {
        return ProviderResult::NotDispatched;
    };
    let request = request.json(
        &json!({"fields":effect.arguments["fields"],"returnFieldsByFieldId":true,"typecast":false}),
    );
    if store.recheck_job_dispatch(lease, permit).await.is_err() {
        return ProviderResult::NotDispatched;
    }
    // The update response can contain unrelated cells. Verify independently
    // with another scoped list; never persist the response or retry the PATCH.
    match request.send().await {
        Ok(response) if rejected(AIRTABLE, response.status()) => {
            return super::write_refusal(response.status());
        }
        Ok(response) if response.status() == StatusCode::OK => (),
        _ => return ProviderResult::Uncertain,
    }
    match session.observe(true).await {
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
    Session {
        runtime,
        store,
        actor: Actor::Reviewer(human),
        permit,
        token: token?,
    }
    .observe(true)
    .await
}
