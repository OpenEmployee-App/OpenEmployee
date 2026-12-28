use super::*;

fn version(mr: &Value, values: &[Value]) -> Option<DateTime<Utc>> {
    let mut ids = BTreeSet::new();
    let mut newest = None;
    for item in values {
        let number = id(&item["id"])?;
        if !ids.insert(number) || item["merge_request_id"] != mr["id"] {
            return None;
        }
        let stamp = time(&item["created_at"])?;
        if newest.is_none_or(|(seen, _, _)| stamp > seen) {
            newest = Some((stamp, number, item));
        }
    }
    let (stamp, number, item) = newest?;
    let refs = &mr["diff_refs"];
    if ids.last()? != &number
        || item["state"] != "collected"
        || oid(&item["patch_id_sha"]).is_none()
        || item["head_commit_sha"] != mr["sha"]
        || item["base_commit_sha"] != refs["base_sha"]
        || item["start_commit_sha"] != refs["start_sha"]
    {
        return None;
    }
    Some(stamp)
}

pub(super) struct Review {
    pub count: usize,
    pub approved: bool,
    pub required: u16,
    pub open: usize,
}

pub(super) fn verify(
    mr: &Value,
    versions: &[Value],
    approvals: &Value,
    detail: Option<&Value>,
    discussions: &[Value],
    policy: &DeliveryPolicy,
) -> Option<Review> {
    let scope = policy.gitlab.as_ref()?;
    let received = version(mr, versions)?;
    if ["id", "iid", "project_id", "state", "updated_at"]
        .iter()
        .any(|&k| approvals[k] != mr[k])
    {
        return None;
    }
    let mut approved = approvals["approved"].as_bool()?
        && approvals["approvals_left"].as_u64()? == 0
        && approvals["approval_rules_left"].as_array()?.is_empty()
        && approvals["invalid_approvers_rules"].as_array()?.is_empty();
    let required = u16::try_from(approvals["approvals_required"].as_u64()?).ok()?;
    let mut votes = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let author = id(&mr["author"]["id"])?;
    let merged = if mr["state"] == "merged" {
        Some(time(&mr["merged_at"])?)
    } else {
        None
    };
    for vote in approvals["approved_by"].as_array()? {
        let actor = &vote["user"];
        let who = id(&actor["id"])?;
        if !seen.insert(who) {
            return None;
        }
        let at = time(&vote["approved_at"])?;
        // A Git author can choose a commit timestamp. Compare the GitLab
        // approval with the server-created diff version instead.
        if actor["state"] == "active"
            && actor["locked"] == false
            && who != author
            && scope.reviewers.contains(&who)
            && at > received
            && merged.is_none_or(|m| at <= m)
        {
            votes.insert(who);
        }
    }
    if approvals["has_approval_rules"].as_bool()? || required > 0 {
        let rules = detail?;
        let applied = rules["rules"].as_array()?;
        if rules["approval_rules_overwritten"] != false || applied.is_empty() {
            return None;
        }
        let mut seen = BTreeSet::new();
        for rule in applied {
            if !seen.insert(id(&rule["id"])?)
                || rule["contains_hidden_groups"] != false
                || rule["overridden"] != false
            {
                return None;
            }
            let mut current = BTreeSet::new();
            for reviewer in rule["approved_by"].as_array()? {
                let who = id(&reviewer["id"])?;
                if votes.contains(&who) {
                    current.insert(who);
                }
            }
            approved &= rule["approved"].as_bool()?
                && current.len() as u64 >= rule["approvals_required"].as_u64()?;
        }
    }
    let mut threads = BTreeSet::new();
    let mut notes = BTreeSet::new();
    let mut open = 0;
    for discussion in discussions {
        let thread = discussion["id"].as_str()?;
        let entries = discussion["notes"].as_array()?;
        if thread.is_empty() || !threads.insert(thread) || entries.is_empty() {
            return None;
        }
        let mut unresolved = false;
        for note in entries {
            if !notes.insert(id(&note["id"])?)
                || note["noteable_id"] != mr["id"]
                || note["noteable_type"] != "MergeRequest"
            {
                return None;
            }
            if note["resolvable"].as_bool()? && !note["resolved"].as_bool()? {
                unresolved = true;
            }
        }
        open += usize::from(unresolved);
    }
    let clear = mr["blocking_discussions_resolved"].as_bool()?;
    if !clear && open == 0 {
        return None;
    }
    Some(Review {
        count: votes.len(),
        approved,
        required: required.max(policy.minimum_approvals),
        open,
    })
}
