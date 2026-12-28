//! Jira allocates the comment ID. On an uncertain POST the broker must
//! locate its reference on the original issue and verify that exact comment.
use super::*;
use jira_comment::{Scope, Site};
use openemployee_domain::Effect;
use openemployee_store::{Keyring, OperationAccess, Track};

fn correct_dc_server(info: &Value, site: &str) -> bool {
    info["baseUrl"] == site && info["deploymentType"] == "Data Center"
}

fn same_issue(value: &Value, scope: &Scope, key: &str) -> bool {
    let project = &value["fields"]["project"];
    if let Site::DataCenter { jira_dc_site } = &scope.site
        && (value["self"] != format!("{jira_dc_site}/rest/api/2/issue/{}", scope.issue_id)
            || project["self"] != format!("{jira_dc_site}/rest/api/2/project/{}", scope.project_id))
    {
        return false;
    }
    value["id"] == scope.issue_id
        && value["key"] == key
        && project["id"] == scope.project_id
        && project["key"] == scope.project_key
        && matches!(
            project["projectTypeKey"].as_str(),
            Some("software" | "business")
        )
        && ["archived", "deleted"]
            .iter()
            .all(|key| project.get(key).is_none_or(|flag| flag == false))
}

async fn eligible<F: Future<Output = bool> + Send>(
    runtime: &Runtime,
    access: &OperationAccess,
    effect: &Effect,
    token: &str,
    current: impl Fn() -> F,
) -> Option<()> {
    let scope = Scope::reviewed(effect)?;
    let version = match scope.site {
        Site::Cloud { .. } => 3,
        Site::DataCenter { .. } => 2,
    };
    let base = format!(
        "{}/rest/api/{version}",
        access.endpoint.trim_end_matches('/')
    );
    let get = |path: &str| runtime.client.get(format!("{base}/{path}"));
    if !current().await {
        return None;
    }
    if let Site::DataCenter { jira_dc_site } = &scope.site {
        let info = jira::response(token, get("serverInfo"), StatusCode::OK).await?;
        if !correct_dc_server(&info, jira_dc_site) || !current().await {
            return None;
        }
    }
    let actor = jira::response(token, get("myself"), StatusCode::OK).await?;
    if !jira::account(&actor, &scope.site, &scope.author_id) || !current().await {
        return None;
    }
    let request = get("mypermissions").query(&[
        ("issueId", scope.issue_id.as_str()),
        ("permissions", "BROWSE_PROJECTS,ADD_COMMENTS"),
    ]);
    let allowed = jira::response(token, request, StatusCode::OK).await?;
    for key in ["BROWSE_PROJECTS", "ADD_COMMENTS"] {
        let row = &allowed["permissions"][key];
        if row["key"] != key || row["havePermission"] != true {
            return None;
        }
    }
    if !current().await {
        return None;
    }
    let read = get(&format!("issue/{}", scope.issue_id))
        .query(&[("fields", "project,assignee,status,resolution")]);
    let issue = jira::response(token, read, StatusCode::OK).await?;
    let fields = &issue["fields"];
    (same_issue(&issue, &scope, &effect.target.resource)
        && jira::account(&fields["assignee"], &scope.site, &scope.assignee_id)
        && fields.get("resolution")?.is_null()
        && Track::valid_identity(scope.site.provider(), fields["status"]["id"].as_str()?)
        && matches!(
            fields["status"]["statusCategory"]["key"].as_str(),
            Some("new" | "indeterminate")
        ))
    .then_some(())
}

pub(super) async fn check<F: Future<Output = bool> + Send>(
    access: &OperationAccess,
    effect: &Effect,
    key: Option<&Keyring>,
    current: impl Fn() -> F,
) -> bool {
    let Ok(Some(token)) = access.credential(key) else {
        return false;
    };
    let Ok(runtime) = Runtime::new(std::time::Duration::from_secs(15)) else {
        return false;
    };
    eligible(&runtime, access, effect, token.as_str(), current)
        .await
        .is_some()
}

fn property(effect: &Effect) -> Value {
    json!({"key":jira_comment::PROPERTY, "value":{"reference":effect.arguments["reference"]}})
}

fn marked(row: &Value, expected: &Value) -> Option<bool> {
    let mut found = None;
    for entry in row.get("properties")?.as_array()? {
        if entry["key"].as_str()? == jira_comment::PROPERTY && found.replace(entry).is_some() {
            return None;
        }
    }
    let Some(actual) = found else {
        return Some(false);
    };
    let reference = actual["value"]["reference"].as_str()?;
    if reference != expected["value"]["reference"] {
        return Some(false);
    }
    (actual == expected).then_some(true)
}

fn timestamp(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

impl Session<'_> {
    fn comment_identity<'a>(
        &self,
        row: &'a Value,
        scope: &Scope,
        require_marker: bool,
    ) -> Option<(&'a str, DateTime<Utc>)> {
        let id = row["id"].as_str()?;
        let created = timestamp(row["created"].as_str()?)?;
        let when = self.permit.recovery_started_at().unwrap_or_else(Utc::now);
        let effect = self.permit.effect();
        let exact = match &scope.site {
            Site::Cloud { .. } => {
                row["body"] == effect.arguments["document"]
                    && (!(require_marker || row.get("properties").is_some())
                        || marked(row, &property(effect))?)
            }
            Site::DataCenter { jira_dc_site } => {
                row["body"] == effect.arguments["body"]
                    && row["self"]
                        == format!(
                            "{jira_dc_site}/rest/api/2/issue/{}/comment/{id}",
                            scope.issue_id
                        )
            }
        };
        (exact
            && Track::valid_identity(scope.site.provider(), id)
            && jira::account(&row["author"], &scope.site, &scope.author_id)
            && jira::account(&row["updateAuthor"], &scope.site, &scope.author_id)
            && row["visibility"].is_null()
            && row.get("jsdPublic").is_none()
            && (when - Duration::minutes(5)..=when + Duration::minutes(5)).contains(&created)
            && timestamp(row["updated"].as_str()?)? == created)
            .then_some((id, created))
    }

    async fn verify_jira_comment(
        &self,
        scope: &Scope,
        row: &Value,
        recovery: bool,
    ) -> Option<Value> {
        let (id, created) = self.comment_identity(row, scope, recovery)?;
        let path = format!("issue/{}/comment/{id}", scope.issue_id);
        let params: &[(&str, &str)] = match scope.site {
            Site::Cloud { .. } => &[("expand", "properties")],
            Site::DataCenter { .. } => &[],
        };
        let direct = self.jira_get(&path, params).await?;
        if self.comment_identity(&direct, scope, true)? != (id, created) {
            return None;
        }
        let issue = self
            .jira_get(
                &format!("issue/{}", scope.issue_id),
                &[("fields", "project")],
            )
            .await?;
        if !same_issue(&issue, scope, &self.permit.effect().target.resource) {
            return None;
        }
        self.current().await?;
        self.permit.comment_receipt(id)
    }

    pub(super) async fn post_jira_comment(&self, lease: &Lease) -> ProviderResult {
        let effect = self.permit.effect();
        let Some(scope) = Scope::reviewed(effect) else {
            return ProviderResult::NotDispatched;
        };
        let payload = match scope.site {
            Site::Cloud { .. } => {
                json!({"body":effect.arguments["document"],"properties":[property(effect)]})
            }
            Site::DataCenter { .. } => json!({"body":effect.arguments["body"]}),
        };
        let request = self
            .runtime
            .client
            .post(self.jira_url(&format!("issue/{}/comment", scope.issue_id)))
            .json(&payload);
        if eligible(
            self.runtime,
            self.permit.connection(),
            effect,
            self.token,
            || async { self.current().await.is_some() },
        )
        .await
        .is_none()
            || self
                .store
                .recheck_write_dispatch(lease, self.permit)
                .await
                .is_err()
        {
            return ProviderResult::NotDispatched;
        }
        let Some(result) = jira::response(self.token, request, StatusCode::CREATED).await else {
            return ProviderResult::Uncertain;
        };
        self.verify_jira_comment(&scope, &result, false)
            .await
            .map_or(ProviderResult::Uncertain, |evidence| {
                ProviderResult::Verified { evidence }
            })
    }

    pub(super) async fn recover_jira_comment(&self) -> Option<Value> {
        self.permit.recovery_started_at()?;
        let effect = self.permit.effect();
        let scope = Scope::reviewed(effect)?;
        let mut params = vec![("startAt", "0"), ("maxResults", "100")];
        if let Site::DataCenter { jira_dc_site } = &scope.site {
            let info = self.jira_get("serverInfo", &[]).await?;
            if !correct_dc_server(&info, jira_dc_site) {
                return None;
            }
        } else {
            params.push(("expand", "properties"));
        }
        let actor = self.jira_get("myself", &[]).await?;
        if !jira::account(&actor, &scope.site, &scope.author_id) {
            return None;
        }
        let page = self
            .jira_get(&format!("issue/{}/comment", scope.issue_id), &params)
            .await?;
        let rows = page.get("comments")?.as_array()?;
        if rows.len() > 100
            || page["startAt"] != 0
            || page["total"] != rows.len()
            || page["maxResults"].as_u64()? < rows.len() as u64
            || page.get("isLast").is_some_and(|v| v != true)
            || !page["nextPage"].is_null()
            || !page["nextPageToken"].is_null()
        {
            return None;
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut candidate = None;
        let expected = property(effect);
        for row in rows {
            let id = row["id"].as_str()?;
            let has_reference = match scope.site {
                Site::Cloud { .. } => marked(row, &expected)?,
                Site::DataCenter { .. } => row["body"]
                    .as_str()?
                    .contains(effect.arguments["reference"].as_str()?),
            };
            if !Track::valid_identity(scope.site.provider(), id)
                || !ids.insert(id)
                || (has_reference && candidate.replace(row).is_some())
            {
                return None;
            }
        }
        self.verify_jira_comment(&scope, candidate?, true).await
    }
}
