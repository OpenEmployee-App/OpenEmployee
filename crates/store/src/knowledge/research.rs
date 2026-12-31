use super::*;
use crate::{
    Lease, ModelAccess,
    releases::{at_checkpoint, invalidate_proposed, owns},
    work::{Context, context, release, set_state},
};
use openemployee_domain::{
    RolePack,
    content::{Detection, SourceRule, filter_sources},
};
use serde_json::Value;
use sqlx::types::Json;
use std::collections::BTreeSet;

mod initial;
pub(super) use initial::Initial;

pub(crate) struct Inputs<'a> {
    pub procedures: &'a [crate::handbook::Procedure],
    pub filtered: &'a Value,
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct ResearchPolicy {
    pub duty: String,
    pub collections: BTreeSet<Uuid>,
    #[serde(default)]
    pub deep: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub longer_brief_replies: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_reply_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub direct_brief_replies: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guided_brief_replies: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub review_packet_findings: bool,
}

impl ResearchPolicy {
    pub(super) fn search_limit(&self) -> i32 {
        if self.deep { 12 } else { 3 }
    }

    // Keep existing policies readable without granting a larger allowance.
    pub(super) fn reply_limit(&self) -> Result<Option<u32>, Error> {
        if self.review_packet_findings
            && !(self.guided_brief_replies
                && self.direct_brief_replies
                && self.brief_reply_tokens == Some(8192))
        {
            return Err(Error::Invalid(
                "case review requires extended guided direct replies",
            ));
        }
        match (self.longer_brief_replies, self.brief_reply_tokens) {
            (false, None | Some(1024)) => Ok(None),
            (true, None) => Ok(Some(4096)),
            (false, Some(tokens @ (4096 | 8192))) => Ok(Some(tokens)),
            _ => Err(Error::Invalid("research brief reply limit")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchSettings {
    pub revision: i64,
    pub role_digest: String,
    pub policy: Option<ResearchPolicy>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Investigation {
    ReviewSet,
    Search {
        query: String,
        collection: Option<Uuid>,
        // Only the brief decoder can translate its call-local labels to IDs.
        #[serde(skip)]
        keep: Vec<Uuid>,
    },
    Open {
        citation: Uuid,
    },
    Expand {
        citation: Uuid,
    },
    Compare {
        left: Uuid,
        right: Uuid,
    },
}

#[derive(FromRow)]
struct OwnerSeat {
    team_id: Uuid,
    principal_id: Uuid,
    role_digest: String,
    pack: Json<RolePack>,
}

async fn authorized(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<OwnerSeat, Error> {
    let kind = current_human(tx, human).await?;
    let row:OwnerSeat=sqlx::query_as("SELECT s.team_id,s.principal_id,s.role_digest,r.pack FROM seats s
        JOIN role_versions r ON s.role=r.role AND s.role_digest=r.digest WHERE s.id=$1 FOR UPDATE OF s")
        .bind(seat).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    owns(tx, human, &kind, row.team_id).await?;
    Ok(row)
}

async fn available(
    tx: &mut Tx<'_>,
    worker: Uuid,
    human: Uuid,
) -> Result<Vec<(Uuid, String)>, Error> {
    Ok(sqlx::query_as(
        "SELECT c.id,c.label FROM knowledge_collections c
        JOIN knowledge_members m ON c.id=m.collection_id AND m.principal_id=$1
        JOIN knowledge_members h ON c.id=h.collection_id AND h.principal_id=$2
        WHERE NOT c.paused AND (m.expires_at IS NULL OR m.expires_at>now())
        AND (h.expires_at IS NULL OR h.expires_at>now()) ORDER BY c.label,c.id",
    )
    .bind(worker)
    .bind(human)
    .fetch_all(&mut **tx)
    .await?)
}

impl Store {
    pub async fn research_settings(&self, human: &Human, seat: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let row = authorized(&mut tx, human, seat).await?;
        let (revision,mut policy):(i64,Value)=sqlx::query_as("SELECT revision,
            CASE WHEN role_digest=$2 THEN policy ELSE 'null'::jsonb END FROM seat_research WHERE seat_id=$1")
            .bind(seat).bind(&row.role_digest).fetch_optional(&mut *tx).await?.unwrap_or((0,Value::Null));
        let choices = available(&mut tx, row.principal_id, human.id).await?;
        if let Some(ids) = policy.get_mut("collections").and_then(Value::as_array_mut) {
            ids.retain(|value| choices.iter().any(|(id, _)| value == &json!(id)));
        }
        tx.commit().await?;
        Ok(
            json!({"role_digest":row.role_digest,"revision":revision,"principal_id":row.principal_id,
            "duties":row.pack.duties,"policy":policy,"collections":choices.into_iter().map(|(id,label)|json!({"id":id,"label":label})).collect::<Vec<_>>() }),
        )
    }

    pub async fn configure_research(
        &self,
        human: &Human,
        seat: Uuid,
        cfg: ResearchSettings,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let row = authorized(&mut tx, human, seat).await?;
        if cfg.role_digest != row.role_digest || !at_checkpoint(&mut tx, seat).await? {
            return Err(Error::Conflict(
                "research settings require the current role at a checkpoint",
            ));
        }
        if let Some(policy) = &cfg.policy {
            policy.reply_limit()?;
            let choices = available(&mut tx, row.principal_id, human.id).await?;
            if policy.collections.is_empty()
                || policy.collections.len() > 16
                || !row.pack.duties.iter().any(|d| d.id == policy.duty)
                || !policy
                    .collections
                    .iter()
                    .all(|id| choices.iter().any(|c| c.0 == *id))
            {
                return Err(Error::Denied);
            }
        }
        let current: Option<i64> =
            sqlx::query_scalar("SELECT revision FROM seat_research WHERE seat_id=$1")
                .bind(seat)
                .fetch_optional(&mut *tx)
                .await?;
        if current.unwrap_or_default() != cfg.revision {
            return Err(Error::Conflict("research policy changed"));
        }
        sqlx::query("INSERT INTO seat_research(seat_id,role_digest,revision,policy,owner_id) VALUES($1,$2,$3,$4,$5)
            ON CONFLICT(seat_id) DO UPDATE SET role_digest=$2,revision=$3,policy=$4,owner_id=$5")
            .bind(seat).bind(row.role_digest).bind(cfg.revision+1).bind(Json(cfg.policy)).bind(human.id)
            .execute(&mut *tx).await?;
        sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        invalidate_proposed(&mut tx, seat).await?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.research_changed",
            json!({"seat":seat,"revision":cfg.revision+1}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

#[derive(FromRow, Default)]
pub(super) struct Work {
    pub(super) chosen: Vec<Uuid>,
    pub(super) kept: Vec<Uuid>,
    pub(super) searches: i32,
    opens: i32,
    last_count: Option<i32>,
}

pub(super) async fn policy(tx: &mut Tx<'_>, seat: Uuid) -> Result<Option<ResearchPolicy>, Error> {
    let cfg:Option<Json<ResearchPolicy>>=sqlx::query_scalar("SELECT r.policy FROM seat_research r
        JOIN seats s ON s.id=r.seat_id AND r.role_digest=s.role_digest WHERE s.id=$1 AND r.policy<>'null'::jsonb")
        .bind(seat).fetch_optional(&mut **tx).await?;
    Ok(cfg.map(|v| v.0))
}

pub(super) async fn state(tx: &mut Tx<'_>, lease: &Lease, ctx: &Context) -> Result<Work, Error> {
    Ok(sqlx::query_as(
        "SELECT chosen,kept,searches,opens,last_count FROM task_research
        WHERE task_id=$1 AND seat_id=$2 AND task_revision=$3 AND policy_revision=$4",
    )
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(ctx.revision)
    .bind(ctx.policy_revision)
    .fetch_optional(&mut **tx)
    .await?
    .unwrap_or_default())
}

pub(super) async fn permitted(
    tx: &mut Tx<'_>,
    policy: &ResearchPolicy,
    agent: Uuid,
    model: &ModelAccess,
) -> Result<BTreeSet<Uuid>, Error> {
    let controls = crate::live::controls(tx).await?;
    if !controls.allows_source("knowledge.search")
        || !model.profile.data.permits("knowledge.search")
        || !controls.allows_effect("knowledge.search")
    {
        return Ok(BTreeSet::new());
    }
    let scopes=sqlx::query_as::<_,(Uuid,Option<Uuid>)>("SELECT m.collection_id,c.connection_id FROM knowledge_members m JOIN knowledge_collections c
        ON c.id=m.collection_id WHERE m.principal_id=$1 AND m.collection_id=ANY($2)
        AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp()) AND NOT c.paused AND NOT c.refresh_required
        AND (c.origin='published' OR (c.origin='synchronized' AND EXISTS(
            SELECT 1 FROM knowledge_sources k JOIN connections a ON a.id=k.connection_id AND a.enabled
            WHERE k.connection_id=c.connection_id AND (k.anonymous OR EXISTS(
                SELECT 1 FROM knowledge_identities i WHERE i.principal_id=$1 AND i.connection_id=k.connection_id
                AND i.revoked_at IS NULL AND i.expires_at>statement_timestamp()
            )))))")
        .bind(agent).bind(policy.collections.iter().copied().collect::<Vec<_>>()).fetch_all(&mut **tx).await?;
    Ok(scopes
        .into_iter()
        .filter(|(id, connection)| {
            let tag = format!("knowledge.collection.{id}");
            controls.allows_source(&tag)
                && model.profile.data.permits(&tag)
                && connection.is_none_or(|id| {
                    let name = format!("connection.{}", id.simple());
                    controls.allows_source(&name) && model.profile.data.permits(&name)
                })
        })
        .map(|(id, _)| id)
        .collect())
}

async fn candidates(
    tx: &mut Tx<'_>,
    agent: Uuid,
    scopes: &BTreeSet<Uuid>,
    query: &str,
) -> Result<Vec<KnowledgeHit>, Error> {
    if scopes.is_empty() {
        return Ok(vec![]);
    }
    search::scoped(
        tx,
        agent,
        KnowledgeQuery {
            query: query.to_string(),
            collection_id: None,
            limit: Some(8),
        },
        Some(scopes.iter().copied().collect()),
    )
    .await
}

// A private research brief may compare a small published packet even when
// its records share no keywords. Never enumerate a synchronized source or
// silently sample a larger collection and imply it is complete.
async fn review_set(
    tx: &mut Tx<'_>,
    agent: Uuid,
    scopes: &BTreeSet<Uuid>,
) -> Result<Option<Vec<Uuid>>, Error> {
    if scopes.len() != 1 {
        return Ok(None);
    }
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT citation_id FROM (
            SELECT citation_id, external_id, ordinal FROM readable_passages
            WHERE principal_id=$1 AND collection_id=$2 AND origin='published' LIMIT 9
         ) packet ORDER BY external_id, ordinal, citation_id",
    )
    .bind(agent)
    .bind(scopes.first())
    .fetch_all(&mut **tx)
    .await?;
    Ok((1..=8).contains(&ids.len()).then_some(ids))
}

pub(crate) async fn record_request(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
    input: &Value,
) -> Result<(), Error> {
    super::brief::validate(input)?;
    let ids: Vec<Uuid> = if input.get("reviewed_calculation").is_some() {
        calculation::handoff::attach(tx, human, task, input).await?
    } else if let Some(raw) = input.get("knowledge_citations") {
        serde_json::from_value(raw.clone()).map_err(|_| Error::Invalid("assigned citations"))?
    } else {
        return Ok(());
    };
    if ids.len() > 6 || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
        return Err(Error::Invalid("assigned citations"));
    }
    let saved = sqlx::query(
        "INSERT INTO task_requested_sources(task_id,citation_id,requester_id,binding,identity_id)
        SELECT $1,p.citation_id,p.principal_id,p.binding,g.identity_id
        FROM readable_passages p LEFT JOIN knowledge_object_rights g
          ON g.object_id=p.object_id AND g.principal_id=p.principal_id
        WHERE p.principal_id=$2 AND p.citation_id=ANY($3)",
    )
    .bind(task)
    .bind(human.id)
    .bind(&ids)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if saved != ids.len() as u64 {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(super) fn passage(hit: &KnowledgeHit) -> Value {
    json!({"citation":hit.citation_id,"title":hit.title,"text":hit.excerpt,
        "location":hit.locator,"authority":hit.authority,"version":hit.source_revision,
        "effective_from":hit.effective_from,"effective_until":hit.effective_until})
}

pub(crate) async fn for_plan(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    model: &ModelAccess,
    Inputs {
        procedures,
        filtered,
    }: Inputs<'_>,
    rules: &[SourceRule],
    detections: &mut Vec<Detection>,
) -> Result<Option<brief::Prepared>, Error> {
    let reviewed = calculation::handoff::for_lease(tx, lease).await?;
    let procedure = if lease.research_only() {
        crate::discovery::procedures::review(tx, lease.task_id).await?
    } else {
        None
    };
    let mut requested: Vec<Uuid> = match (&reviewed, lease.input.get("knowledge_citations")) {
        (Some(proof), _) => proof.citations.clone(),
        (_, Some(value)) => serde_json::from_value(value.clone())
            .map_err(|_| Error::Invalid("assigned citations"))?,
        _ => vec![],
    };
    if let Some((object, revision)) = procedure {
        // Hydrate the exact revision through the worker's current rights.
        // No title matches, handbook supplements or model-selected sources.
        requested = sqlx::query_scalar(
            "SELECT citation_id FROM readable_passages WHERE principal_id=$1 AND object_id=$2
             AND revision=$3 AND origin='published' AND authority='procedure' ORDER BY ordinal LIMIT 7",
        )
        .bind(ctx.agent)
        .bind(object)
        .bind(revision)
        .fetch_all(&mut **tx)
        .await?;
        if requested.is_empty() {
            return Err(Error::Denied);
        }
    }
    if requested.len() > 6 {
        return Err(Error::Invalid("assigned citations"));
    }
    let Some(policy) = policy(tx, lease.seat_id).await? else {
        return if requested.is_empty() {
            Ok(None)
        } else {
            Err(Error::Conflict("seat needs a research scope"))
        };
    };
    let scopes = permitted(tx, &policy, ctx.agent, model).await?;
    let mut current = state(tx, lease, ctx).await?;
    let (title, requester): (String, Uuid) =
        sqlx::query_as("SELECT title,requester_id FROM tasks WHERE id=$1")
            .bind(lease.task_id)
            .fetch_one(&mut **tx)
            .await?;
    for id in &requested {
        // The request names a record. The employee's credential never
        // becomes a worker credential, even on a retry or reassignment.
        let confirmed=sqlx::query("SELECT 1 FROM task_requested_sources q
            JOIN knowledge_passages p ON p.id=q.citation_id
            JOIN knowledge_objects o ON o.id=p.object_id AND o.revision=p.revision AND NOT o.removed
            JOIN knowledge_members m ON m.collection_id=o.collection_id
                AND m.principal_id=q.requester_id AND m.binding=q.binding
            JOIN principals a ON a.id=q.requester_id AND a.enabled
            WHERE q.task_id=$1 AND q.citation_id=$2 AND q.requester_id=$3
              AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
              AND (q.identity_id IS NULL OR EXISTS(SELECT 1 FROM knowledge_identities i
                  WHERE i.id=q.identity_id AND i.principal_id=q.requester_id AND i.revoked_at IS NULL
                  AND i.expires_at>statement_timestamp()))")
            .bind(lease.task_id).bind(id).bind(requester).fetch_optional(&mut **tx).await?;
        if confirmed.is_none() {
            if reviewed.is_some() {
                return Err(Error::Denied);
            }
            // Legacy and channel requests cannot establish personal proof.
            let prior = search::resolve(tx, requester, *id).await?;
            if prior.origin != "published" {
                return Err(Error::Denied);
            }
        }
    }
    for id in &current.kept {
        if !requested.contains(id) {
            requested.push(*id);
        }
    }
    if requested.len() > 8 {
        return Err(Error::Conflict(
            "selected passages exceed the evidence window",
        ));
    }
    let mut hits = Vec::new();
    let required = requested.len();
    requested.extend(current.chosen.iter().copied());
    let mut seen = BTreeSet::new();
    for id in requested {
        if !seen.insert(id) {
            continue;
        }
        let hit = search::resolve(tx, ctx.agent, id).await?;
        if !scopes.contains(&hit.collection_id) {
            return Err(Error::Denied);
        }
        hits.push(hit);
    }
    if procedure.is_none() && hits.len() < 8 {
        let initial = Initial::new(&title, lease, filtered);
        for hit in initial.visible(tx, ctx.agent, &scopes).await? {
            if seen.insert(hit.citation_id) {
                hits.push(hit)
            }
        }
    }
    let max = if procedure.is_some() {
        0
    } else {
        policy.search_limit()
    };
    let automatic = required == 0
        && reviewed.is_none()
        && lease.input["research_brief"]["review_packet"] == true;
    let can_review = current.searches < max && current.last_count.is_none();
    let packet = if lease.research_only()
        && policy.collections.len() == 1
        && max > 0
        && (can_review || (automatic && rules.is_empty()))
    {
        review_set(tx, ctx.agent, &scopes).await?
    } else {
        None
    };
    let mut additions = BTreeSet::new();
    if automatic
        && can_review
        && let Some(ids) = &packet
    {
        for &id in ids {
            if seen.insert(id) {
                let hit = search::resolve(tx, ctx.agent, id).await?;
                if !scopes.contains(&hit.collection_id) {
                    return Err(Error::Denied);
                }
                additions.insert(id);
                hits.push(hit);
            }
        }
    }
    // Explicitly assigned records keep priority over incidental matches. A
    // named alternative requires its governing source in the same context.
    let (mut hits, required) = if hits.iter().any(|h| h.precedence.is_some()) {
        if procedure.is_some() {
            return Err(Error::Conflict(
                "the procedure needs a separate precedence review",
            ));
        }
        let rest = hits.split_off(required);
        let mut ordered = precedence::order(tx, ctx.agent, hits, None, 16).await?;
        let required = ordered.len();
        if required > 8 {
            return Err(Error::Conflict(
                "the assigned source pairs exceed the evidence window",
            ));
        }
        let present = ordered
            .iter()
            .map(|h| h.citation_id)
            .collect::<BTreeSet<_>>();
        ordered.extend(
            precedence::order(tx, ctx.agent, rest, None, 16)
                .await?
                .into_iter()
                .filter(|h| !present.contains(&h.citation_id)),
        );
        (ordered, required)
    } else {
        (hits, required)
    };
    // Assigned and deliberately chosen evidence, initial matches and governing
    // pairs keep their places. Never crowd out a reviewed calculation.
    if procedure.is_none() && reviewed.is_none() && hits.len() < 8 {
        let remaining = (8 - hits.len()).min(2);
        hits.extend(
            procedures
                .iter()
                .map(|p| &p.source)
                .filter(|source| {
                    scopes.contains(&source.collection_id) && seen.insert(source.citation_id)
                })
                .take(remaining)
                .cloned(),
        );
    }
    let mut sources = Vec::new();
    let mut accepted = Vec::new();
    let mut remaining = 16_384usize;
    for (index, hit) in hits.into_iter().enumerate() {
        let mut evidence = passage(&hit);
        let mut tags = vec![
            "knowledge.search".to_owned(),
            format!("knowledge.collection.{}", hit.collection_id),
        ];
        if let Some(procedure) = procedures
            .iter()
            .find(|p| p.source.citation_id == hit.citation_id)
        {
            evidence["handbook_topics"] = json!(procedure.topics);
            tags.extend(connection_tags(tx, &tags).await?);
            tags.extend(["role.handbook".to_string(), "role.onboarding".to_string()]);
        }
        // A masked passage cannot stand in for the original procedure.
        let original = (procedure.is_some()
            || (reviewed.is_some() && index < required)
            || hit.precedence.is_some())
        .then(|| evidence.clone());
        let len = evidence.to_string().len();
        if len > remaining
            || !filter_sources(
                &mut evidence,
                &tags.iter().map(String::as_str).collect::<Vec<_>>(),
                rules,
                detections,
            )
            || original.is_some_and(|prior| prior != evidence)
        {
            if index < required || hit.precedence.is_some() {
                return Err(Error::Conflict(
                    "required knowledge is not available for this model",
                ));
            }
            continue;
        }
        accepted.push(hit);
        sources.push(evidence);
        remaining -= len;
        if sources.len() >= 8 {
            break;
        }
    }
    for (index, hit) in accepted.iter().enumerate() {
        if let Some(marker) = &hit.precedence {
            let peer = accepted
                .iter()
                .position(|h| h.citation_id == marker.peer)
                .ok_or(Error::Conflict("incomplete governing source pair"))?;
            let reference = if lease.research_only() {
                json!(format!("P{}", peer + 1))
            } else {
                json!(marker.peer)
            };
            sources[index]["owner_precedence"] =
                json!({"status":marker.status,"paired_citation":reference});
        }
    }
    crate::task_evidence::pin(tx, lease.task_id, ctx.agent, &accepted).await?;
    // Only count and retain the part of an automatic search the worker
    // actually receives. A filtered supplement cannot spend an allowance
    // or become a hidden dependency when the worker resumes.
    if let Some(ids) = &packet
        && accepted.iter().any(|h| additions.contains(&h.citation_id))
    {
        current.chosen = accepted
            .iter()
            .map(|h| h.citation_id)
            .filter(|id| ids.contains(id))
            .collect();
        current.searches += 1;
        current.last_count = Some(current.chosen.len() as i32);
        save_investigation(tx, lease, ctx, &current).await?;
    }
    // Recompute on every plan. Never infer the packet from cumulative reads
    // or disclose that a blocked passage would have changed its coverage.
    let packet_in_view = automatic
        && rules.is_empty()
        && packet.as_ref().is_some_and(|ids| {
            ids.len() == accepted.len() && accepted.iter().all(|hit| ids.contains(&hit.citation_id))
        });
    let review_available = !automatic
        && current.last_count.is_none()
        && packet.is_some_and(|ids| {
            ids.iter()
                .any(|id| !accepted.iter().any(|h| h.citation_id == *id))
        });
    let mut knowledge = json!({"duty":policy.duty,"passages":sources,"searches_remaining":max-current.searches,
        "opens_remaining":max*2-current.opens,"last_result_count":current.last_count,
        "review_set_available":review_available,
        "coverage":"Only selected, currently authorized collections. Missing results do not prove absence."});
    if lease.research_only() {
        if packet_in_view {
            knowledge["packet_in_view"] = json!(true);
        }
        // Never reuse a failed answer or a passage label from another call.
        let issue: Option<String> = sqlx::query_scalar(
            "SELECT detail->>'brief_issue' FROM history
               WHERE task_id=$1 AND event='task.retry_requested'
                 AND detail->'revision'=to_jsonb($2::bigint) AND detail ? 'brief_issue'
               ORDER BY seq DESC LIMIT 1",
        )
        .bind(lease.task_id)
        .bind(ctx.revision - 1)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(reason) = issue.as_deref().and_then(crate::FindingIssue::from_code) {
            knowledge["retry_issue"] = json!(reason);
        }
    }
    if !current.kept.is_empty() {
        knowledge["retained"] = json!(
            accepted
                .iter()
                .enumerate()
                .filter(|(_, h)| current.kept.contains(&h.citation_id))
                .map(|(i, _)| format!("P{}", i + 1))
                .collect::<Vec<_>>()
        );
    }
    if let Some(reviewed) = reviewed {
        let calculation = reviewed.projection(&accepted)?;
        let mut tags: Vec<String> = accepted
            .iter()
            .take(required)
            .map(|hit| format!("knowledge.collection.{}", hit.collection_id))
            .collect();
        tags.extend(connection_tags(tx, &tags).await?);
        tags.push("knowledge.search".into());
        let mut checked = json!({"calculation":calculation, "sources":&knowledge["passages"].as_array().ok_or(Error::Denied)?[..required]});
        let original = checked.clone();
        if !filter_sources(
            &mut checked,
            &tags.iter().map(String::as_str).collect::<Vec<_>>(),
            rules,
            detections,
        ) || checked != original
            || calculation.to_string().len() > remaining
        {
            return Err(Error::Conflict(
                "the reviewed calculation is unavailable for this model",
            ));
        }
        knowledge["reviewed_calculation"] = calculation;
    }
    brief::Prepared::new(
        lease,
        knowledge,
        &accepted,
        procedure.map(|_| ctx.policy_revision),
        &policy,
    )
    .map(Some)
}

pub(super) async fn check_selection(
    tx: &mut Tx<'_>,
    lease: &Lease,
    agent: Uuid,
    kept: &[Uuid],
) -> Result<(), Error> {
    if kept.is_empty() {
        return Ok(());
    }
    if !lease.research_only() || kept.len() > 3 {
        return Err(Error::Denied);
    }
    // context() already checked every pinned source. Reject duplicate IDs,
    // including any selection from another task or an earlier executor.
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_knowledge_dependencies
        WHERE task_id=$1 AND principal_id=$2 AND citation_id=ANY($3)",
    )
    .bind(lease.task_id)
    .bind(agent)
    .bind(kept)
    .fetch_one(&mut **tx)
    .await?;
    if count != kept.len() as i64 {
        return Err(Error::Denied);
    }
    Ok(())
}

// A failed refinement should not discard the records the worker was just
// comparing. Do not use the cumulative dependency list as a reading history:
// only the previous successful call under this lease proves what was shown.
pub(super) async fn search_selection(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    matches: &[Uuid],
    explicit: &[Uuid],
) -> Result<Vec<Uuid>, Error> {
    if !explicit.is_empty() {
        check_selection(tx, lease, ctx.agent, explicit).await?;
        return Ok(explicit.to_vec());
    }
    if !lease.research_only()
        || matches.len() >= 8
        || lease.input.get("knowledge_citations").is_some()
        || lease.input.get("reviewed_calculation").is_some()
    {
        return Ok(vec![]);
    }
    let shown: Option<Value> = sqlx::query_scalar(
        "SELECT e.passages FROM research_call_evidence e
         JOIN model_calls c ON c.reservation_id=e.reservation_id
         JOIN model_reservations r ON r.id=e.reservation_id AND r.profile_id=c.profile_id
         JOIN tasks t ON t.id=e.task_id AND t.pinned_model=c.profile_id
         WHERE e.task_id=$1 AND e.revision=$2 AND e.generation=$3 AND e.principal_id=$4
           AND r.seat_id=$5 AND r.task_id=t.id AND c.purpose='task' AND c.status='success'
         ORDER BY c.started_at DESC,c.id DESC LIMIT 1",
    )
    .bind(lease.task_id)
    .bind(ctx.revision)
    .bind(lease.generation)
    .bind(ctx.agent)
    .bind(lease.seat_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(Value::Array(passages)) = shown else {
        return Ok(vec![]);
    };
    let prior = passages
        .iter()
        .filter(|p| p["handbook"] == false)
        .map(|p| serde_json::from_value::<Uuid>(p["citation_id"].clone()))
        .collect::<Result<Vec<_>, _>>()?;
    if matches.iter().any(|id| !prior.contains(id)) {
        return Ok(vec![]);
    }
    let kept = prior
        .into_iter()
        .filter(|id| !matches.contains(id))
        .take(3)
        .collect::<Vec<_>>();
    check_selection(tx, lease, ctx.agent, &kept).await?;
    Ok(kept)
}

async fn save_investigation(
    tx: &mut Tx<'_>,
    lease: &Lease,
    ctx: &Context,
    current: &Work,
) -> Result<(), Error> {
    sqlx::query(
        "INSERT INTO task_research(task_id,seat_id,task_revision,policy_revision,searches,opens,chosen,last_count,kept)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(task_id,seat_id,task_revision,policy_revision)
         DO UPDATE SET searches=$5,opens=$6,chosen=$7,last_count=$8,kept=$9",
    )
    .bind(lease.task_id)
    .bind(lease.seat_id)
    .bind(ctx.revision)
    .bind(ctx.policy_revision)
    .bind(current.searches)
    .bind(current.opens)
    .bind(&current.chosen)
    .bind(current.last_count)
    .bind(&current.kept)
    .execute(&mut **tx)
    .await?;
    log(
        tx,
        ctx.agent,
        Some(lease.task_id),
        "knowledge.investigated",
        json!({"searches":current.searches, "opens":current.opens,"count":current.last_count}),
    )
    .await
}

impl Store {
    /// A research step consumes its own allowance and yields the lease. Only
    /// opaque references cross the checkpoint; the next plan reauthorizes them.
    pub async fn investigate(&self, lease: &Lease, request: Investigation) -> Result<(), Error> {
        if lease.private_review() {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let ctx = context(&mut tx, lease).await?;
        if ctx.mode == "replay" {
            return Err(Error::Denied);
        }
        if lease.research_only() {
            if crate::discovery::procedures::review(&mut tx, lease.task_id)
                .await?
                .is_some()
            {
                return Err(Error::Denied);
            }
            super::brief::followup_guidance(&mut tx, lease.task_id, lease.generation).await?;
        }
        let model = crate::live::pin_task_model(&mut tx, lease, ctx.agent).await?;
        let policy = policy(&mut tx, lease.seat_id).await?.ok_or(Error::Denied)?;
        let mut scopes = permitted(&mut tx, &policy, ctx.agent, &model).await?;
        if scopes.is_empty() {
            return Err(Error::Denied);
        }
        let mut current = state(&mut tx, lease, &ctx).await?;
        let limit = policy.search_limit();
        let mut kept = Vec::new();
        let chosen = match request {
            Investigation::ReviewSet => {
                if !lease.research_only()
                    || policy.collections.len() != 1
                    || current.last_count.is_some()
                    || current.searches >= limit
                {
                    return Err(Error::Denied);
                }
                current.searches += 1;
                review_set(&mut tx, ctx.agent, &scopes)
                    .await?
                    .ok_or(Error::Denied)?
            }
            Investigation::Search {
                query,
                collection,
                keep,
            } => {
                if current.searches >= limit {
                    return Err(Error::Conflict("research search allowance exhausted"));
                }
                if let Some(id) = collection {
                    if !scopes.contains(&id) {
                        return Err(Error::Denied);
                    }
                    scopes = BTreeSet::from([id]);
                }
                current.searches += 1;
                let ids = candidates(&mut tx, ctx.agent, &scopes, &query)
                    .await?
                    .into_iter()
                    .map(|h| h.citation_id)
                    .collect::<Vec<_>>();
                kept = search_selection(&mut tx, lease, &ctx, &ids, &keep).await?;
                ids
            }
            other => {
                let (ids, expand) = match other {
                    Investigation::Open { citation } => (vec![citation], false),
                    Investigation::Expand { citation } => (vec![citation], true),
                    Investigation::Compare { left, right } => (vec![left, right], false),
                    _ => unreachable!(),
                };
                let mut found = vec![];
                for id in ids {
                    let hit = search::resolve(&mut tx, ctx.agent, id).await?;
                    let supplied: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM task_knowledge_dependencies
                        WHERE task_id=$1 AND principal_id=$2 AND citation_id=$3)",
                    )
                    .bind(lease.task_id)
                    .bind(ctx.agent)
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
                    if !supplied || !scopes.contains(&hit.collection_id) {
                        return Err(Error::Denied);
                    }
                    if expand {
                        let group:Vec<Uuid>=sqlx::query_scalar("SELECT p.citation_id FROM readable_passages p
                            JOIN readable_passages x ON x.principal_id=p.principal_id AND x.object_id=p.object_id
                            AND x.revision=p.revision AND x.locator=p.locator
                            WHERE x.principal_id=$1 AND x.citation_id=$2 AND abs(p.ordinal-x.ordinal)<=1
                            ORDER BY p.ordinal")
                            .bind(ctx.agent).bind(id).fetch_all(&mut *tx).await?;
                        found.extend(group);
                    } else {
                        found.push(id)
                    }
                }
                current.opens += found.len() as i32;
                if current.opens > limit * 2 {
                    return Err(Error::Conflict("research open allowance exhausted"));
                }
                found
            }
        };
        current.last_count = Some(chosen.len() as i32);
        current.chosen = chosen;
        current.kept = kept;
        save_investigation(&mut tx, lease, &ctx, &current).await?;
        set_state(&mut tx, lease.task_id, "queued").await?;
        release(&mut tx, lease).await?;
        tx.commit().await?;
        Ok(())
    }
}
