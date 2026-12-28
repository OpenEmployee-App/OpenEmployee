//! Recovery uses the generated UUID, never a title search or another mutation.
use super::*;
use crate::execute::issue_import::linear::{SETUP, current_user_and_team, data};
use crate::execute::issue_import::linear::{open_assignee, query};
use linear_create::Destination;
use openemployee_domain::Effect;
use openemployee_store::{Keyring, OperationAccess};

const COMMENT: &str = "query OpenEmployeePublishedComment($id: String!) { viewer { id active app isMe organization { id } } comment(id: $id) { id body createdAt archivedAt user { id } issue { id identifier team { id key archivedAt organization { id } } } } }";

fn assigned(effect: &Effect, data: &Value) -> bool {
    let Some(scope) = linear_comment::Scope::reviewed(effect) else {
        return false;
    };
    let item = &data["issue"];
    matches(&scope.destination, data, &item["team"])
        && item["id"] == effect.arguments["issue_id"]
        && open_assignee(
            scope.destination.workspace_id,
            &effect.target.resource,
            item,
        )
        .flatten()
        .is_some_and(|id| id == scope.assignee_id.to_string())
}

async fn response_data(request: RequestBuilder, token: &str) -> Option<Value> {
    let response = request.send().await.ok()?;
    if response.status() != StatusCode::OK || response.headers().contains_key(header::CONTENT_RANGE)
    {
        return None;
    }
    let body = unique_record(response, 64 * 1024, Some(token)).await?;
    if body.get("error").is_some() {
        return None;
    }
    data(&body).cloned()
}

pub(crate) async fn check_linear_comment(
    access: &OperationAccess,
    effect: &Effect,
    key: Option<&Keyring>,
) -> bool {
    let Ok(Some(token)) = access.credential(key) else {
        return false;
    };
    let Ok(runtime) = Runtime::new(std::time::Duration::from_secs(15)) else {
        return false;
    };
    let request = runtime
        .client
        .post(format!("{}/graphql", access.endpoint.trim_end_matches('/')))
        .bearer_auth(token.as_str())
        .header(header::CACHE_CONTROL, "no-cache")
        .json(&query(&effect.target.resource, false));
    response_data(request, token.as_str())
        .await
        .is_some_and(|data| assigned(effect, &data))
}

const READ: &str = "query OpenEmployeePublishedIssue($id: String!) { viewer { id active app isMe organization { id } } issue(id: $id) { id identifier title description createdAt archivedAt creator { id } team { id key archivedAt organization { id } } } }";

fn matches(scope: &Destination, reply: &Value, team: &Value) -> bool {
    current_user_and_team(
        reply,
        team,
        scope.workspace_id,
        scope.author_id,
        scope.team_id,
        &scope.team_key,
    )
}

impl Session<'_> {
    fn linear_request(&self, query: &str, variables: Value) -> RequestBuilder {
        let base = self.permit.connection().endpoint.trim_end_matches('/');
        self.runtime
            .client
            .post(format!("{base}/graphql"))
            .bearer_auth(self.token)
            .header(header::CACHE_CONTROL, "no-cache")
            .json(&json!({"query":query,"variables":variables}))
    }

    async fn linear_response(&self, request: RequestBuilder) -> Option<Value> {
        response_data(request, self.token).await
    }

    async fn linear_preflight(&self, scope: &Destination) -> Option<()> {
        self.current().await?;
        let reply = self
            .linear_response(self.linear_request(SETUP, json!({"id":scope.team_id})))
            .await?;
        matches(scope, &reply, &reply["team"]).then_some(())
    }

    pub(super) async fn linear_comment(&self, lease: &Lease) -> ProviderResult {
        let effect = self.permit.effect();
        let args = &effect.arguments;
        let request = self.linear_request(
            linear_comment::CREATE,
            json!({"input":{
                "id":args["comment_id"],"issueId":args["issue_id"],"body":args["body"]
            }}),
        );
        let check = self
            .runtime
            .client
            .post(format!("{}/graphql", self.repo()))
            .bearer_auth(self.token)
            .header(header::CACHE_CONTROL, "no-cache")
            .json(&query(&effect.target.resource, false));
        if self.current().await.is_none()
            || !self
                .linear_response(check)
                .await
                .is_some_and(|data| assigned(effect, &data))
            || self
                .store
                .recheck_write_dispatch(lease, self.permit)
                .await
                .is_err()
        {
            return ProviderResult::NotDispatched;
        }
        let Some(data) = self.linear_response(request).await else {
            return ProviderResult::Uncertain;
        };
        if data["commentCreate"]["success"] != true
            || data["commentCreate"]["comment"]["id"] != args["comment_id"]
        {
            return ProviderResult::Uncertain;
        }
        self.linear_comment_proof()
            .await
            .map_or(ProviderResult::Uncertain, |evidence| {
                ProviderResult::Verified { evidence }
            })
    }

    pub(super) async fn linear_comment_proof(&self) -> Option<Value> {
        let effect = self.permit.effect();
        let scope = linear_comment::Scope::reviewed(effect)?;
        let args = &effect.arguments;
        self.current().await?;
        let data = self
            .linear_response(self.linear_request(COMMENT, json!({"id":args["comment_id"]})))
            .await?;
        let comment = &data["comment"];
        let issue = &comment["issue"];
        let at = self.permit.recovery_started_at().unwrap_or_else(Utc::now);
        let created = DateTime::parse_from_rfc3339(comment["createdAt"].as_str()?)
            .ok()?
            .with_timezone(&Utc);
        // The issue may have changed owners since the write. Match only this
        // comment and its original issue, never a similar message on the new work.
        if !matches(&scope.destination, &data, &issue["team"])
            || issue["id"] != args["issue_id"]
            || issue["identifier"] != effect.target.resource
            || comment["user"]["id"] != args["author_id"]
            || comment["id"] != args["comment_id"]
            || comment["body"] != args["body"]
            || comment.get("archivedAt") != Some(&Value::Null)
            || created < at - Duration::minutes(5)
            || created > at + Duration::minutes(5)
        {
            return None;
        }
        self.current().await?;
        self.permit.comment_receipt(comment["id"].as_str()?)
    }

    pub(super) async fn linear_publish(&self, lease: &Lease) -> ProviderResult {
        let effect = self.permit.effect();
        let Some(scope) = Destination::reviewed(effect) else {
            return ProviderResult::NotDispatched;
        };
        if self.linear_preflight(&scope).await.is_none() {
            return ProviderResult::NotDispatched;
        }
        let args = &effect.arguments;
        let send=self.linear_request(linear_create::CREATE,json!({"input":{
            "id":args["issue_id"],"teamId":scope.team_id,"title":args["title"],"description":args["body"]
        }}));
        if self
            .store
            .recheck_write_dispatch(lease, self.permit)
            .await
            .is_err()
        {
            return ProviderResult::NotDispatched;
        }
        let Some(reply) = self.linear_response(send).await else {
            return ProviderResult::Uncertain;
        };
        let created = &reply["issueCreate"];
        let Some(identifier) = created["issue"]["identifier"].as_str() else {
            return ProviderResult::Uncertain;
        };
        if created["success"] != true
            || created["issue"]["id"] != args["issue_id"]
            || !scope.allows(identifier)
        {
            return ProviderResult::Uncertain;
        }
        self.linear_read_back(Some(identifier))
            .await
            .map_or(ProviderResult::Uncertain, |evidence| {
                ProviderResult::Verified { evidence }
            })
    }

    pub(super) async fn linear_read_back(&self, expected: Option<&str>) -> Option<Value> {
        let effect = self.permit.effect();
        let scope = Destination::reviewed(effect)?;
        let args = &effect.arguments;
        self.current().await?;
        let reply = self
            .linear_response(self.linear_request(READ, json!({"id":args["issue_id"]})))
            .await?;
        let item = &reply["issue"];
        let identifier = item["identifier"].as_str()?;
        if !matches(&scope, &reply, &item["team"])
            || expected.is_some_and(|key| key != identifier)
            || item["creator"]["id"] != args["author_id"]
            || item["id"] != args["issue_id"]
            || item["title"] != args["title"]
            || item["description"] != args["body"]
            || item.get("archivedAt") != Some(&Value::Null)
        {
            return None;
        }
        if expected.is_none() {
            let started = self.permit.recovery_started_at()?;
            let created = DateTime::parse_from_rfc3339(item["createdAt"].as_str()?)
                .ok()?
                .with_timezone(&Utc);
            if created < started - Duration::minutes(5) || created > started + Duration::minutes(5)
            {
                return None;
            }
        }
        self.current().await?;
        self.permit.issue_receipt(identifier, item["id"].as_str()?)
    }
}
