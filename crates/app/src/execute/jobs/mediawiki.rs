//! A single reviewed plain-text substitution. Only preflight asks for a
//! CSRF token; recovery cannot obtain a token or submit an edit.
use super::{Runtime, checked_endpoint, complete_record, rejected, unique_record, write_refusal};
use openemployee_domain::{
    Effect,
    presets::jobs::{MEDIAWIKI, mediawiki as wiki},
};
use openemployee_store::{Human, Lease, LivePermit, ProviderResult, Store};
use reqwest::RequestBuilder;
use serde_json::Value;
use zeroize::Zeroizing;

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

struct Page<'a> {
    title: &'a str,
    rev: u32,
    revision: &'a Value,
    text: &'a str,
}

fn inspect<'a>(v: &'a Value, e: &Effect) -> Option<Page<'a>> {
    let w = wiki::Workflow::parse(e.arguments.get("workflow")?)?;
    let query = &v["query"];
    let user = &query["userinfo"];
    let [page] = query["pages"].as_array()?.as_slice() else {
        return None;
    };
    let [revision] = page["revisions"].as_array()?.as_slice() else {
        return None;
    };
    let slots = revision["slots"].as_object()?;
    let slot = slots.get("main")?;
    let rev = wiki::revision(&revision["revid"])?;
    if v["batchcomplete"] != true
        || v.as_object()?.len() != 2
        || query["general"]["wikiid"] != w.wiki_id
        || user["id"] != w.actor_id
        || user["name"] != w.actor_name
        || user.get("anon").is_some()
        || user.get("temp").is_some()
        || query.get("redirects").is_some()
        || page["pageid"] != wiki::page_id(&e.target.resource)?
        || page["ns"] != 0
        || page["lastrevid"] != rev
        || page["contentmodel"] != "text"
        || ["missing", "invalid", "redirect", "special", "known"]
            .iter()
            .any(|k| page.get(*k).is_some())
        || [
            "texthidden",
            "commenthidden",
            "userhidden",
            "suppressed",
            "contenthidden",
        ]
        .iter()
        .any(|k| revision.get(*k).is_some() || slot.get(*k).is_some())
        || slots.len() != 1
        || slot["contentmodel"] != "text"
        || slot["contentformat"] != "text/plain"
    {
        return None;
    }
    let title = page["title"].as_str().filter(|s| wiki::label(s))?;
    let text = slot["content"].as_str().filter(|s| wiki::text(s))?;
    Some(Page {
        title,
        rev,
        revision,
        text,
    })
}

fn marker(permit: &LivePermit) -> String {
    format!("OpenEmployee amendment {}", permit.id())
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

    fn request(&self, write: bool) -> Option<RequestBuilder> {
        let mut url = checked_endpoint(&self.permit.connection().endpoint).ok()?;
        url.path_segments_mut().ok()?.pop_if_empty().push("api.php");
        let client = &self.runtime.client;
        let request = if write {
            client.post(url)
        } else {
            client.get(url)
        };
        Some(super::api_request(MEDIAWIKI, request, Some(self.token)))
    }

    async fn current(&self, preflight: bool) -> Option<Value> {
        let effect = self.permit.effect();
        let id = wiki::page_id(&effect.target.resource)?.to_string();
        let w = wiki::Workflow::parse(effect.arguments.get("workflow")?)?;
        let meta = if preflight {
            if !matches!(self.authority, Authority::Live(_)) || effect.capability != wiki::AMEND {
                return None;
            }
            "siteinfo|userinfo|tokens"
        } else {
            "siteinfo|userinfo"
        };
        let mut request = self.request(false)?.query(&[
            ("format", "json"),
            ("formatversion", "2"),
            ("action", "query"),
            ("assert", "user"),
            ("assertuser", &w.actor_name),
            ("meta", meta),
            ("siprop", "general"),
            ("prop", "info|revisions"),
            ("pageids", id.as_str()),
            ("rvslots", "*"),
            ("rvprop", "ids|user|userid|comment|content|contentmodel"),
        ]);
        if preflight {
            request = request.query(&[("type", "csrf")]);
        }
        self.check().await?;
        let response = request.send().await.ok()?;
        if !complete_record(&response) {
            return None;
        }
        let body = unique_record(response, 128_000, Some(self.token)).await?;
        if body["query"].get("tokens").is_some() != preflight {
            return None;
        }
        self.check().await?;
        Some(body)
    }

    async fn read(&self) -> Option<Value> {
        let e = self.permit.effect();
        let body = self.current(false).await?;
        let page = inspect(&body, e)?;
        wiki::observation(e, page.title, page.rev, page.text)
    }

    async fn prepare(&self) -> Option<RequestBuilder> {
        let e = self.permit.effect();
        let args = &e.arguments;
        let w = wiki::Workflow::parse(args.get("workflow")?)?;
        let body = self.current(true).await?;
        let page = inspect(&body, e)?;
        if args.get("revision")? != page.rev
            || args.get("page_title")? != page.title
            || args.get("original")? != page.text
        {
            return None;
        }
        let token = body["query"]["tokens"]["csrftoken"].as_str()?;
        let base = token.strip_suffix("+\\")?;
        if !(32..=128).contains(&base.len()) || !base.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let text = wiki::amended(e)?;
        if text.contains(token) || text.contains(self.token) {
            return None;
        }
        let id = wiki::page_id(&e.target.resource)?.to_string();
        let rev = page.rev.to_string();
        let summary = marker(self.permit);
        let form = Zeroizing::new(
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs([
                    ("format", "json"),
                    ("formatversion", "2"),
                    ("action", "edit"),
                    ("pageid", &id),
                    ("baserevid", &rev),
                    ("nocreate", "1"),
                    ("assert", "user"),
                    ("assertuser", &w.actor_name),
                    ("watchlist", "nochange"),
                    ("contentmodel", "text"),
                    ("contentformat", "text/plain"),
                    ("text", &text),
                    ("summary", &summary),
                    ("token", token),
                ])
                .finish(),
        );
        Some(
            self.request(true)?
                .header(
                    reqwest::header::CONTENT_TYPE,
                    "application/x-www-form-urlencoded",
                )
                .body(form.as_bytes().to_vec()),
        )
    }

    async fn readback(&self, acknowledged: Option<u32>) -> Option<Value> {
        let e = self.permit.effect();
        let args = &e.arguments;
        let w = wiki::Workflow::parse(args.get("workflow")?)?;
        let body = self.current(false).await?;
        let page = inspect(&body, e)?;
        if acknowledged.is_some_and(|rev| rev != page.rev)
            || args.get("page_title")? != page.title
            || page.text != wiki::amended(e)?
            || page.revision.get("parentid")? != args.get("revision")?
            || page.revision["userid"] != w.actor_id
            || page.revision["user"] != w.actor_name
            || page.revision["comment"] != marker(self.permit)
        {
            return None;
        }
        wiki::receipt(e, self.permit.id(), page.rev)
    }
}

fn acknowledgement(reply: &Value, effect: &Effect) -> Result<u32, ProviderResult> {
    let unknown = ProviderResult::Uncertain;
    if reply.as_object().is_none_or(|o| o.len() != 1) {
        return Err(unknown);
    }
    if let Some(error) = reply.get("error") {
        return Err(match error["code"].as_str() {
            // This is a definitive refusal of a submitted edit, not a
            // failed preflight. Never tell the reviewer nothing was sent.
            Some("editconflict" | "missingtitle" | "pagedeleted") => ProviderResult::NotDispatched,
            Some(
                "permissiondenied"
                | "protectedpage"
                | "badtoken"
                | "assertuserfailed"
                | "assertnameduserfailed",
            ) => ProviderResult::WriteAccessDenied,
            Some("ratelimited") => ProviderResult::WriteRateLimited,
            _ => unknown,
        });
    }
    let edit = &reply["edit"];
    if edit["result"] != "Success"
        || edit.get("nochange").is_some()
        || edit.get("new").is_some()
        || edit["title"] != effect.arguments["page_title"]
        || edit["oldrevid"] != effect.arguments["revision"]
        || edit["pageid"]
            != wiki::page_id(&effect.target.resource).ok_or(ProviderResult::Uncertain)?
    {
        return Err(unknown);
    }
    wiki::revision(&edit["newrevid"])
        .filter(|rev| Some(*rev) > wiki::revision(&edit["oldrevid"]))
        .ok_or(unknown)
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
    if permit.effect().capability == wiki::READ {
        return match reader.read().await {
            Some(evidence) => ProviderResult::Verified { evidence },
            None => ProviderResult::NotDispatched,
        };
    }
    let Some(request) = reader.prepare().await else {
        return ProviderResult::WritePreflightFailed;
    };
    if store.recheck_job_dispatch(lease, permit).await.is_err() {
        return ProviderResult::NotDispatched;
    }
    let Ok(response) = request.send().await else {
        return ProviderResult::Uncertain;
    };
    if rejected(MEDIAWIKI, response.status()) {
        return write_refusal(response.status());
    }
    if !complete_record(&response) {
        return ProviderResult::Uncertain;
    }
    let Some(reply) = unique_record(response, 64_000, Some(token)).await else {
        return ProviderResult::Uncertain;
    };
    let rev = match acknowledgement(&reply, permit.effect()) {
        Ok(rev) => rev,
        Err(outcome) => return outcome,
    };
    match reader.readback(Some(rev)).await {
        Some(evidence) => ProviderResult::Verified { evidence },
        None => ProviderResult::Uncertain,
    }
}

pub(in crate::execute) async fn reconcile(
    runtime: &Runtime,
    store: &Store,
    actor: &Human,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    Reader {
        runtime,
        store,
        permit,
        authority: Authority::Recovery(actor),
        token: token?,
    }
    .readback(None)
    .await
}
