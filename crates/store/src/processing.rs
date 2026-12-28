//! Model calls on behalf of a human, before or outside any worker task.
//! The caller resolves source ACLs; this layer enforces model egress and spend.
use crate::{CallOrigin, Error, Human, ModelAccess, Store, work::Tx};
use sqlx::{Acquire, FromRow};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessingPurpose {
    MediaIndex,
    MediaQuery,
    Assistant,
    Knowledge,
    Ingestion,
    Onboarding,
    Indexing,
    Embedding,
    Rerank,
}

impl ProcessingPurpose {
    fn name(self) -> &'static str {
        match self {
            Self::MediaIndex => "media_index",
            Self::MediaQuery => "media_query",
            Self::Assistant => "assistant",
            Self::Knowledge => "knowledge",
            Self::Ingestion => "ingestion",
            Self::Onboarding => "onboarding",
            Self::Indexing => "indexing",
            Self::Embedding => "embedding",
            Self::Rerank => "rerank",
        }
    }
}

pub struct ProcessingRequest {
    pub purpose: ProcessingPurpose,
    pub profile: Uuid,
    pub team: Option<Uuid>,
    pub request_id: Uuid,
    pub sources: Vec<String>,
}

pub struct ProcessingPermit {
    pub model: ModelAccess,
    pub origin: CallOrigin,
}

#[derive(FromRow)]
struct Reservation {
    operator_id: Uuid,
    profile_id: Uuid,
    purpose: String,
    team_id: Option<Uuid>,
    sources: Vec<String>,
}

const SEARCH_SLOTS: i32 = 16;
const SEARCH_LOCK: i32 = 0x4f455350; // OE SP: separate from the bigint advisory keys.

async fn admit(
    tx: &mut Tx<'_>,
    cost: i64,
    single_search: bool,
) -> Result<chrono::NaiveDate, Error> {
    if single_search {
        // One transaction per slot. A shared policy lock excludes budget edits
        // and all ordinary writers. The next READ COMMITTED statement sees the
        // preceding slot holder's reservation, even if we waited for its WAL.
        let mut slot = tx.begin().await?;
        // Backend IDs can map multiple pool connections to the same slot.
        // Stop at the first successful lock. If all slots are taken, queue
        // once on the original slot instead of repeatedly probing the pool.
        let cap: i64 = sqlx::query_scalar(
            "WITH available AS MATERIALIZED (
                SELECT 1 FROM generate_series(0, $2::integer - 1) AS slots(n)
                WHERE pg_try_advisory_xact_lock($1, (pg_backend_pid() % $2 + n) % $2)
                LIMIT 1
             ), admission AS MATERIALIZED (
                SELECT CASE WHEN NOT EXISTS (SELECT FROM available)
                    THEN pg_advisory_xact_lock($1, pg_backend_pid() % $2) END
             )
             SELECT daily_ceiling FROM admission, company_spend
             WHERE singleton FOR SHARE OF company_spend",
        )
        .bind(SEARCH_LOCK)
        .bind(SEARCH_SLOTS)
        .fetch_optional(&mut *slot)
        .await?
        .ok_or(Error::Conflict("company spend policy is required"))?;
        let limit = cap / 1024;
        if cost <= limit {
            let day = current_day(&mut slot).await?;
            let reserved = crate::spend::company_reserved(&mut slot, day).await?;
            // At most one invisible charge per other slot can overlap this
            // snapshot. Each must pass the same bound while the cap is stable.
            let headroom = i64::from(SEARCH_SLOTS - 1) * limit;
            if reserved.saturating_add(cost) <= cap - headroom {
                slot.commit().await?;
                return Ok(day);
            }
        }
        // Release both locks before requesting an exclusive policy lock.
        // Large calls and the final portion of the cap use the exact total.
        slot.rollback().await?;
    }
    let cap: i64 =
        sqlx::query_scalar("SELECT daily_ceiling FROM company_spend WHERE singleton FOR UPDATE")
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Conflict("company spend policy is required"))?;
    let day = current_day(tx).await?;
    if crate::spend::company_reserved(tx, day)
        .await?
        .saturating_add(cost)
        > cap
    {
        return Err(Error::Conflict(
            "reserved model spend would exceed the company ceiling",
        ));
    }
    Ok(day)
}

async fn current_day(tx: &mut Tx<'_>) -> Result<chrono::NaiveDate, Error> {
    Ok(
        sqlx::query_scalar("SELECT (clock_timestamp() AT TIME ZONE 'UTC')::date")
            .fetch_one(&mut **tx)
            .await?,
    )
}

impl Reservation {
    async fn authorize(&self, tx: &mut Tx<'_>) -> Result<ModelAccess, Error> {
        // Authorizing a model is not an identity change. Preserve the
        // caller's session while checking the principal behind a reservation.
        let kind:String = sqlx::query_scalar("SELECT kind FROM principals WHERE id=$1 AND enabled AND kind IN ('admin','employee') FOR SHARE")
            .bind(self.operator_id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
        if (matches!(self.purpose.as_str(), "ingestion" | "indexing") && kind != "admin")
            || (self.purpose == "onboarding" && self.team_id.is_none())
        {
            return Err(Error::Denied);
        }
        if let Some(team) = self.team_id {
            let role: Option<String> = sqlx::query_scalar(
                "SELECT role FROM memberships WHERE team_id=$1 AND principal_id=$2 FOR SHARE",
            )
            .bind(team)
            .bind(self.operator_id)
            .fetch_optional(&mut **tx)
            .await?;
            if kind != "admin"
                && (role.is_none()
                    || self.purpose == "onboarding" && role.as_deref() != Some("owner"))
            {
                return Err(Error::Denied);
            }
            if kind == "admin"
                && !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM teams WHERE id=$1)")
                    .bind(team)
                    .fetch_one(&mut **tx)
                    .await?
            {
                return Err(Error::NotFound);
            }
        }
        let model: ModelAccess = sqlx::query_as(
            "SELECT id,profile,secret FROM model_profiles WHERE id=$1 AND enabled FOR SHARE",
        )
        .bind(self.profile_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let rules = crate::live::controls(tx).await?;
        let connections = crate::knowledge::connection_tags(tx, &self.sources).await?;
        let unrestricted = model.profile.teams.is_empty() && model.profile.seats.is_empty();
        if !(unrestricted
            || self
                .team_id
                .is_some_and(|team| model.profile.teams.contains(&team)))
            || !rules.allows_effect(&format!("model.{}", self.purpose))
            || self
                .sources
                .iter()
                .chain(&connections)
                .any(|source| !rules.allows_source(source) || !model.profile.data.permits(source))
        {
            return Err(Error::Denied);
        }
        Ok(model)
    }
}

/// Own a single READ COMMITTED transaction until dispatch can be bound.
/// Consuming the admission enforces one uncommitted charge per search slot.
pub(crate) struct SearchAdmission(Tx<'static>);

impl SearchAdmission {
    pub(crate) async fn begin(store: &Store) -> Result<Self, Error> {
        Ok(Self(store.begin_reservation().await?))
    }

    pub(crate) async fn on_authenticated_connection(
        connection: sqlx::pool::PoolConnection<sqlx::Postgres>,
    ) -> Result<Self, Error> {
        Ok(Self(Store::reserve_on(connection).await?))
    }

    pub(crate) fn tx(&mut self) -> &mut Tx<'static> {
        &mut self.0
    }

    pub(crate) async fn reserve(
        mut self,
        human: &Human,
        request: ProcessingRequest,
    ) -> Result<(Tx<'static>, ProcessingPermit), Error> {
        if !matches!(
            request.purpose,
            ProcessingPurpose::Embedding | ProcessingPurpose::Rerank | ProcessingPurpose::Indexing
        ) {
            return Err(Error::Denied);
        }
        let permit = Store::reserve_call(&mut self.0, human, request, true).await?;
        Ok((self.0, permit))
    }
}

impl Store {
    /// Idempotency is per operator and purpose, even if a retry changes the
    /// profile. An abandoned reservation still counts for its UTC day.
    pub async fn reserve_processing(
        &self,
        human: &Human,
        request: ProcessingRequest,
    ) -> Result<ProcessingPermit, Error> {
        if matches!(
            request.purpose,
            ProcessingPurpose::Assistant
                | ProcessingPurpose::Knowledge
                | ProcessingPurpose::MediaIndex
                | ProcessingPurpose::MediaQuery
        ) {
            return Err(Error::Denied);
        }
        if matches!(
            request.purpose,
            ProcessingPurpose::Embedding | ProcessingPurpose::Rerank | ProcessingPurpose::Indexing
        ) {
            let (tx, permit) = SearchAdmission::begin(self)
                .await?
                .reserve(human, request)
                .await?;
            tx.commit().await?;
            return Ok(permit);
        }
        let mut tx = self.begin_reservation().await?;
        let permit = Self::reserve_processing_in(&mut tx, human, request).await?;
        tx.commit().await?;
        Ok(permit)
    }

    pub(crate) async fn reserve_processing_in(
        tx: &mut Tx<'_>,
        human: &Human,
        request: ProcessingRequest,
    ) -> Result<ProcessingPermit, Error> {
        Self::reserve_call(tx, human, request, false).await
    }

    async fn reserve_call(
        tx: &mut Tx<'_>,
        human: &Human,
        request: ProcessingRequest,
        single_search: bool,
    ) -> Result<ProcessingPermit, Error> {
        if request.request_id.is_nil()
            || request.sources.is_empty()
            || request.sources.len() > 128
            || request
                .sources
                .iter()
                .any(|tag| !openemployee_domain::valid_id(tag))
        {
            return Err(Error::Invalid("processing request"));
        }
        let r = Reservation {
            operator_id: human.id(),
            profile_id: request.profile,
            purpose: request.purpose.name().to_string(),
            team_id: request.team,
            sources: request.sources,
        };
        let model = r.authorize(tx).await?;
        let cost = model
            .profile
            .max_call_micros
            .ok_or(Error::Conflict("model has no approved call cost ceiling"))?;
        let day = admit(tx, cost, single_search).await?;
        let id = Uuid::new_v4();
        let reserved = sqlx::query(
            "INSERT INTO processing_reservations
            (id,profile_id,operator_id,team_id,request_id,purpose,sources,day,ceiling_micros)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(r.profile_id)
        .bind(r.operator_id)
        .bind(r.team_id)
        .bind(request.request_id)
        .bind(&r.purpose)
        .bind(&r.sources)
        .bind(day)
        .bind(cost)
        .execute(&mut **tx)
        .await?;
        if reserved.rows_affected() != 1 {
            return Err(Error::Conflict(
                "this processing request was already reserved",
            ));
        }
        Ok(ProcessingPermit {
            model,
            origin: CallOrigin::Processing(id),
        })
    }

    /// Call only after metering success. Re-check source-specific ACLs
    /// separately before retaining or disclosing any model output.
    pub async fn check_processing(
        &self,
        human: &Human,
        permit: &ProcessingPermit,
    ) -> Result<(), Error> {
        let _stage = crate::search_timing::Stage::ResultCheck.enter();
        let CallOrigin::Processing(id) = permit.origin else {
            return Err(Error::Denied);
        };
        let mut tx = crate::search_timing::begin(&self.pool, None).await?;
        let r:Reservation=sqlx::query_as("SELECT r.* FROM processing_reservations r JOIN model_calls c
            ON c.processing_id=r.id AND c.status='success' WHERE r.id=$1 AND r.operator_id=$2 AND r.profile_id=$3")
            .bind(id).bind(human.id()).bind(permit.model.id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        r.authorize(&mut tx).await?;
        if r.purpose == "knowledge" {
            crate::knowledge::model::check(
                &mut tx,
                id,
                r.operator_id,
                r.profile_id,
                &r.sources,
                Some(human),
            )
            .await?;
        }
        // Metering is already durable. This transaction only rechecks
        // the successful call, current policy and evidence.
        crate::search_timing::release_read(tx).await
    }
}

pub(crate) async fn check_profile(
    tx: &mut Tx<'_>,
    operator_id: Uuid,
    request: ProcessingRequest,
) -> Result<(), Error> {
    let model = Reservation {
        operator_id,
        profile_id: request.profile,
        team_id: request.team,
        purpose: request.purpose.name().into(),
        sources: request.sources,
    }
    .authorize(tx)
    .await?;
    if model.profile.max_call_micros.is_none() {
        return Err(Error::Denied);
    }
    Ok(())
}

pub(crate) async fn dispatch(tx: &mut Tx<'_>, id: Uuid, profile: Uuid) -> Result<String, Error> {
    let r: Reservation = sqlx::query_as(
        "SELECT * FROM processing_reservations
        WHERE id=$1 AND profile_id=$2 AND purpose<>'gateway' AND day=(clock_timestamp() AT TIME ZONE 'UTC')::date
        AND reserved_at>clock_timestamp()-interval '2 minutes' FOR SHARE",
    )
    .bind(id)
    .bind(profile)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if r.purpose == "study" {
        crate::study::dispatch(tx, id).await?;
    } else if r.purpose == "security_review" {
        Store::dispatch_security_review(tx, id, profile).await?;
    } else {
        r.authorize(tx).await?;
        if r.purpose == "knowledge" {
            crate::knowledge::model::check(tx, id, r.operator_id, r.profile_id, &r.sources, None)
                .await?;
        }
        if r.purpose == "assistant" {
            crate::assistant::dispatch(tx, id, r.operator_id).await?;
        }
        if matches!(r.purpose.as_str(), "media_index" | "media_query") {
            crate::media::dispatch(tx, id, r.operator_id, r.purpose == "media_index").await?;
        }
        if matches!(r.purpose.as_str(), "indexing" | "embedding" | "rerank") {
            crate::hybrid::dispatch(tx, id, r.operator_id, &r.purpose).await?;
        }
    }
    Ok(r.purpose)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CallStatus, RegisterModel, TokenUsage, UsageQuery};
    use openemployee_domain::integrations::{DataRule, ModelProfile};

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn search_admission_uses_one_free_slot_or_waits_at_capacity(pool: sqlx::PgPool) {
        use tokio::time::{Duration, timeout};

        let store = Store::from_pool(pool.clone()).await.unwrap();
        let key = store.bootstrap("Dispatch", "Owner").await.unwrap();
        let admin = store.authenticate(&key).await.unwrap();
        store.company_budget(&admin, 1024).await.unwrap();
        for occupied in [0, 1, SEARCH_SLOTS - 1, SEARCH_SLOTS] {
            let mut reader = store.begin_reservation().await.unwrap();
            let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut *reader)
                .await
                .unwrap();
            let home = pid % SEARCH_SLOTS;
            let mut holder = pool.begin().await.unwrap();
            sqlx::query(
                "SELECT pg_advisory_xact_lock($1, ($2 + n) % $3)
                 FROM generate_series(0, $4::integer - 1) AS slots(n)",
            )
            .bind(SEARCH_LOCK)
            .bind(home)
            .bind(SEARCH_SLOTS)
            .bind(occupied)
            .execute(&mut *holder)
            .await
            .unwrap();

            // Release a full set only after observing the actual waiter.
            // With spare capacity, keep the colliding locks held throughout.
            let wait = async {
                if occupied == SEARCH_SLOTS {
                    while !sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS (SELECT FROM pg_locks WHERE pid=$1
                            AND locktype='advisory' AND classid::bigint=$2 AND objid::bigint=$3
                            AND objsubid=2 AND NOT granted)",
                    )
                    .bind(pid)
                    .bind(i64::from(SEARCH_LOCK))
                    .bind(i64::from(home))
                    .fetch_one(&pool)
                    .await
                    .unwrap()
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    holder.rollback().await.unwrap();
                } else {
                    return Some(holder);
                }
                None
            };
            let (result, remaining) = timeout(Duration::from_secs(15), async {
                tokio::join!(admit(&mut reader, 1, true), wait)
            })
            .await
            .expect("admission did not respect available capacity");
            result.unwrap();
            let held: Vec<i32> = sqlx::query_scalar(
                "SELECT objid::integer FROM pg_locks WHERE pid=pg_backend_pid()
                 AND locktype='advisory' AND classid::bigint=$1 AND objsubid=2 AND granted",
            )
            .bind(i64::from(SEARCH_LOCK))
            .fetch_all(&mut *reader)
            .await
            .unwrap();
            assert_eq!(held.len(), 1);
            assert!((0..SEARCH_SLOTS).contains(&held[0]));
            if occupied == SEARCH_SLOTS {
                assert_eq!(held[0], home);
            } else {
                assert!((held[0] - home).rem_euclid(SEARCH_SLOTS) >= occupied);
            }
            reader.rollback().await.unwrap();
            if let Some(held) = remaining {
                held.rollback().await.unwrap();
            }
        }
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn search_slots_and_worker_reservations_share_the_last_micro(pool: sqlx::PgPool) {
        use crate::SeatBudget;
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let register = |limit| {
            store.register_model(
                &admin,
                RegisterModel {
                    profile: serde_json::from_value(serde_json::json!({
                        "label":"Fixture","model":"local","endpoint":"http://127.0.0.1:1/",
                        "data":{"scope":"all_authorized"},"max_call_micros":limit
                    }))
                    .unwrap(),
                    credential: None,
                },
                None,
            )
        };
        let profile = register(1).await.unwrap().id;
        let large = register(1000).await.unwrap().id;
        store.company_budget(&admin, 1024).await.unwrap();
        store
            .seat_budget(
                &admin,
                seat,
                SeatBudget {
                    daily_ceiling: 1024,
                    priority_reserve: 0,
                    reserve_priority: 80,
                },
            )
            .await
            .unwrap();
        store
            .submit(
                &admin,
                seat,
                "Use last allowance",
                serde_json::json!({}),
                "last",
            )
            .await
            .unwrap();
        let lease = store.claim().await.unwrap().unwrap();
        let request = |profile, request_id| ProcessingRequest {
            profile,
            purpose: ProcessingPurpose::Embedding,
            team: None,
            request_id,
            sources: vec!["knowledge.embedding".into()],
        };
        store
            .reserve_processing(&admin, request(large, Uuid::new_v4()))
            .await
            .unwrap();
        let key = Uuid::new_v4();
        let (a, b) = tokio::join!(
            store.reserve_processing(&admin, request(profile, key)),
            store.reserve_processing(&admin, request(profile, key))
        );
        assert!(matches!(
            (a, b),
            (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
        ));

        // Cross the shared-to-exclusive boundary while worker and probe calls
        // compete with many small processor reservations on different sessions.
        let mut racing = tokio::task::JoinSet::new();
        for i in 0..48 {
            let store = store.clone();
            let admin = admin.clone();
            let lease = lease.clone();
            racing.spawn(async move {
                if i % 8 == 0 {
                    store
                        .start_probe(&admin, profile, &format!("probe-{i}"))
                        .await
                        .map(|_| 4)
                } else if i % 4 == 0 {
                    let mut tx = store.postgres().begin().await?;
                    let model =
                        sqlx::query_as("SELECT id,profile,secret FROM model_profiles WHERE id=$1")
                            .bind(profile)
                            .fetch_one(&mut *tx)
                            .await?;
                    crate::spend::reserve(&mut tx, &lease, &model, chrono::Utc::now()).await?;
                    tx.commit().await?;
                    Ok(1)
                } else {
                    store
                        .reserve_processing(&admin, request(profile, Uuid::new_v4()))
                        .await
                        .map(|_| 1)
                }
            });
        }
        let mut added = 0;
        while let Some(result) = racing.join_next().await {
            match result.unwrap() {
                Ok(amount) => added += amount,
                Err(Error::Conflict(_)) => {}
                Err(err) => panic!("unexpected reservation failure: {err}"),
            }
        }
        assert_eq!(added, 23);
        let ledger = store.company_spend(&admin).await.unwrap();
        assert_eq!(
            ledger.task_reservations + ledger.processing_reservations + ledger.probe_reservations,
            1024
        );
        assert!(matches!(
            store
                .reserve_processing(&admin, request(profile, Uuid::new_v4()))
                .await,
            Err(Error::Conflict(_))
        ));
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn processing_shares_the_cap_and_rechecks_operator_and_egress(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store.bootstrap("Research", "Admin").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Analysts").await.unwrap().id;
        let other = store.add_team(&admin, "Unrelated").await.unwrap().id;
        let employee = store.add_employee(&admin, "Jamie").await.unwrap();
        let editor = Human::internal(employee.id);
        let profile = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: ModelProfile {
                        label: "Test".into(),
                        model: "fixture".into(),
                        endpoint: "http://127.0.0.1:4567/".into(),
                        data: DataRule::Sources {
                            names: ["role.onboarding".into(), "model.probe".into()].into(),
                        },
                        teams: [team].into(),
                        seats: Default::default(),
                        quote_review_tokens: Default::default(),
                        direct_task_replies: false,
                        omit_knowledge_answer_response_format: false,
                        omit_worker_response_format: false,
                        max_call_micros: Some(20),
                    },
                    credential: None,
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let request = |request_id| ProcessingRequest {
            profile,
            purpose: ProcessingPurpose::Onboarding,
            team: Some(team),
            request_id,
            sources: vec!["role.onboarding".into()],
        };
        store.company_budget(&admin, 80).await.unwrap();
        let key = Uuid::new_v4();
        assert!(matches!(
            store.reserve_processing(&editor, request(key)).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store
                .reserve_processing(
                    &admin,
                    ProcessingRequest {
                        team: Some(other),
                        ..request(key)
                    }
                )
                .await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store
                .reserve_processing(
                    &admin,
                    ProcessingRequest {
                        sources: vec!["restricted".into()],
                        ..request(key)
                    }
                )
                .await,
            Err(Error::Denied)
        ));
        store
            .add_membership(&admin, editor.id(), team, "owner")
            .await
            .unwrap();
        let permit = store
            .reserve_processing(&editor, request(key))
            .await
            .unwrap();
        assert!(matches!(
            store.reserve_processing(&editor, request(key)).await,
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store.start_probe(&admin, profile, "probe").await,
            Err(Error::Conflict(_))
        ));
        let meter = store
            .start_model_call(profile, permit.origin)
            .await
            .unwrap();
        assert!(
            store
                .start_model_call(profile, permit.origin)
                .await
                .is_err()
        );
        assert!(store.check_processing(&editor, &permit).await.is_err());
        store
            .finish_model_call(
                meter,
                CallStatus::Success,
                Some(TokenUsage {
                    input: 12,
                    output: 3,
                    cached: None,
                    reasoning: None,
                }),
                Some(500),
            )
            .await
            .unwrap();
        store.check_processing(&editor, &permit).await.unwrap();
        assert!(store.check_processing(&admin, &permit).await.is_err());
        let report = store
            .usage_report(
                &editor,
                UsageQuery {
                    team: Some(team),
                    purpose: Some("onboarding".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(report["recent"][0]["input_tokens"], 12);
        assert!(report["recent"][0]["task_id"].is_null());
        assert!(
            store
                .usage_report(
                    &admin,
                    UsageQuery {
                        team: Some(other),
                        ..Default::default()
                    }
                )
                .await
                .unwrap()["recent"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        store.company_budget(&admin, 40).await.unwrap();
        let (a, b) = tokio::join!(
            store.reserve_processing(&editor, request(Uuid::new_v4())),
            store.reserve_processing(&editor, request(Uuid::new_v4()))
        );
        let held = match (a, b) {
            (Ok(p), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(p)) => p,
            _ => panic!("exactly one new call fits"),
        };
        assert_eq!(
            store
                .company_spend(&admin)
                .await
                .unwrap()
                .processing_reservations,
            40
        );
        store
            .add_membership(&admin, editor.id(), team, "member")
            .await
            .unwrap();
        assert!(matches!(
            store.start_model_call(profile, held.origin).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.check_processing(&editor, &permit).await,
            Err(Error::Denied)
        ));
        store
            .add_membership(&admin, editor.id(), team, "owner")
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)",
        )
        .bind(serde_json::json!({"deny_model_sources":["role.onboarding"]}))
        .bind(admin.id())
        .execute(store.postgres())
        .await
        .unwrap();
        assert!(matches!(
            store.start_model_call(profile, held.origin).await,
            Err(Error::Denied)
        ));
        assert!(matches!(
            store.check_processing(&editor, &permit).await,
            Err(Error::Denied)
        ));
    }
}
