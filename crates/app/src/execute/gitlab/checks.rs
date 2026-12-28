use super::*;

// GitLab REST does not expose how the pipeline configuration was sourced.
// Ask about the project and pipeline already resolved from the REST MR.
pub(super) const QUERY: &str = r#"query OpenEmployeePipeline($path: ID!, $iid: ID!) {
  project(fullPath: $path) {
    id fullPath ciConfigPathOrDefault
    pipeline(iid: $iid) {
      id iid sha ref source status configSource mergeRequestEventType
      mergeRequest { iid diffHeadSha }
      totalJobs complete child failedJobsCount hasManualActions hasScheduledActions
    }
  }
}"#;

pub(super) struct Ci {
    pub passed: bool,
    pub results: Vec<Value>,
    pub unbound: usize,
}

pub(super) fn verify(
    policy: &DeliveryPolicy,
    mr: &Value,
    pipe: &Value,
    graph: &Value,
    jobs: &[Value],
    statuses: &[Value],
    lint: &Value,
) -> Option<Ci> {
    let scope = policy.gitlab.as_ref()?;
    let project = &graph["data"]["project"];
    let metadata = &project["pipeline"];
    let expected = &mr["head_pipeline"];
    let pipeline_id = id(&pipe["id"])?;
    let pipeline_iid = id(&pipe["iid"])?.to_string();
    let reference = format!("refs/merge-requests/{}/head", policy.change);
    if graph.get("errors").is_some()
        || project["id"] != format!("gid://gitlab/Project/{}", scope.project)
        || project["fullPath"] != policy.repository
        || project["ciConfigPathOrDefault"] != ".gitlab-ci.yml"
        || metadata["id"] != format!("gid://gitlab/Ci::Pipeline/{pipeline_id}")
        || metadata["iid"].as_str()? != pipeline_iid
        || metadata["mergeRequest"]["iid"] != policy.change
        || metadata["mergeRequest"]["diffHeadSha"] != mr["sha"]
        || metadata["mergeRequestEventType"] != "DETACHED"
        || metadata["child"] != false
        || metadata["configSource"] != "REPOSITORY_SOURCE"
        || metadata["ref"] != reference
        || metadata["sha"] != mr["sha"]
        || metadata["source"] != "merge_request_event"
        || metadata["status"].as_str()? != pipe["status"].as_str()?.to_ascii_uppercase()
        || pipe["project_id"] != mr["project_id"]
        || pipe["ref"] != reference
        || pipe["source"] != "merge_request_event"
        || pipe["tag"] != false
        || pipe["sha"] != mr["sha"]
        || !pipe.get("yaml_errors")?.is_null()
        || [
            "id",
            "iid",
            "project_id",
            "sha",
            "ref",
            "source",
            "status",
            "updated_at",
        ]
        .iter()
        .any(|&k| pipe[k] != expected[k])
        || lint["valid"] != true
        || !lint["includes"].as_array()?.is_empty()
        || !lint["errors"].as_array()?.is_empty()
    {
        return None;
    }
    time(&pipe["updated_at"])?;
    let mut passed = pipe["status"] == "success"
        && time(&pipe["finished_at"]).is_some()
        && metadata["complete"] == true
        && metadata["failedJobsCount"] == 0
        && metadata["hasManualActions"] == false
        && metadata["hasScheduledActions"] == false
        && metadata["totalJobs"] == jobs.len();
    let mut by_id = BTreeMap::new();
    for status in statuses {
        let key = id(&status["id"])?;
        if status["sha"] != mr["sha"]
            || status["ref"] != reference
            || by_id.insert(key, status).is_some()
        {
            return None;
        }
    }
    let mut by_name = BTreeMap::new();
    let mut job_ids = BTreeSet::new();
    for job in jobs {
        let name = job["name"].as_str()?;
        let key = id(&job["id"])?;
        if job["commit"]["id"] != mr["sha"]
            || ["id", "project_id", "sha", "ref", "status"]
                .iter()
                .any(|&k| job["pipeline"][k] != pipe[k])
            || !job_ids.insert(key)
            || by_name.insert(name, (job, by_id.remove(&key))).is_some()
        {
            return None;
        }
    }
    let mut results = Vec::new();
    for expected in &scope.jobs {
        let Some((job, status)) = by_name.remove(expected.name.as_str()) else {
            results.push(json!({"name":expected.name,"state":"missing","id":null}));
            passed = false;
            continue;
        };
        let state = match status {
            None => "missing",
            Some(s)
                if s["name"] != job["name"]
                    || s["status"] != job["status"]
                    || s["allow_failure"] != false
                    || job["allow_failure"] != false =>
            {
                "untrusted"
            }
            Some(_)
                if matches!(
                    job["status"].as_str()?,
                    "pending" | "created" | "running" | "preparing"
                ) =>
            {
                "pending"
            }
            Some(_) if job["status"] != "success" => "failed",
            Some(s)
                if job["runner"]["id"] != expected.runner_id
                    || time(&job["finished_at"]).is_none()
                    || time(&s["finished_at"]).is_none()
                    || !job.get("erased_at")?.is_null() =>
            {
                "untrusted"
            }
            Some(_) => "passed",
        };
        passed &= state == "passed";
        results.push(json!({"name":expected.name,"state":state,"id":job["id"]}));
    }
    // External statuses are not native jobs. A same-name status or a job
    // outside the administrator's allowlist cannot prove pipeline success.
    let unbound = by_name.len() + by_id.len();
    Some(Ci {
        passed: passed && unbound == 0,
        results,
        unbound,
    })
}
