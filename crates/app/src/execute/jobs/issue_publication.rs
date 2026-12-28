//! One reviewed issue or linked comment. Recovery never issues a mutation.
use super::{Runtime, checked_endpoint, rejected, unique_record};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use openemployee_domain::presets::{
    issue_comment, issue_create, jira_comment, jira_create, linear_comment, linear_create,
};
use openemployee_store::{Human, Lease, LivePermit, ProviderResult, Store};
use reqwest::{RequestBuilder, StatusCode, header};
use serde_json::{Value, json};

mod jira;
mod jira_comments;
mod linear;

pub(crate) async fn check_assigned_comment<F: Future<Output = bool> + Send>(
    access: &openemployee_store::OperationAccess,
    effect: &openemployee_domain::Effect,
    key: Option<&openemployee_store::Keyring>,
    current: impl Fn() -> F,
) -> bool {
    match effect.capability.as_str() {
        linear_comment::CAPABILITY => linear::check_linear_comment(access, effect, key).await,
        jira_comment::CAPABILITY | jira_comment::DC_CAPABILITY => {
            jira_comments::check(access, effect, key, current).await
        }
        _ => false,
    }
}

pub(in crate::execute) fn handles(provider: &str, capability: &str) -> bool {
    if let Some(expected) = jira_comment::provider(capability) {
        return provider == expected;
    }
    if let Some(expected) = jira_create::provider(capability) {
        return provider == expected;
    }
    if provider == linear_create::PROVIDER {
        return matches!(
            capability,
            linear_create::CAPABILITY | linear_comment::CAPABILITY
        );
    }
    provider == issue_comment::PROVIDER
        && matches!(
            capability,
            issue_comment::CAPABILITY | issue_create::CAPABILITY
        )
}

enum Actor<'a> {
    Worker(&'a Lease),
    Reviewer(&'a Human),
}

// An incomplete first page can have no marker. A repeated reference is
// ambiguous even when one of the copies has since been edited.
fn candidate<'a>(rows: &'a Value, marker: &str) -> Option<Option<&'a Value>> {
    let items = rows.as_array()?;
    if items.len() > 100 {
        return None;
    }
    let mut found = None;
    for item in items {
        let body = item.get("body")?;
        if !body.is_null() && body.as_str()?.contains(marker) && found.replace(item).is_some() {
            return None;
        }
    }
    Some(found)
}

struct Session<'a> {
    runtime: &'a Runtime,
    store: &'a Store,
    permit: &'a LivePermit,
    token: &'a str,
    actor: Actor<'a>,
}

impl Session<'_> {
    async fn current(&self) -> Option<()> {
        match self.actor {
            Actor::Worker(lease) => self.store.recheck_record(lease, self.permit).await.ok(),
            Actor::Reviewer(who) => self
                .store
                .recheck_record_reconciliation(who, self.permit)
                .await
                .ok(),
        }
    }

    fn request(&self, builder: RequestBuilder) -> RequestBuilder {
        builder
            .bearer_auth(self.token)
            .header(header::ACCEPT, "application/vnd.github+json")
            .header(header::CACHE_CONTROL, "no-cache")
    }

    async fn get(&self, url: &str) -> Option<Value> {
        let (data, paged) = self.page(url).await?;
        (!paged).then_some(data)
    }

    async fn page(&self, url: &str) -> Option<(Value, bool)> {
        self.current().await?;
        let response = self
            .request(self.runtime.client.get(url))
            .send()
            .await
            .ok()?;
        if response.status() != StatusCode::OK
            || response.headers().contains_key(header::CONTENT_RANGE)
        {
            return None;
        }
        let paged = response.headers().contains_key(header::LINK);
        Some((
            unique_record(response, 1_048_576, Some(self.token)).await?,
            paged,
        ))
    }

    fn repo(&self) -> &str {
        self.permit.connection().endpoint.trim_end_matches('/')
    }

    fn issue_url(&self) -> String {
        format!(
            "{}/issues/{}",
            self.repo(),
            self.permit.effect().target.resource
        )
    }

    async fn issue(&self, dispatch: bool) -> Option<()> {
        let effect = self.permit.effect();
        let issue = self.issue_url();
        let data = self.get(&issue).await?;
        if data["url"] != issue
            || data["repository_url"] != self.repo()
            || data["number"].as_u64()?.to_string() != effect.target.resource
            || data["id"].as_u64()?.to_string() != effect.arguments["issue_id"].as_str()?
            || data.get("pull_request").is_some()
        {
            return None;
        }
        if dispatch {
            let [assignee] = data["assignees"].as_array()?.as_slice() else {
                return None;
            };
            if data["locked"] != false
                || data["state"] != "open"
                || assignee["login"].as_str()? != self.permit.comment_assignee()?
            {
                return None;
            }
        }
        Some(())
    }

    async fn author(&self) -> Option<Value> {
        let mut user = checked_endpoint(self.repo()).ok()?;
        user.set_path("/user");
        let profile = self.get(user.as_str()).await?;
        (profile["id"].as_u64()?.to_string()
            == self.permit.effect().arguments["author_id"].as_str()?)
        .then_some(profile)
    }

    async fn repository(&self, writing: bool) -> Option<()> {
        let row = self.get(self.repo()).await?;
        (row["url"] == self.repo()
            && row["full_name"] == self.permit.effect().arguments["repository"]
            && row["has_issues"] == true
            && (!writing || (row["archived"] == false && row["disabled"] == false)))
            .then_some(())
    }

    fn match_issue(&self, item: &Value) -> Option<(u64, u64)> {
        let args = &self.permit.effect().arguments;
        let id = item["id"].as_u64()?;
        let number = item["number"].as_u64()?;
        (id > 0
            && number > 0
            && item.get("pull_request").is_none()
            && item["url"] == format!("{}/issues/{number}", self.repo())
            && item["repository_url"] == self.repo()
            && item["title"] == args["title"]
            && item["body"] == args["body"]
            && item["user"]["id"].as_u64()?.to_string() == args["author_id"].as_str()?)
        .then_some((number, id))
    }

    async fn verify_issue(&self, item: &Value) -> Option<Value> {
        let expected = self.match_issue(item)?;
        let (number, id) = expected;
        let direct = self
            .get(&format!("{}/issues/{number}", self.repo()))
            .await?;
        if self.match_issue(&direct)? != expected {
            return None;
        }
        if item.get("created_at").is_some() && direct["created_at"] != item["created_at"] {
            return None;
        }
        self.current().await?;
        self.permit
            .issue_receipt(&number.to_string(), &id.to_string())
    }

    async fn recover_issue(&self, author: &Value) -> Option<Value> {
        self.repository(false).await?;
        let (rows, paged) = self
            .page(&format!("{}/issues?state=all&per_page=100", self.repo()))
            .await?;
        let marker = self.permit.effect().arguments["body"]
            .as_str()?
            .lines()
            .next_back()?;
        let found = candidate(&rows, marker)?;
        if !paged {
            return self.verify_issue(found?).await;
        }
        self.recover_recent(author, marker, found).await
    }

    // Build a separate query from the checked account and local journal.
    // A Link header signals incompleteness; its URL is never a destination.
    async fn recover_recent(
        &self,
        author: &Value,
        marker: &str,
        seen: Option<&Value>,
    ) -> Option<Value> {
        let login = author["login"].as_str()?;
        if !(1..=39).contains(&login.len())
            || login.starts_with('-')
            || login.ends_with('-')
            || !login
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return None;
        }
        let started = self.permit.recovery_started_at()?;
        let skew = Duration::minutes(5);
        let lower = started.checked_sub_signed(skew)?;
        let upper = started.checked_add_signed(skew)?;
        // GitHub's since is exclusive and based on updated_at, not created_at.
        let since = lower
            .checked_sub_signed(Duration::seconds(1))?
            .to_rfc3339_opts(SecondsFormat::Secs, true);
        let mut url = checked_endpoint(&format!("{}/issues", self.repo())).ok()?;
        url.query_pairs_mut()
            .append_pair("state", "all")
            .append_pair("per_page", "100")
            .append_pair("creator", login)
            .append_pair("since", &since);
        let rows = self.get(url.as_str()).await?;
        let item = candidate(&rows, marker)??;
        let mut ids = std::collections::BTreeSet::new();
        for row in rows.as_array()? {
            let created = row["created_at"].as_str()?.parse::<DateTime<Utc>>().ok()?;
            let updated = row["updated_at"].as_str()?.parse::<DateTime<Utc>>().ok()?;
            let number = row["number"].as_u64()?;
            let id = row["id"].as_u64()?;
            if number == 0
                || id == 0
                || !ids.insert(id)
                || row["url"] != format!("{}/issues/{number}", self.repo())
                || row["repository_url"] != self.repo()
                || row["user"]["id"] != author["id"]
                || row["user"]["login"] != login
                || updated < created
                || updated < lower
            {
                return None;
            }
        }
        let created = item["created_at"].as_str()?.parse::<DateTime<Utc>>().ok()?;
        if !(lower..=upper).contains(&created) {
            return None;
        }
        if let Some(first) = seen
            && (self.match_issue(first)? != self.match_issue(item)?
                || first["created_at"] != item["created_at"])
        {
            return None;
        }
        self.verify_issue(item).await
    }

    fn match_comment(&self, item: &Value) -> Option<String> {
        let args = &self.permit.effect().arguments;
        let id = item["id"].as_u64()?;
        (id > 0
            && item["url"] == format!("{}/issues/comments/{id}", self.repo())
            && item["issue_url"] == self.issue_url()
            && item["body"] == args["body"]
            && item["user"]["id"].as_u64()?.to_string() == args["author_id"].as_str()?)
        .then(|| id.to_string())
    }

    async fn verify(&self, id: &str) -> Option<Value> {
        let item = self
            .get(&format!("{}/issues/comments/{id}", self.repo()))
            .await?;
        if self.match_comment(&item)? != id {
            return None;
        }
        self.issue(false).await?;
        self.current().await?;
        self.permit.comment_receipt(id)
    }

    async fn read_back(&self) -> Option<Value> {
        if jira_comment::provider(&self.permit.effect().capability).is_some() {
            return self.recover_jira_comment().await;
        }
        if self.permit.effect().capability == linear_comment::CAPABILITY {
            return self.linear_comment_proof().await;
        }
        if jira_create::provider(&self.permit.effect().capability).is_some() {
            return self.jira_recover().await;
        }
        if self.permit.effect().capability == linear_create::CAPABILITY {
            return self.linear_read_back(None).await;
        }
        let author = self.author().await?;
        if self.permit.effect().capability == issue_create::CAPABILITY {
            return self.recover_issue(&author).await;
        }
        self.issue(false).await?;
        // Never infer identity from the body alone, or follow a provider link.
        let rows = self
            .get(&format!("{}/comments?per_page=100", self.issue_url()))
            .await?;
        let items = rows.as_array()?;
        if items.len() > 100 {
            return None;
        }
        let mut matching = items
            .iter()
            .filter(|row| row["body"] == self.permit.effect().arguments["body"]);
        let id = self.match_comment(matching.next()?)?;
        if matching.next().is_some() {
            return None;
        }
        self.verify(&id).await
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
        permit,
        token,
        actor: Actor::Worker(lease),
    };
    if jira_comment::provider(&permit.effect().capability).is_some() {
        return session.post_jira_comment(lease).await;
    }
    if jira_create::provider(&permit.effect().capability).is_some() {
        return session.jira_publish(lease).await;
    }
    if permit.effect().capability == linear_comment::CAPABILITY {
        return session.linear_comment(lease).await;
    }
    if permit.effect().capability == linear_create::CAPABILITY {
        return session.linear_publish(lease).await;
    }
    if session.author().await.is_none() {
        return ProviderResult::NotDispatched;
    }
    let create = permit.effect().capability == issue_create::CAPABILITY;
    let args = &permit.effect().arguments;
    let (url, body) = if create {
        if session.repository(true).await.is_none() {
            return ProviderResult::NotDispatched;
        }
        (
            format!("{}/issues", session.repo()),
            json!({"title":args["title"],"body":args["body"]}),
        )
    } else {
        if session.issue(true).await.is_none() {
            return ProviderResult::NotDispatched;
        }
        (
            format!("{}/comments", session.issue_url()),
            json!({"body":args["body"]}),
        )
    };
    let send = session.request(runtime.client.post(url)).json(&body);
    if store.recheck_write_dispatch(lease, permit).await.is_err() {
        return ProviderResult::NotDispatched;
    }
    let response = match send.send().await {
        Ok(r) if rejected(&permit.connection().provider, r.status()) => {
            return ProviderResult::NotDispatched;
        }
        Ok(r)
            if r.status() == StatusCode::CREATED
                && !r.headers().contains_key(header::CONTENT_RANGE) =>
        {
            r
        }
        _ => return ProviderResult::Uncertain,
    };
    let Some(data) = unique_record(response, 128_000, Some(token)).await else {
        return ProviderResult::Uncertain;
    };
    let evidence = if create {
        session.verify_issue(&data).await
    } else if let Some(id) = session.match_comment(&data) {
        session.verify(&id).await
    } else {
        None
    };
    evidence.map_or(ProviderResult::Uncertain, |evidence| {
        ProviderResult::Verified { evidence }
    })
}

pub(in crate::execute) async fn reconcile(
    runtime: &Runtime,
    store: &Store,
    reviewer: &Human,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    Session {
        runtime,
        store,
        permit,
        token: token?,
        actor: Actor::Reviewer(reviewer),
    }
    .read_back()
    .await
}
