use crate::{Error, Human, Store, work::log};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRates {
    pub input_nanos: i64,
    pub cached_input_nanos: i64,
    pub output_nanos: i64,
}

#[derive(Serialize, FromRow)]
pub struct RateVersion {
    pub id: i64,
    pub rates: Option<Json<ModelRates>>,
}

#[derive(Clone, Copy)]
pub enum CallOrigin {
    Task(Uuid),
    Document(Uuid),
    Vision(Uuid),
    Probe(Uuid, i16),
    Processing(Uuid),
    Gateway(Uuid),
    Replay,
}

#[derive(Clone, Copy)]
pub enum CallStatus {
    Success,
    Invalid,
    Unavailable,
    Rejected,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TokenUsage {
    pub input: i64,
    pub output: i64,
    pub cached: Option<i64>,
    pub reasoning: Option<i64>,
}

pub struct ModelMeter {
    id: Uuid,
    free: bool,
    rates: Option<ModelRates>,
    started: std::time::Instant,
}

#[derive(FromRow)]
struct WorkerCall {
    seat: Uuid,
    team: Uuid,
    task: Uuid,
    day: chrono::NaiveDate,
    pinned: Uuid,
    processor: bool,
    chat_request: bool,
    report_receipt: Option<Uuid>,
    private_review: Option<serde_json::Value>,
}

// A prepared request is single-use authority for the lease that saw its
// inputs. Lock the seat before the task, as restart and handoff do.
async fn current_worker(
    tx: &mut crate::work::Tx<'_>,
    profile: Uuid,
    origin: CallOrigin,
) -> Result<(), Error> {
    let reservation = match origin {
        CallOrigin::Task(id) | CallOrigin::Document(id) | CallOrigin::Vision(id) => id,
        _ => return Ok(()),
    };
    let WorkerCall {
        seat,
        team,
        task,
        day,
        pinned,
        processor,
        chat_request,
        report_receipt,
        private_review,
    } = sqlx::query_as(
        "WITH worker AS MATERIALIZED (
            SELECT s.id,s.team_id,s.principal_id,s.generation,r.task_id,r.task_revision,r.day
            FROM model_reservations r JOIN seats s ON s.id=r.seat_id
            WHERE r.id=$1 AND r.profile_id=$2 AND s.generation=r.lease_generation
                AND s.policy_revision=r.policy_revision AND NOT s.paused AND s.mode<>'replay'
            FOR SHARE OF s
         )
         SELECT w.id AS seat,w.team_id AS team,t.id AS task,w.day,t.pinned_model AS pinned,l.report_receipt,
            CASE WHEN t.input ? 'personal_research' THEN t.input END AS private_review,
            (EXISTS(SELECT FROM task_reply_routes r WHERE r.task_id=t.id
                     AND r.provider IN ('slack','teams'))
             OR EXISTS(SELECT FROM intake i WHERE i.task_id=t.id
                     AND i.provider IN ('slack','teams'))) AS chat_request,
            EXISTS(SELECT 1 FROM knowledge_worker_processors WHERE reservation_id=$1) AS processor
         FROM worker w JOIN tasks t ON t.id=w.task_id AND t.seat_id=w.id
         JOIN leases l ON l.seat_id=w.id AND l.task_id=t.id AND l.generation=w.generation
         JOIN principals a ON a.id=w.principal_id JOIN model_profiles m ON m.id=$2
         WHERE t.state='running' AND t.revision=w.task_revision AND t.pinned_model IS NOT NULL
            AND a.enabled AND m.enabled AND l.expires_at>clock_timestamp()
            AND (m.unavailable_until IS NULL OR m.unavailable_until<=clock_timestamp())
         FOR SHARE OF t,l,a,m",
    )
    .bind(reservation)
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    crate::swarm::model(tx, task, profile, None).await?;
    if let Some(receipt) = report_receipt {
        if !matches!(origin, CallOrigin::Task(_)) || processor || profile != pinned {
            return Err(Error::Denied);
        }
        crate::live::report_retry::recheck(tx, task, receipt, reservation).await?;
    }
    // A route can be withdrawn after the input was selected for this call.
    if chat_request {
        Store::request_connection_in(tx, task, seat)
            .await?
            .ok_or(Error::Denied)?;
    }
    if let Some(input) = private_review {
        if !matches!(origin, CallOrigin::Document(_)) || processor || profile != pinned {
            return Err(Error::Denied);
        }
        return crate::knowledge::delegation::dispatch(tx, task, &input, profile, team, seat).await;
    }
    match origin {
        // Processor dispatch verifies its own exact profile and search scope.
        CallOrigin::Task(_) if processor => Ok(()),
        CallOrigin::Vision(_) if !processor && profile != pinned => {
            crate::spend::check_limits(tx, seat, task, day, None).await?;
            crate::vision::check_dispatch(tx, task, seat, profile).await
        }
        CallOrigin::Task(_) | CallOrigin::Document(_) if !processor && profile == pinned => Ok(()),
        _ => Err(Error::Denied),
    }
}

impl TokenUsage {
    pub fn valid(self) -> bool {
        (0..=100_000_000).contains(&self.input)
            && (0..=100_000_000).contains(&self.output)
            && self.cached.is_none_or(|n| (0..=self.input).contains(&n))
            && self
                .reasoning
                .is_none_or(|n| (0..=self.output).contains(&n))
    }

    fn estimate(self, rates: ModelRates) -> i64 {
        // Cached and reasoning counts are subsets, not additional usage.
        let cached = self.cached.unwrap_or(0);
        (self.input - cached) * rates.input_nanos
            + cached * rates.cached_input_nanos
            + self.output * rates.output_nanos
    }
}

impl Store {
    pub async fn model_rates(
        &self,
        human: &Human,
        profile: Uuid,
        update: Option<(i64, Option<ModelRates>)>,
    ) -> Result<RateVersion, Error> {
        let mut tx = self.pool.begin().await?;
        crate::local_access::require(&mut tx, human, crate::local_access::Permission::ManageRates)
            .await?;
        let enabled: bool =
            sqlx::query_scalar("SELECT enabled FROM model_profiles WHERE id=$1 FOR UPDATE")
                .bind(profile)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        let mut version = sqlx::query_as::<_, RateVersion>(
            "SELECT id,rates FROM model_rate_versions WHERE profile_id=$1 ORDER BY id DESC LIMIT 1",
        )
        .bind(profile)
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(RateVersion { id: 0, rates: None });
        if let Some((expected, rates)) = update {
            if !enabled || version.id != expected {
                return Err(Error::Conflict(
                    "Model or rates changed. Refresh before saving.",
                ));
            }
            if rates.is_some_and(|r| {
                [r.input_nanos, r.cached_input_nanos, r.output_nanos]
                    .iter()
                    .any(|n| !(0..=10_000_000).contains(n))
            }) {
                return Err(Error::Invalid("model rates"));
            }
            version = sqlx::query_as(
                "INSERT INTO model_rate_versions(profile_id,rates,author)
                VALUES($1,$2,$3) RETURNING id,rates",
            )
            .bind(profile)
            .bind(rates.map(Json))
            .bind(human.id())
            .fetch_one(&mut *tx)
            .await?;
            log(
                &mut tx,
                human.id(),
                None,
                "model.rates_changed",
                json!({"profile":profile,"version":version.id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(version)
    }

    /// Journal before sending. A worker that exits before closing its meter
    /// leaves a visible pending call and cannot reuse the same reservation.
    pub async fn start_model_call(
        &self,
        profile: Uuid,
        origin: CallOrigin,
    ) -> Result<ModelMeter, Error> {
        self.start_bounded_model_call(profile, origin, None).await
    }

    pub async fn start_bounded_model_call(
        &self,
        profile: Uuid,
        origin: CallOrigin,
        token_ceiling: Option<u64>,
    ) -> Result<ModelMeter, Error> {
        let _stage = crate::search_timing::Stage::Dispatch.enter();
        let mut tx = crate::search_timing::begin(&self.pool, None).await?;
        current_worker(&mut tx, profile, origin).await?;
        let processing;
        let (purpose, reservation, probe, slot) = match origin {
            CallOrigin::Processing(id) => {
                processing = match crate::processing::dispatch(&mut tx, id, profile).await {
                    Ok(purpose) => purpose,
                    Err(error) => {
                        // An interrupted study holds the seat row. A queued
                        // rollback would let SKIP LOCKED miss the urgent work.
                        tx.rollback().await?;
                        return Err(error);
                    }
                };
                (processing.as_str(), None, None, None)
            }
            CallOrigin::Gateway(id) => {
                crate::gateway::dispatch(&mut tx, id, profile).await?;
                ("gateway", None, None, None)
            }
            CallOrigin::Task(id) => {
                let purpose = crate::hybrid::worker_dispatch(&mut tx, id, profile).await?;
                crate::discovery::dispatch(&mut tx, id).await?;
                (purpose, Some(id), None, None)
            }
            CallOrigin::Document(id) => ("document", Some(id), None, None),
            CallOrigin::Vision(id) => ("vision", Some(id), None, None),
            CallOrigin::Probe(id, slot) => ("probe", None, Some(id), Some(slot)),
            CallOrigin::Replay => ("replay", None, None, None),
        };
        let id = Uuid::new_v4();
        // The reservation and dispatch can straddle midnight. Use the journal
        // statement's UTC day for both the final admission check and the call.
        let (free,rates):(bool,Option<Json<ModelRates>>)=sqlx::query_as(
            "WITH profile AS (
                SELECT m.id, (m.profile->>'max_call_micros')::bigint=0 AS free,
                    v.id AS rate_id,v.rates,(statement_timestamp() AT TIME ZONE 'UTC')::date AS day
                FROM model_profiles m LEFT JOIN LATERAL (
                    SELECT id,rates FROM model_rate_versions WHERE profile_id=m.id ORDER BY id DESC LIMIT 1
                ) v ON true WHERE m.id=$2 AND m.enabled
             ), created AS (
                INSERT INTO model_calls(id,profile_id,rate_id,purpose,reservation_id,probe_id,probe_slot,processing_id,day,started_at,swarm_token_ceiling)
                SELECT $1,p.id,p.rate_id,$3,$4,$5,$6,$7,p.day,statement_timestamp(),
                    CASE WHEN EXISTS(SELECT FROM swarm_children WHERE task_id=r.task_id) THEN $8::bigint END
                FROM profile p LEFT JOIN model_reservations r ON r.id=$4 AND r.profile_id=p.id
                  AND EXISTS(SELECT 1 FROM leases l WHERE l.seat_id=r.seat_id
                    AND l.task_id=r.task_id AND l.generation=r.lease_generation
                    AND l.expires_at>clock_timestamp())
                  LEFT JOIN model_probes q ON q.id=$5 AND q.profile_id=p.id AND q.completed_at IS NULL
                    AND $6>=0 AND $6<q.call_count
                  LEFT JOIN processing_reservations x ON x.id=$7 AND x.profile_id=p.id AND x.purpose=$3
                WHERE COALESCE(r.day,q.day,x.day)=p.day OR ($3='replay' AND p.free)
                ON CONFLICT DO NOTHING RETURNING id
             ) SELECT free,rates FROM profile,created")
            .bind(id).bind(profile).bind(purpose).bind(reservation).bind(probe).bind(slot)
            .bind(match origin {CallOrigin::Processing(id) | CallOrigin::Gateway(id)=>Some(id), _=>None})
            .bind(token_ceiling.and_then(|t|i64::try_from(t).ok()))
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("request is not available for dispatch"))?;
        tx.commit().await?;
        crate::search_timing::dispatched();
        Ok(ModelMeter {
            id,
            free,
            rates: rates.map(|r| r.0),
            started: std::time::Instant::now(),
        })
    }

    pub async fn finish_model_call(
        &self,
        meter: ModelMeter,
        status: CallStatus,
        usage: Option<TokenUsage>,
        reported_nanos: Option<i64>,
    ) -> Result<(), Error> {
        let _stage = crate::search_timing::Stage::Usage.enter();
        let ms = meter.started.elapsed().as_millis().min(i64::MAX as u128) as i64;
        let usage = usage.filter(|v| v.valid());
        let (cost, source) =
            if let Some(n) = reported_nanos.filter(|v| (0..=10_000_000_000_000).contains(v)) {
                (Some(n), Some("reported"))
            } else if meter.free {
                (Some(0), Some("free"))
            } else if let Some((tokens, rates)) = usage.zip(meter.rates) {
                (Some(tokens.estimate(rates)), Some("estimate"))
            } else {
                (None, None)
            };
        let outcome = match status {
            CallStatus::Success => "success",
            CallStatus::Invalid => "invalid",
            CallStatus::Unavailable => "unavailable",
            CallStatus::Rejected => "rejected",
        };
        let mut connection = crate::search_timing::checkout(&self.pool).await?;
        let result = sqlx::query(
            "UPDATE model_calls SET status=$2,finished_at=clock_timestamp(),latency_ms=$3,
               input_tokens=$4,output_tokens=$5,cached_tokens=$6,reasoning_tokens=$7,
               cost_nanos=$8,cost_source=$9 WHERE id=$1 AND status='pending'",
        )
        .bind(meter.id)
        .bind(outcome)
        .bind(ms)
        .bind(usage.map(|u| u.input))
        .bind(usage.map(|u| u.output))
        .bind(usage.and_then(|u| u.cached))
        .bind(usage.and_then(|u| u.reasoning))
        .bind(cost)
        .bind(source)
        .execute(&mut *connection)
        .await?;
        if result.rows_affected() != 1 {
            return Err(Error::Conflict("call already accounted for"));
        }
        crate::search_timing::accounted(matches!(status, CallStatus::Success));
        Ok(())
    }
}
