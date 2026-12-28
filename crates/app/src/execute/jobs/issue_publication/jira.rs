//! Only the bound API root is used, never response-provided URLs.
use super::*;
use jira_create::{Destination, Site};

pub(super) fn account(value: &Value, site: &Site, required: &str) -> bool {
    if let Site::DataCenter { .. } = site {
        return value["active"] == true
            && value.get("accountId").is_none()
            && value.get("accountType").is_none()
            && value["name"].as_str().is_some_and(|name| {
                !name.is_empty()
                    && name.trim() == name
                    && name.len() <= 255
                    && !name.chars().any(char::is_control)
            })
            && value["key"]
                .as_str()
                .and_then(openemployee_store::issue_import::data_center::actor)
                .as_deref()
                == Some(required);
    }
    value["accountType"] == "atlassian" && value["active"] == true && value["accountId"] == required
}

fn project(value: &Value, scope: &Destination) -> bool {
    value["id"] == scope.project_id
        && value["key"] == scope.project_key
        && ["archived", "deleted"]
            .iter()
            .all(|k| value.get(k).is_none_or(|v| v == false))
}

fn kind(value: &Value, scope: &Destination) -> bool {
    value["id"] == scope.issue_type_id
        && value["name"] == scope.issue_type
        && value["subtask"] == false
}

fn identity<'a>(value: &'a Value, scope: &Destination) -> Option<(&'a str, &'a str)> {
    let id = value.get("id")?.as_str()?;
    let key = value.get("key")?.as_str()?;
    let self_matches = match &scope.site {
        Site::Cloud { .. } => true,
        Site::DataCenter { jira_dc_site } => {
            value["self"] == format!("{jira_dc_site}/rest/api/2/issue/{id}")
        }
    };
    (self_matches
        && openemployee_store::Track::valid_identity(scope.site.provider(), id)
        && scope.allows(key))
    .then_some((id, key))
}

pub(super) async fn response(
    token: &str,
    request: RequestBuilder,
    expected: StatusCode,
) -> Option<Value> {
    let response = request
        .bearer_auth(token)
        .header(header::ACCEPT, "application/json")
        .header(header::CACHE_CONTROL, "no-cache")
        .send()
        .await
        .ok()?;
    if response.status() != expected
        || response.headers().contains_key(header::CONTENT_RANGE)
        || response.headers().contains_key(header::LINK)
    {
        return None;
    }
    let body = unique_record(response, 256 * 1024, Some(token)).await?;
    if !body.is_object()
        || body.get("error").is_some()
        || body
            .get("errors")
            .is_some_and(|v| v.as_object().is_none_or(|m| !m.is_empty()))
        || ["errorMessages", "warningMessages"].iter().any(|k| {
            body.get(k)
                .is_some_and(|v| v.as_array().is_none_or(|a| !a.is_empty()))
        })
    {
        return None;
    }
    Some(body)
}

impl Session<'_> {
    pub(super) fn jira_url(&self, path: &str) -> String {
        let api = if self.permit.connection().provider == jira_create::DC_PROVIDER {
            "2"
        } else {
            "3"
        };
        format!("{}/rest/api/{api}/{path}", self.repo())
    }

    pub(super) async fn jira_get(&self, path: &str, params: &[(&str, &str)]) -> Option<Value> {
        self.current().await?;
        response(
            self.token,
            self.runtime.client.get(self.jira_url(path)).query(params),
            StatusCode::OK,
        )
        .await
    }

    async fn jira_authority(&self, scope: &Destination, writing: bool) -> Option<()> {
        if let Site::DataCenter { jira_dc_site } = &scope.site {
            let info = self.jira_get("serverInfo", &[]).await?;
            if info["baseUrl"] != *jira_dc_site || info["deploymentType"] != "Data Center" {
                return None;
            }
        }
        let actor = self.jira_get("myself", &[]).await?;
        if !account(&actor, &scope.site, &scope.author_id) {
            return None;
        }
        let selected = self
            .jira_get(
                &format!("project/{}", scope.project_id),
                &[("expand", "issueTypes")],
            )
            .await?;
        if !project(&selected, scope)
            || (matches!(scope.site, Site::DataCenter { .. })
                && selected["self"] != self.jira_url(&format!("project/{}", scope.project_id)))
        {
            return None;
        }
        if writing {
            let mut types = selected["issueTypes"]
                .as_array()?
                .iter()
                .filter(|row| row["id"] == scope.issue_type_id);
            if !kind(types.next()?, scope) || types.next().is_some() {
                return None;
            }
            let data = self
                .jira_get(
                    "mypermissions",
                    &[
                        ("projectId", &scope.project_id),
                        ("permissions", "BROWSE_PROJECTS,CREATE_ISSUES"),
                    ],
                )
                .await?;
            for key in ["BROWSE_PROJECTS", "CREATE_ISSUES"] {
                let permission = &data["permissions"][key];
                if permission["key"] != key || permission["havePermission"] != true {
                    return None;
                }
            }
        }
        Some(())
    }

    async fn jira_verify(&self, scope: &Destination, id: &str, key: &str) -> Option<Value> {
        let issue = self
            .jira_get(
                &format!("issue/{id}"),
                &[(
                    "fields",
                    "project,issuetype,summary,description,labels,creator,created",
                )],
            )
            .await?;
        let fields = issue.get("fields")?;
        let args = &self.permit.effect().arguments;
        let created = fields["created"].as_str()?;
        let created = DateTime::parse_from_rfc3339(created)
            .or_else(|_| DateTime::parse_from_str(created, "%Y-%m-%dT%H:%M:%S%.f%z"))
            .ok()?
            .with_timezone(&Utc);
        let at = self.permit.recovery_started_at().unwrap_or_else(Utc::now);
        if identity(&issue, scope)? != (id, key)
            || !account(&fields["creator"], &scope.site, &scope.author_id)
            || !kind(&fields["issuetype"], scope)
            || !project(&fields["project"], scope)
            || fields["summary"] != args["title"]
            || fields["description"]
                != args[if matches!(scope.site, Site::Cloud { .. }) {
                    "document"
                } else {
                    "body"
                }]
            || fields["labels"] != json!([args["label"]])
            || created < at - Duration::minutes(5)
            || created > at + Duration::minutes(5)
        {
            return None;
        }
        self.current().await?;
        self.permit.issue_receipt(key, id)
    }

    pub(super) async fn jira_publish(&self, lease: &Lease) -> ProviderResult {
        let effect = self.permit.effect();
        let Some(scope) = Destination::reviewed(effect) else {
            return ProviderResult::NotDispatched;
        };
        if self.jira_authority(&scope, true).await.is_none() {
            return ProviderResult::NotDispatched;
        }
        let args = &effect.arguments;
        let request = self
            .runtime
            .client
            .post(self.jira_url("issue"))
            .json(&json!({"fields":{
                "project":{"id":scope.project_id},"issuetype":{"id":scope.issue_type_id},
                "summary":args["title"],"description":args[if matches!(scope.site,Site::Cloud{..}){"document"}else{"body"}],"labels":[args["label"]]
            }}));
        if self
            .store
            .recheck_write_dispatch(lease, self.permit)
            .await
            .is_err()
        {
            return ProviderResult::NotDispatched;
        }
        let Some(result) = response(self.token, request, StatusCode::CREATED).await else {
            return ProviderResult::Uncertain;
        };
        let Some((id, key)) = identity(&result, &scope) else {
            return ProviderResult::Uncertain;
        };
        self.jira_verify(&scope, id, key)
            .await
            .map_or(ProviderResult::Uncertain, |evidence| {
                ProviderResult::Verified { evidence }
            })
    }

    pub(super) async fn jira_recover(&self) -> Option<Value> {
        self.permit.recovery_started_at()?;
        let effect = self.permit.effect();
        let scope = Destination::reviewed(effect)?;
        self.jira_authority(&scope, false).await?;
        // Both JQL values have a closed grammar. The title and body are never searched.
        let query = format!(
            "project = {} AND labels = \"{}\"",
            scope.project_id,
            effect.arguments["label"].as_str()?
        );
        let results = self
            .jira_get(
                if matches!(scope.site, Site::Cloud { .. }) {
                    "search/jql"
                } else {
                    "search"
                },
                &[("jql", &query), ("maxResults", "2"), ("fields", "id,key")],
            )
            .await?;
        let complete = match scope.site {
            Site::Cloud { .. } => {
                results["isLast"] == true && results.get("total").is_none_or(|n| n == 1)
            }
            Site::DataCenter { .. } => {
                results["startAt"] == 0
                    && results["total"] == 1
                    && results["maxResults"].as_u64().is_some_and(|n| n > 0)
                    && results.get("isLast").is_none_or(|v| v == true)
            }
        };
        if !complete || !results["nextPageToken"].is_null() {
            return None;
        }
        let [item] = results["issues"].as_array()?.as_slice() else {
            return None;
        };
        let (id, key) = identity(item, &scope)?;
        self.jira_verify(&scope, id, key).await
    }
}
