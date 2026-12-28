//! Low-priority, seat-authenticated study. A successful call creates a
//! proposal, never a new duty, skill, external write or permission.
use crate::{
    Error, Human, KnowledgeQuery, ModelAccess, Store,
    handbook::{self, Entry},
    onboarding::StudySource,
    work::{Tx, log},
};
use chrono::{DateTime, NaiveDate, Utc};
use openemployee_domain::content::filter_sources;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Topic {
    pub collection_id: Uuid,
    pub query: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub enabled: bool,
    pub topics: Vec<Topic>,
    pub interval_minutes: i32,
    pub daily_searches: i32,
    pub daily_ceiling: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    pub expected_revision: i64,
    pub policy: Policy,
}

#[derive(FromRow)]
struct Settings {
    seat_id: Uuid,
    revision: i64,
    role_digest: String,
    policy: Json<Policy>,
    cycle: i64,
    team_id: Uuid,
    principal_id: Uuid,
    primary_model: Uuid,
    policy_revision: i64,
}

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    state: String,
    sources: Json<Vec<StudySource>>,
    proposal: Option<Json<Entry>>,
    started_at: DateTime<Utc>,
    handbook_revision: i64,
}

pub struct Study {
    pub id: Uuid,
    pub seat_id: Uuid,
    pub model: ModelAccess,
    pub material: Value,
}

async fn today(tx: &mut Tx<'_>) -> Result<NaiveDate, Error> {
    Ok(
        sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
            .fetch_one(&mut **tx)
            .await?,
    )
}

// The claim, last check before model dispatch and late-reply check must
// agree on which work can preempt study. $1 is the review queue exclusion
// list, or NULL when company rules disable reviews entirely.
macro_rules! idle {
    () => {
        " AND NOT EXISTS(SELECT 1 FROM leases l WHERE l.seat_id=s.id)
          AND NOT EXISTS(SELECT 1 FROM meeting_reservations m WHERE m.seat_id=s.id)
          AND NOT EXISTS(SELECT 1 FROM research_standbys b
              JOIN leases l ON l.seat_id=b.source_seat AND l.task_id=b.task_id
              JOIN tasks t ON t.id=b.task_id AND t.revision=b.revision AND t.state='running'
              JOIN seats a ON a.id=l.seat_id AND a.control_revision=b.source_control AND NOT a.paused
              WHERE b.destination=s.id AND b.destination_control=s.control_revision AND b.ended_at IS NULL
                AND b.expires_at>clock_timestamp() AND l.expires_at<=clock_timestamp())
          AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.seat_id=s.id AND (t.state IN ('queued','running','needs_reconciliation')
              OR (t.state='waiting' AND t.wake_on<=clock_timestamp())))
          AND NOT EXISTS(SELECT 1 FROM github_pull_watches watch
              JOIN github_pull_reviews j ON j.watch_id=watch.id
              JOIN github_pull_authority auth ON auth.id=watch.id
              WHERE watch.seat_id=s.id AND ((j.lease IS NOT NULL AND j.lease_until>clock_timestamp())
                  OR ($1::text[] IS NOT NULL AND auth.authorized AND NOT auth.paused AND j.next_check_at<=clock_timestamp()
                      AND NOT ('connection.'||replace(watch.connection_id::text,'-','')=ANY($1))))) "
    };
}

impl Store {
    pub async fn configure_study(
        &self,
        human: &Human,
        id: Uuid,
        update: Configure,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        let seat = handbook::owner(&mut tx, human, id).await?;
        let p = &update.policy;
        if !(5..=10_080).contains(&p.interval_minutes)
            || !(1..=96).contains(&p.daily_searches)
            || !(0..=1_000_000_000_000).contains(&p.daily_ceiling)
            || p.topics.len() > 16
            || p.enabled && p.topics.is_empty()
            || p.topics.iter().any(|t| {
                t.query.trim().is_empty()
                    || t.query.len() > 256
                    || t.query.chars().any(char::is_control)
                    || t.collection_id.is_nil()
            })
        {
            return Err(Error::Invalid("study policy"));
        }
        if p.enabled {
            let cap: i64 = sqlx::query_scalar(
                "SELECT daily_ceiling FROM seat_spend WHERE seat_id=$1 FOR SHARE",
            )
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("configure the worker budget before study"))?;
            if p.daily_ceiling > cap {
                return Err(Error::Conflict(
                    "study allowance exceeds the regular worker budget",
                ));
            }
            for topic in &p.topics {
                let n:i64=sqlx::query_scalar("SELECT count(*) FROM knowledge_members m JOIN knowledge_collections c ON c.id=m.collection_id
                    WHERE m.collection_id=$1 AND m.principal_id IN ($2,$3) AND NOT c.paused AND (expires_at IS NULL OR expires_at>clock_timestamp())")
                    .bind(topic.collection_id).bind(human.id()).bind(seat.principal_id).fetch_one(&mut *tx).await?;
                if n != 2 {
                    return Err(Error::Denied);
                }
            }
        }
        let current: Option<i64> = sqlx::query_scalar(
            "SELECT revision FROM seat_study_settings WHERE seat_id=$1 FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if current.unwrap_or(0) != update.expected_revision {
            return Err(Error::Conflict("study settings changed"));
        }
        // Every saved revision retires the previous study. Don't wait for
        // the model to reply or a disabled scanner to run again.
        interrupt(&mut tx, id).await?;
        let revision = update.expected_revision + 1;
        sqlx::query("INSERT INTO seat_study_settings(seat_id,role_digest,revision,enabled,policy,configured_by)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(seat_id) DO UPDATE SET role_digest=$2,revision=$3,enabled=$4,policy=$5,
            configured_by=$6,next_scan=clock_timestamp(),cycle=0")
            .bind(id).bind(seat.role_digest).bind(revision).bind(p.enabled).bind(Json(p)).bind(human.id())
            .execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id(),
            None,
            "study.configured",
            json!({"seat":id,"revision":revision,"enabled":p.enabled}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn study_status(&self, human: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let seat = handbook::owner(&mut tx, human, id).await?;
        let settings:Option<(i64,Json<Policy>,DateTime<Utc>,String)>=sqlx::query_as(
            "SELECT revision,policy,next_scan,role_digest FROM seat_study_settings WHERE seat_id=$1")
            .bind(id).fetch_optional(&mut *tx).await?;
        let day = today(&mut tx).await?;
        let (count,reserved):(i64,i64)=sqlx::query_as("SELECT count(*),COALESCE(sum(r.ceiling_micros),0)::bigint FROM seat_studies x
            LEFT JOIN processing_reservations r ON r.id=x.reservation_id WHERE x.seat_id=$1 AND x.day=$2")
            .bind(id).bind(day).fetch_one(&mut *tx).await?;
        let mut history = vec![];
        let rows: Vec<Candidate> = sqlx::query_as(
            "SELECT * FROM seat_studies WHERE seat_id=$1 ORDER BY started_at DESC,id LIMIT 24",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
        for row in rows {
            let mut item = json!({"id":row.id,"state":row.state,"started_at":row.started_at,"handbook_revision":row.handbook_revision});
            if row.state == "proposed" {
                match handbook::passages(&mut tx, human.id(), &row.sources, false).await {
                    Ok(hits) => {
                        item["proposal"] = json!(row.proposal);
                        item["references"]=json!(hits.iter().map(|h|json!({"title":h.title,"locator":h.locator,"revision":h.source_revision})).collect::<Vec<_>>());
                    }
                    Err(Error::Denied) => item["state"] = json!("restricted"),
                    Err(e) => return Err(e),
                }
            }
            history.push(item);
        }
        let mut value = json!({"revision":0,"today":day,"searches":count,"reserved":reserved,"history":history});
        if let Some((revision, settings, next_scan, role)) = settings {
            value["revision"] = json!(revision);
            value["policy"] = json!(settings);
            value["next_scan"] = json!(next_scan);
            value["matches_role"] = json!(seat.role_digest == role);
        }
        log(
            &mut tx,
            human.id(),
            None,
            "study.inspected",
            json!({"seat":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(value)
    }

    pub async fn dismiss_study(&self, human: &Human, seat: Uuid, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        handbook::owner(&mut tx, human, seat).await?;
        if sqlx::query("UPDATE seat_studies SET state='dismissed' WHERE id=$1 AND seat_id=$2 AND state='proposed'")
            .bind(id).bind(seat).execute(&mut *tx).await?.rows_affected()!=1{return Err(Error::NotFound)}
        log(
            &mut tx,
            human.id(),
            None,
            "study.dismissed",
            json!({"seat":seat,"study":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn claim_study(&self) -> Result<Option<Study>, Error> {
        let mut tx = self.begin_reservation().await?;
        let rules = crate::live::controls(&mut tx).await?;
        let row:Option<Settings>=sqlx::query_as(concat!("SELECT a.*,s.team_id,s.policy_revision,s.principal_id,s.primary_model
            FROM seat_study_settings a JOIN seats s ON s.id=a.seat_id JOIN principals w ON w.id=s.principal_id
            JOIN principals h ON h.id=a.configured_by
            WHERE a.enabled AND a.next_scan<=clock_timestamp() AND a.role_digest=s.role_digest AND NOT s.paused
                AND s.mode<>'replay' AND s.primary_model IS NOT NULL AND w.enabled AND h.enabled
                AND (h.kind='admin' OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=h.id AND m.role='owner'))",
                idle!(),
                "AND NOT EXISTS(SELECT 1 FROM seat_studies x WHERE x.seat_id=s.id AND x.state='reading' AND x.started_at>clock_timestamp()-interval '2 minutes')
            ORDER BY a.next_scan,a.seat_id FOR UPDATE OF s,a SKIP LOCKED LIMIT 1"))
            .bind(crate::pull_watch::queue_exclusions(&rules)).fetch_optional(&mut *tx).await?;
        let Some(row) = row else {
            tx.commit().await?;
            return Ok(None);
        };
        let day = today(&mut tx).await?;
        let policy = &row.policy;
        sqlx::query("UPDATE seat_studies SET state='interrupted' WHERE seat_id=$1 AND state='reading' AND started_at<=clock_timestamp()-interval '2 minutes'")
            .bind(row.seat_id).execute(&mut *tx).await?;
        sqlx::query("UPDATE seat_study_settings SET next_scan=clock_timestamp()+make_interval(mins=>$2),cycle=cycle+1 WHERE seat_id=$1")
            .bind(row.seat_id).bind(policy.interval_minutes).execute(&mut *tx).await?;
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM seat_studies WHERE seat_id=$1 AND day=$2")
                .bind(row.seat_id)
                .bind(day)
                .fetch_one(&mut *tx)
                .await?;
        if count >= i64::from(policy.daily_searches) || policy.topics.is_empty() {
            tx.commit().await?;
            return Ok(None);
        }
        let index = (row.cycle as usize) % policy.topics.len();
        let topic = &policy.topics[index];
        let id = Uuid::new_v4();
        let hits = crate::knowledge::search::search(
            &mut tx,
            row.principal_id,
            KnowledgeQuery {
                collection_id: Some(topic.collection_id),
                query: topic.query.clone(),
                limit: Some(4),
            },
        )
        .await?;
        let refs: Vec<_> = hits.iter().map(StudySource::from).collect();
        let mut material = json!({"query":topic.query,"passages":hits.iter().enumerate().map(|(i,h)|json!({
            "source":i,"title":h.title,"locator":h.locator,"authority":h.authority,"text":h.excerpt
        })).collect::<Vec<_>>()});
        let reserved = if !hits.is_empty() {
            reserve(&mut tx, &row, day, topic.collection_id, id, &mut material).await?
        } else {
            None
        };
        let state = if reserved.is_some() {
            "reading"
        } else if hits.is_empty() {
            "no_evidence"
        } else {
            "blocked"
        };
        sqlx::query("INSERT INTO seat_studies(id,seat_id,revision,policy_revision,role_digest,day,state,topic_index,reservation_id,sources,handbook_revision)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,COALESCE((SELECT max(revision) FROM seat_handbook_versions WHERE seat_id=$2),0))")
            .bind(id).bind(row.seat_id).bind(row.revision).bind(row.policy_revision).bind(row.role_digest)
            .bind(day).bind(state).bind(index as i32).bind(reserved.as_ref().map(|_|id)).bind(Json(refs))
            .execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(reserved.map(|model| Study {
            id,
            seat_id: row.seat_id,
            model,
            material,
        }))
    }

    pub async fn finish_study(&self, id: Uuid, proposal: Option<Entry>) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (state, proposal) = match dispatch(&mut tx, id).await {
            Ok(()) => match proposal {
                None => ("unavailable", None),
                Some(entry) => {
                    handbook::validate(std::slice::from_ref(&entry))?;
                    let success:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM model_calls c WHERE c.processing_id=$1 AND c.status='success')")
                        .bind(id).fetch_one(&mut *tx).await?;
                    if !success {
                        return Err(Error::Denied);
                    }
                    ("proposed", Some(Json(entry)))
                }
            },
            Err(Error::Denied | Error::Conflict(_) | Error::NotFound) => ("interrupted", None),
            Err(e) => return Err(e),
        };
        if sqlx::query(
            "UPDATE seat_studies SET state=$2,proposal=$3 WHERE id=$1
             AND (state='reading' OR (state='interrupted' AND $2='interrupted'))",
        )
        .bind(id)
        .bind(state)
        .bind(proposal)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            != 1
        {
            return Err(Error::Conflict("study has already finished"));
        }
        tx.commit().await?;
        Ok(())
    }
}

// Called with the seat locked. Keep the interruption even if a short task
// returns to waiting before the study model replies.
pub(crate) async fn interrupt(tx: &mut Tx<'_>, seat: Uuid) -> Result<(), Error> {
    sqlx::query("UPDATE seat_studies SET state='interrupted' WHERE seat_id=$1 AND state='reading'")
        .bind(seat)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn reserve(
    tx: &mut Tx<'_>,
    config: &Settings,
    day: NaiveDate,
    collection: Uuid,
    id: Uuid,
    material: &mut Value,
) -> Result<Option<ModelAccess>, Error> {
    let Some(model) = crate::live::profile(tx, config.primary_model).await? else {
        return Ok(None);
    };
    let Some(cost) = model.profile.max_call_micros else {
        return Ok(None);
    };
    let rules = crate::live::controls(tx).await?;
    let tags = vec![
        "learning.study".to_string(),
        "knowledge.search".into(),
        format!("knowledge.collection.{collection}"),
    ];
    if !model.profile.available_to(config.team_id, config.seat_id)
        || !rules.allows_effect("learning.study")
        || tags
            .iter()
            .any(|s| !rules.allows_source(s) || !model.profile.data.permits(s))
    {
        return Ok(None);
    }
    let filters = crate::content::current(tx, config.seat_id).await?;
    if !filter_sources(
        material,
        &tags.iter().map(String::as_str).collect::<Vec<_>>(),
        &filters.rules,
        &mut vec![],
    ) {
        return Ok(None);
    }
    if !within_budget(
        tx,
        config.seat_id,
        day,
        config.policy.daily_ceiling,
        Some(cost),
    )
    .await?
    {
        return Ok(None);
    }
    sqlx::query("INSERT INTO processing_reservations(id,profile_id,operator_id,team_id,seat_id,request_id,purpose,sources,day,ceiling_micros)
        VALUES($1,$2,$3,$4,$5,$1,'study',$6,$7,$8)")
        .bind(id).bind(model.id).bind(config.principal_id).bind(config.team_id).bind(config.seat_id)
        .bind(tags).bind(day).bind(cost).execute(&mut **tx).await?;
    Ok(Some(model))
}

// New charges serialize on the company ledger. An existing reservation is
// already in both totals; hold the limits stable without adding it again.
async fn within_budget(
    tx: &mut Tx<'_>,
    seat_id: Uuid,
    day: NaiveDate,
    allowance: i64,
    new_charge: Option<i64>,
) -> Result<bool, Error> {
    let lock = if new_charge.is_some() {
        "SELECT daily_ceiling FROM company_spend WHERE singleton FOR UPDATE"
    } else {
        "SELECT daily_ceiling FROM company_spend WHERE singleton FOR SHARE"
    };
    let Some(company) = sqlx::query_scalar::<_, i64>(lock)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(false);
    };
    let Some(seat) = sqlx::query_scalar::<_, i64>(
        "SELECT daily_ceiling FROM seat_spend WHERE seat_id=$1 FOR SHARE",
    )
    .bind(seat_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    let (used,studied):(i64,i64)=sqlx::query_as("SELECT
        (SELECT COALESCE(sum(ceiling_micros),0)::bigint FROM worker_model_reservations WHERE seat_id=$1 AND day=$2),
        (SELECT COALESCE(sum(ceiling_micros),0)::bigint FROM processing_reservations WHERE seat_id=$1 AND day=$2 AND purpose='study')")
        .bind(seat_id).bind(day).fetch_one(&mut **tx).await?;
    let cost = new_charge.unwrap_or(0);
    Ok(used.saturating_add(cost) <= seat
        && studied.saturating_add(cost) <= allowance
        && crate::spend::company_reserved(tx, day)
            .await?
            .saturating_add(cost)
            <= company)
}

#[derive(FromRow)]
struct LiveStudy {
    principal_id: Uuid,
    seat_id: Uuid,
    team_id: Uuid,
    sources: Json<Vec<StudySource>>,
    tags: Vec<String>,
    profile_id: Uuid,
}

pub(crate) async fn dispatch(tx: &mut Tx<'_>, id: Uuid) -> Result<(), Error> {
    // Use a fresh snapshot for the queue check after waiting for an assignment
    // or a claim. No lock is held across the model request.
    let (seat, day, allowance): (Uuid, NaiveDate, i64) = sqlx::query_as(
        "SELECT s.id,x.day,(a.policy->>'daily_ceiling')::bigint
         FROM seats s JOIN seat_studies x ON x.seat_id=s.id
         JOIN seat_study_settings a ON a.seat_id=s.id
                 WHERE x.id=$1 FOR UPDATE OF s",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    if !within_budget(tx, seat, day, allowance, None).await? {
        return Err(Error::Conflict(
            "study no longer fits the regular spending limits",
        ));
    }
    let rules = crate::live::controls(tx).await?;
    let current:LiveStudy=sqlx::query_as(concat!("SELECT s.principal_id,s.team_id,x.seat_id,x.sources,r.sources AS tags,r.profile_id
        FROM seat_studies x JOIN seats s ON s.id=x.seat_id AND s.policy_revision=x.policy_revision AND s.role_digest=x.role_digest
        JOIN principals w ON w.id=s.principal_id AND w.enabled
        JOIN seat_study_settings a ON a.seat_id=s.id AND a.role_digest=x.role_digest AND a.revision=x.revision AND a.enabled
        JOIN principals h ON h.id=a.configured_by AND h.enabled
        JOIN processing_reservations r ON r.id=x.reservation_id AND r.seat_id=s.id AND r.operator_id=w.id AND r.profile_id=s.primary_model
        WHERE x.id=$2 AND x.state='reading' AND x.started_at>clock_timestamp()-interval '2 minutes' AND NOT s.paused
        AND (h.kind='admin' OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=h.id AND m.role='owner'))",
        idle!(),
        "AND NOT EXISTS(SELECT 1 FROM tasks t WHERE t.seat_id=s.id AND t.created_at>x.started_at)
        FOR SHARE OF a,w,h"))
        .bind(crate::pull_watch::queue_exclusions(&rules)).bind(id)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Conflict("study interrupted by current work or configuration"))?;
    let model = crate::live::profile(tx, current.profile_id)
        .await?
        .ok_or(Error::Denied)?;
    if !model.profile.available_to(current.team_id, current.seat_id)
        || !rules.allows_effect("learning.study")
        || current
            .tags
            .iter()
            .any(|s| !model.profile.data.permits(s) || !rules.allows_source(s))
    {
        return Err(Error::Denied);
    }
    handbook::passages(tx, current.principal_id, &current.sources, true).await?;
    Ok(())
}

pub(crate) async fn accept(
    tx: &mut Tx<'_>,
    human: &Human,
    id: Uuid,
    seat: Uuid,
    agent: Uuid,
    revision: i64,
) -> Result<(Entry, Vec<StudySource>), Error> {
    let study:Candidate=sqlx::query_as("SELECT x.* FROM seat_studies x JOIN seat_study_settings a
          ON a.seat_id=x.seat_id AND a.revision=x.revision AND a.enabled
        JOIN seats s ON s.id=x.seat_id AND x.policy_revision=s.policy_revision AND x.role_digest=s.role_digest
        WHERE x.id=$1 AND x.seat_id=$2 AND x.handbook_revision=$3 AND x.state='proposed' FOR UPDATE OF x")
        .bind(id).bind(seat).bind(revision).fetch_optional(&mut **tx).await?.ok_or(Error::Conflict("study no longer matches the handbook"))?;
    handbook::passages(tx, human.id(), &study.sources, false).await?;
    handbook::passages(tx, agent, &study.sources, true).await?;
    sqlx::query("UPDATE seat_studies SET state='accepted' WHERE id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    log(
        tx,
        human.id(),
        None,
        "study.accepted",
        json!({"seat":seat,"study":id}),
    )
    .await?;
    Ok((study.proposal.ok_or(Error::Denied)?.0, study.sources.0))
}
