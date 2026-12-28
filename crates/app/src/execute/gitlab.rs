//! GET-only GitLab delivery proof. The only network root is the project
//! registered by an administrator, including for self-managed installations.
use super::*;
use openemployee_domain::{guest::git_object, presets::gitlab_delivery::project};
use openemployee_store::{DeliveryBinding, DeliveryPolicy};
use std::collections::BTreeSet;

mod checks;
mod objects;
mod reviews;

fn oid(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| s.len() == 40 && git_object(s))
}
fn id(value: &Value) -> Option<u64> {
    value.as_u64().filter(|v| *v > 0)
}
fn time(value: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|t| t.to_utc())
}

struct Reader<'a> {
    client: &'a Client,
    store: &'a Store,
    lease: &'a Lease,
    permit: &'a LivePermit,
    token: &'a str,
    base: Url,
    binding: DeliveryBinding,
}

impl Reader<'_> {
    async fn current(&self) -> Option<()> {
        let check = self
            .store
            .native_delivery(self.lease, self.permit)
            .await
            .ok()?;
        (check.binding_id == self.binding.binding_id).then_some(())
    }

    async fn get(&self, parts: &[&str], query: &[(&str, &str)], list: bool) -> Option<Value> {
        let mut url = self.base.clone();
        if parts == ["graphql"] {
            url.set_path("/api/graphql");
        } else {
            url.path_segments_mut().ok()?.pop_if_empty().extend(parts);
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        if list {
            url.query_pairs_mut()
                .append_pair("page", "1")
                .append_pair("per_page", "100");
        }
        self.current().await?;
        let response = self
            .client
            .get(url)
            .bearer_auth(self.token)
            .header("accept", "application/json")
            .send()
            .await
            .ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        let headers = response.headers().clone();
        let body = bounded_json(response, 1_048_576, Some(self.token)).await?;
        if body.get("errors").is_some() && parts != ["ci", "lint"] {
            return None;
        }
        if list {
            let rows = body.as_array()?;
            let field = |name| {
                let mut values = headers.get_all(name).iter();
                let value = values.next()?.to_str().ok()?;
                values.next().is_none().then_some(value)
            };
            // Commit statuses omit totals on GitLab.com. Do not infer an
            // end from a short page or follow any provider-supplied URL.
            if rows.len() > 100
                || field("x-page")? != "1"
                || field("x-per-page")? != "100"
                || !field("x-next-page")?.is_empty()
                || headers.get_all("link").iter().any(|h| {
                    h.to_str()
                        .map_or(true, |s| s.to_ascii_lowercase().contains("next"))
                })
                || (headers.contains_key("x-total")
                    && field("x-total")?.parse::<usize>().ok()? != rows.len())
                || (headers.contains_key("x-total-pages")
                    && !matches!((field("x-total-pages")?, rows.len()), ("1", _) | ("0", 0)))
            {
                return None;
            }
        }
        Some(body)
    }

    async fn object(&self, path: &[&str]) -> Option<Value> {
        self.get(path, &[], false).await
    }

    async fn request(&self) -> Option<Value> {
        self.object(&["merge_requests", &self.binding.policy.change])
            .await
    }

    async fn branch(&self) -> Option<String> {
        let p = &self.binding.policy;
        let branch = self.object(&["repository", "branches", &p.target]).await?;
        if branch["name"] != p.target {
            return None;
        }
        Some(oid(&branch["commit"]["id"])?.to_owned())
    }
}

fn validate_mr(mr: &Value, p: &DeliveryPolicy) -> Option<()> {
    let policy = p.gitlab.as_ref()?;
    id(&mr["id"])?;
    time(&mr["updated_at"])?;
    let head = oid(&mr["sha"])?;
    let diff = &mr["diff_refs"];
    oid(&diff["start_sha"])?;
    oid(&diff["base_sha"])?;
    if head != diff["head_sha"]
        || id(&mr["iid"])?.to_string() != p.change
        || id(&mr["project_id"])?.to_string() != policy.project
        || mr["source_project_id"] != mr["project_id"]
        || mr["target_project_id"] != mr["project_id"]
        || mr["target_branch"] != p.target
        || mr["references"]["full"] != format!("{}!{}", p.repository, p.change)
        || !matches!(mr["state"].as_str()?, "opened" | "closed" | "merged")
        || mr["head_pipeline"]["sha"] != head
        || mr["head_pipeline"]["project_id"] != mr["project_id"]
    {
        return None;
    }
    Some(())
}

impl Reader<'_> {
    async fn merge(&self, mr: &Value, tip: &str) -> Option<Value> {
        if mr["state"] != "merged" {
            return (mr.get("merged_at")?.is_null() && mr.get("merge_commit_sha")?.is_null())
                .then_some(Value::Null);
        }
        // No squash/merge trains. A direct merge or fast-forward must
        // retain the reviewed head; a target containing a lookalike is not enough.
        let head = oid(&mr["sha"])?;
        let revision = oid(&mr["merge_commit_sha"])?;
        if !mr.get("squash_commit_sha")?.is_null() {
            return None;
        }
        if head != revision {
            let merge = self.object(&["repository", "commits", revision]).await?;
            let parents = merge["parent_ids"].as_array()?;
            if merge["id"] != revision || parents.len() != 2 || parents[1] != head {
                return None;
            }
        }
        let ancestor = self
            .get(
                &["repository", "merge_base"],
                &[("refs[]", revision), ("refs[]", tip)],
                false,
            )
            .await?;
        let contains = oid(&ancestor["id"])? == revision;
        Some(json!({"head":head,"revision":revision,"target_contains":contains}))
    }

    async fn observe(&self) -> Option<Value> {
        let p = &self.binding.policy;
        let scope = p.gitlab.as_ref()?;
        let mr = self.request().await?;
        validate_mr(&mr, p)?;
        let head = oid(&mr["sha"])?;
        let pipeline = id(&mr["head_pipeline"]["id"])?.to_string();
        let iid = id(&mr["head_pipeline"]["iid"])?.to_string();
        let source = self.object(&["repository", "commits", head]).await?;
        if source["id"] != head {
            return None;
        }
        let tip = self.branch().await?;
        let merged = self.merge(&mr, &tip).await?;
        let root = self
            .get(&["repository", "tree"], &[("ref", head)], true)
            .await?;
        let file = self
            .get(
                &["repository", "files", ".gitlab-ci.yml"],
                &[("ref", head)],
                false,
            )
            .await?;
        let (tree, digest) = objects::snapshot(head, root.as_array()?, &file)?;
        let params = json!({"path":p.repository,"iid":iid}).to_string();
        let graph = self
            .get(
                &["graphql"],
                &[("query", checks::QUERY), ("variables", &params)],
                false,
            )
            .await?;
        let pipe = self.object(&["pipelines", &pipeline]).await?;
        let jobs = self
            .get(
                &["pipelines", &pipeline, "jobs"],
                &[("include_retried", "false")],
                true,
            )
            .await?;
        let reference = format!("refs/merge-requests/{}/head", p.change);
        let statuses = self
            .get(
                &["repository", "commits", head, "statuses"],
                &[
                    ("pipeline_id", &pipeline),
                    ("ref", &reference),
                    ("all", "false"),
                ],
                true,
            )
            .await?;
        // GitLab resolves includes when linting. Only request lint of the
        // exact configuration the administrator has already reviewed.
        if digest != p.ci_config_sha256 {
            return None;
        }
        let lint = self
            .get(
                &["ci", "lint"],
                &[("content_ref", head), ("dry_run", "false")],
                false,
            )
            .await?;
        let ci = checks::verify(
            p,
            &mr,
            &pipe,
            &graph,
            jobs.as_array()?,
            statuses.as_array()?,
            &lint,
        )?;
        let versions = self
            .get(&["merge_requests", &p.change, "versions"], &[], true)
            .await?;
        let approval_path = ["merge_requests", &p.change, "approvals"];
        let rules_path = ["merge_requests", &p.change, "approval_state"];
        let discussions_path = ["merge_requests", &p.change, "discussions"];
        let approvals = self.object(&approval_path).await?;
        let rules = if approvals["has_approval_rules"].as_bool()?
            || approvals["approvals_required"].as_u64()? > 0
        {
            Some(self.object(&rules_path).await?)
        } else {
            None
        };
        let discussions = self.get(&discussions_path, &[], true).await?;
        let review = reviews::verify(
            &mr,
            versions.as_array()?,
            &approvals,
            rules.as_ref(),
            discussions.as_array()?,
            p,
        )?;
        // Mutable records bracket the evidence reads. No local permit
        // or earlier provider response can authorize a changed snapshot.
        if let Some(state) = rules
            && self.object(&rules_path).await? != state
        {
            return None;
        }
        if self.get(&discussions_path, &[], true).await? != discussions
            || self.object(&approval_path).await? != approvals
            || self.object(&["pipelines", &pipeline]).await? != pipe
            || self.branch().await? != tip
            || self.request().await? != mr
        {
            return None;
        }
        self.current().await?;
        Some(json!({
            "repository":p.repository,"change":p.change,"target":p.target,"head":head,"tree":tree,
            "ci":{"run":pipeline,"head":head,"tree":tree,"config_sha256":digest,"passed":ci.passed},
            "review":{"head":head,"approvals":review.count,"open_threads":review.open},
            "merged":merged,
            "gitlab":{"project":scope.project,"state":mr["state"],"target_tip":tip,
                "approved":review.approved,"required_approvals":review.required,
                "unbound_jobs":ci.unbound,"jobs":ci.results}
        }))
    }
}

pub(super) async fn read(
    runtime: &Runtime,
    store: &Store,
    lease: &Lease,
    permit: &LivePermit,
    token: Option<&str>,
) -> Option<Value> {
    let binding = store.native_delivery(lease, permit).await.ok()?;
    let base = checked_endpoint(&permit.connection().endpoint).ok()?;
    if project(base.path())? != binding.policy.gitlab.as_ref()?.project {
        return None;
    }
    Reader {
        client: &runtime.client,
        store,
        lease,
        permit,
        token: token?,
        base,
        binding,
    }
    .observe()
    .await
}
