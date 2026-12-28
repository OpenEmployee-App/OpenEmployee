//! One expiring owner decision. No background job impersonates its author.
use super::{Error, Human, Json, Store, Tx, Uuid, lock_task, log};
use crate::{ResearchPolicy, peer_delegation, task_evidence};
use chrono::{DateTime, Utc};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Acquire, FromRow};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StandbyRequest {
    pub revision: i64,
    pub version: Option<Uuid>,
    pub destination: Uuid,
    pub duration_minutes: i32,
}

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    name: String,
    destination_control: i64,
    source_control: i64,
    worker: Uuid,
    replacement: Uuid,
    model: Uuid,
    policy: Json<ResearchPolicy>,
}

#[derive(FromRow, Serialize)]
struct Rule {
    id: Uuid,
    destination: Uuid,
    name: String,
    expires_at: DateTime<Utc>,
    #[serde(skip)]
    owner_id: Uuid,
    #[serde(skip)]
    source_seat: Uuid,
    #[serde(skip)]
    source_control: i64,
    #[serde(skip)]
    destination_control: i64,
    #[serde(skip)]
    access_digest: String,
    #[serde(skip)]
    active: bool,
}

pub(crate) async fn supported(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tasks t JOIN seats s ON s.id=t.seat_id
           JOIN seat_research r ON r.seat_id=s.id AND r.role_digest=s.role_digest
           WHERE t.id=$1 AND t.parent_id IS NULL AND t.state IN ('queued','running')
           AND t.input ? 'research_brief' AND t.input-'research_brief'='{}'
           AND s.mode IN ('supervised','autonomous') AND NOT s.paused AND NOT s.release_pending
           AND r.policy<>'null'::jsonb AND (t.pinned_model IS NULL OR t.pinned_model=s.primary_model)
           AND EXISTS(SELECT 1 FROM intake i WHERE i.task_id=t.id AND i.provider='direct'
                AND i.connection=t.requester_id)
           AND NOT EXISTS(SELECT 1 FROM proposals WHERE task_id=t.id)
           AND NOT EXISTS(SELECT 1 FROM tracker_links WHERE task_id=t.id)
           AND NOT EXISTS(SELECT 1 FROM tasks WHERE parent_id=t.id)
           AND NOT EXISTS(SELECT 1 FROM task_feedback WHERE task_id=t.id AND revoked_at IS NULL)
           AND NOT EXISTS(SELECT 1 FROM task_calculations WHERE task_id=t.id)
           AND NOT EXISTS(SELECT 1 FROM task_reply_routes WHERE task_id=t.id))",
    ).bind(id).fetch_one(&mut **tx).await?)
}

async fn authorized(tx: &mut Tx<'_>, actor: &Human, id: Uuid) -> Result<super::TaskLock, Error> {
    peer_delegation::authenticated(tx, actor).await?;
    let task = lock_task(tx, id).await?;
    if !peer_delegation::owner(tx, actor.id, task.team_id).await?
        || !task_evidence::readable(tx, id, actor.id).await?
        || !supported(tx, id).await?
    {
        return Err(Error::Denied);
    }
    Ok(task)
}

async fn latest(tx: &mut Tx<'_>, id: Uuid, revision: i64) -> Result<Option<Rule>, Error> {
    Ok(sqlx::query_as(
        "SELECT r.*,s.name,
        (r.ended_at IS NULL AND r.expires_at>clock_timestamp()) AS active
        FROM research_standbys r JOIN seats s ON s.id=r.destination
        WHERE r.task_id=$1 AND r.revision=$2 ORDER BY r.seq DESC LIMIT 1",
    )
    .bind(id)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?)
}

const LIST: &str = include_str!("standby_candidates.sql");

async fn candidate(
    tx: &mut Tx<'_>,
    task: &super::TaskLock,
    target: Uuid,
) -> Result<Candidate, Error> {
    // A busy or concurrently updated replacement is never a reason to block
    // another seat's lease recovery.
    sqlx::query("SELECT id FROM seats WHERE id=$1 AND team_id=$2 FOR UPDATE SKIP LOCKED")
        .bind(target)
        .bind(task.team_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    sqlx::query_as::<_, Candidate>(LIST)
        .bind(task.seat_id)
        .bind(task.requester_id)
        .bind(target)
        .bind("")
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)
}

// The destination can use only its own binding to the same published records.
// A revoke/regrant, updated control, or different model invalidates the choice.
async fn access(
    tx: &mut Tx<'_>,
    task: &super::TaskLock,
    owner: Uuid,
    choice: &Candidate,
) -> Result<(String, i64), Error> {
    if !peer_delegation::owner(tx, owner, task.team_id).await?
        || !task_evidence::readable(tx, task.id, owner).await?
        || !task_evidence::readable(tx, task.id, choice.replacement).await?
    {
        return Err(Error::Denied);
    }
    let rules = crate::live::controls(tx).await?;
    let model = crate::live::profile(tx, choice.model)
        .await?
        .ok_or(Error::Denied)?;
    let cost = model.profile.max_call_micros.ok_or(Error::Denied)?;
    if !model.profile.available_to(task.team_id, choice.id)
        || !model.profile.available_to(task.team_id, task.seat_id)
        || !model.profile.data.permits("human.request")
        || !rules.allows_source("human.request")
        || ["task.transfer", "task.receive", "knowledge.search"]
            .iter()
            .any(|op| !rules.allows_effect(op) || rules.require_review.contains(*op))
    {
        return Err(Error::Denied);
    }
    let ids = choice
        .policy
        .collections
        .iter()
        .copied()
        .collect::<Vec<_>>();
    if ids.is_empty()
        || ids.len() > 16
        || !model.profile.data.permits("knowledge.search")
        || !rules.allows_source("knowledge.search")
        || ids.iter().any(|id| {
            let tag = format!("knowledge.collection.{id}");
            !model.profile.data.permits(&tag) || !rules.allows_source(&tag)
        })
    {
        return Err(Error::Denied);
    }
    let bindings: Vec<(Uuid, i64, Uuid, Uuid, Uuid)> = sqlx::query_as(
        "SELECT c.id,c.generation,a.binding,b.binding,h.binding
         FROM knowledge_collections c
         JOIN knowledge_members a ON a.collection_id=c.id AND a.principal_id=$2
         JOIN knowledge_members b ON b.collection_id=c.id AND b.principal_id=$3
         JOIN knowledge_members h ON h.collection_id=c.id AND h.principal_id=$4
         WHERE c.id=ANY($1) AND c.origin='published' AND NOT c.paused AND NOT c.refresh_required
           AND (a.expires_at IS NULL OR a.expires_at>clock_timestamp())
           AND (b.expires_at IS NULL OR b.expires_at>clock_timestamp())
           AND (h.expires_at IS NULL OR h.expires_at>clock_timestamp())
         ORDER BY c.id FOR SHARE OF c,a,b,h SKIP LOCKED",
    )
    .bind(&ids)
    .bind(choice.worker)
    .bind(choice.replacement)
    .bind(owner)
    .fetch_all(&mut **tx)
    .await?;
    if bindings.len() != ids.len() {
        return Err(Error::Denied);
    }
    task_evidence::validate(tx, task.id).await?;
    Ok((
        sha256(&canonical_json(&json!([choice.model, bindings]))),
        cost,
    ))
}

impl Store {
    pub async fn standbys(&self, actor: &Human, id: Uuid, query: &str) -> Result<Value, Error> {
        if query.len() > 240 || query.chars().any(char::is_control) {
            return Err(Error::Invalid("standby name"));
        }
        let mut tx = self.pool.begin().await?;
        let task = authorized(&mut tx, actor, id).await?;
        let last = latest(&mut tx, id, task.revision).await?;
        let matches = sqlx::query_as::<_, Candidate>(LIST)
            .bind(task.seat_id)
            .bind(task.requester_id)
            .bind(None::<Uuid>)
            .bind(query.trim())
            .fetch_all(&mut *tx)
            .await?;
        let mut rows = Vec::new();
        let more = matches.len() > 25;
        for c in matches.into_iter().take(25) {
            match access(&mut tx, &task, actor.id, &c).await {
                Ok(_) => rows.push(json!({"id":c.id,"name":c.name})),
                Err(Error::Denied | Error::Conflict(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let item = json!({"revision":task.revision,"version":last.as_ref().map(|r|r.id),
            "rule":last.filter(|r|r.active),"candidates":rows,"more":more});
        tx.commit().await?;
        Ok(item)
    }

    pub async fn set_standby(
        &self,
        actor: &Human,
        id: Uuid,
        request: StandbyRequest,
    ) -> Result<Value, Error> {
        if !(5..=1440).contains(&request.duration_minutes) {
            return Err(Error::Invalid("standby duration must be 5 to 1440 minutes"));
        }
        let mut tx = self.pool.begin().await?;
        let task = authorized(&mut tx, actor, id).await?;
        let prior = latest(&mut tx, id, task.revision).await?;
        if task.revision != request.revision
            || prior.as_ref().map(|r| r.id) != request.version
            || prior.is_some_and(|r| r.active)
        {
            return Err(Error::Conflict("standby or task changed"));
        }
        crate::peer_delegation::require_unbound(&mut tx, id).await?;
        let c = candidate(&mut tx, &task, request.destination).await?;
        let (proof, _) = access(&mut tx, &task, actor.id, &c).await?;
        sqlx::query("UPDATE research_standbys SET ended_at=clock_timestamp(),result='elapsed'
            WHERE task_id=$1 AND revision=$2 AND ended_at IS NULL AND expires_at<=clock_timestamp()")
            .bind(id).bind(task.revision).execute(&mut *tx).await?;
        let rule_id = Uuid::new_v4();
        let until: DateTime<Utc> = sqlx::query_scalar(
            "INSERT INTO research_standbys(id,task_id,revision,owner_id,source_seat,destination,
             source_control,destination_control,access_digest,expires_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,transaction_timestamp()+make_interval(mins=>$10))
             RETURNING expires_at",
        )
        .bind(rule_id)
        .bind(id)
        .bind(task.revision)
        .bind(actor.id)
        .bind(task.seat_id)
        .bind(c.id)
        .bind(c.source_control)
        .bind(c.destination_control)
        .bind(proof)
        .bind(request.duration_minutes)
        .fetch_one(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor.id,
            Some(id),
            "standby.authorized",
            json!({
                "rule":rule_id,"revision":task.revision,"destination":c.id,"expires_at":until
            }),
        )
        .await?;
        tx.commit().await?;
        Ok(json!({"id":rule_id,"destination":c.id,"name":c.name,"expires_at":until}))
    }

    pub async fn withdraw_standby(&self, actor: &Human, id: Uuid, rule: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        peer_delegation::authenticated(&mut tx, actor).await?;
        let task = lock_task(&mut tx, id).await?;
        if !peer_delegation::owner(&mut tx, actor.id, task.team_id).await? {
            return Err(Error::Denied);
        }
        sqlx::query(
            "UPDATE research_standbys SET result='withdrawn',ended_at=clock_timestamp()
            WHERE id=$1 AND task_id=$2 AND ended_at IS NULL AND source_seat=$3 RETURNING id",
        )
        .bind(rule)
        .bind(id)
        .bind(task.seat_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("standby is no longer current"))?;
        log(
            &mut tx,
            actor.id,
            Some(id),
            "standby.withdrawn",
            json!({"rule":rule}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}

async fn move_work(tx: &mut Tx<'_>, task: &super::TaskLock, rule: &Rule) -> Result<(), Error> {
    if task.state != "queued"
        || task.seat_id != rule.source_seat
        || !rule.active
        || !supported(tx, task.id).await?
        || crate::collaboration::unresolved_family(tx, task.id).await?
    {
        return Err(Error::Denied);
    }
    peer_delegation::require_unbound(tx, task.id).await?;
    let choice = candidate(tx, task, rule.destination).await?;
    if choice.source_control != rule.source_control
        || choice.destination_control != rule.destination_control
    {
        return Err(Error::Denied);
    }
    let (proof, cost) = access(tx, task, rule.owner_id, &choice).await?;
    if proof != rule.access_digest {
        return Err(Error::Denied);
    }
    // A study can spend the last regular allowance after the standby is
    // chosen. Never move work to a seat that cannot fund the next call.
    // Planning makes the actual reservation and rechecks the same limits.
    let day = sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
        .fetch_one(&mut **tx)
        .await?;
    crate::spend::check_limits(tx, choice.id, task.id, day, Some(cost)).await?;
    super::fence(tx, task).await?;
    sqlx::query(
        "UPDATE tasks SET seat_id=$2,revision=revision+1,ready_at=clock_timestamp(),
          updated_at=clock_timestamp() WHERE id=$1 AND revision=$3 AND state='queued'
          AND EXISTS(SELECT 1 FROM research_standbys WHERE id=$4 AND ended_at IS NULL
            AND expires_at>clock_timestamp()) RETURNING id",
    )
    .bind(task.id)
    .bind(choice.id)
    .bind(task.revision)
    .bind(rule.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    task_evidence::rebind_owner(tx, task.id).await?;
    // The destination has accepted assigned work. Stop its study even if the
    // next executor has not claimed the recovered task yet.
    crate::study::interrupt(tx, choice.id).await?;
    // Carry the allowance across the transfer. Resolve all material again
    // under the replacement's own identity on the next planning step.
    sqlx::query(
        "INSERT INTO task_research(task_id,seat_id,task_revision,policy_revision,searches,opens)
        SELECT r.task_id,b.id,$2+1,b.policy_revision,r.searches,r.opens FROM task_research r
        JOIN seats a ON r.seat_id=a.id AND r.policy_revision=a.policy_revision
        JOIN seats b ON b.id=$3 WHERE task_id=$1 AND task_revision=$2 AND r.seat_id=$4",
    )
    .bind(task.id)
    .bind(task.revision)
    .bind(choice.id)
    .bind(task.seat_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Called only after the expired lease was fenced. A stale or unavailable
/// standby must not block other recoveries or partially rebind the task.
pub(crate) async fn recover(tx: &mut Tx<'_>, id: Uuid, actor: Uuid) -> Result<(), Error> {
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM research_standbys
         WHERE task_id=$1 AND ended_at IS NULL)",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?;
    if !live {
        return Ok(());
    }
    let task = lock_task(tx, id).await?;
    let Some(rule) = latest(tx, id, task.revision).await? else {
        return Ok(());
    };
    let mut step = tx.begin().await?;
    let status = match move_work(&mut step, &task, &rule).await {
        Ok(()) => {
            step.commit().await?;
            "transferred"
        }
        Err(Error::Denied | Error::NotFound | Error::Conflict(_)) => {
            step.rollback().await?;
            if rule.active { "skipped" } else { "elapsed" }
        }
        Err(err) => return Err(err),
    };
    let ended = sqlx::query(
        "UPDATE research_standbys SET ended_at=clock_timestamp(),result=$2
            WHERE id=$1 AND ended_at IS NULL",
    )
    .bind(rule.id)
    .bind(status)
    .execute(&mut **tx)
    .await?;
    if ended.rows_affected() == 1 {
        log(
            tx,
            actor,
            Some(id),
            "standby.checked",
            json!({
                "rule":rule.id,"from":rule.source_seat,"to":rule.destination,
                "authorized_by":rule.owner_id,"result":status
            }),
        )
        .await?;
    }
    Ok(())
}
