//! Local diagnostics for the two employee search routes only. No input, result,
//! identifiers or error text cross this interface. Stages are exclusive: a nested
//! checkout pauses the enclosing stage, then resumes it on return.
use serde::Serialize;
use sqlx::{PgPool, Postgres, SqlSafeStr, Transaction, pool::PoolConnection};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    future::Future,
    io::Write,
    sync::OnceLock,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    Search,
    Hybrid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Other,
    Admission,
    Authentication,
    Checkout,
    Reservation,
    ReservationCommit,
    Processor,
    Dispatch,
    Usage,
    ResultCheck,
    ReadRelease,
    CandidateAccess,
    CandidateCommit,
    Vector,
    Lexical,
    OpenSearch,
    Fetch,
    Merge,
    Rerank,
    Receipt,
    ReceiptCommit,
}

#[derive(Serialize)]
struct Sample {
    route: Route,
    total_us: u64,
    stages_us: BTreeMap<Stage, u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkout_us: Option<BTreeMap<Stage, u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pool: Option<BTreeMap<Stage, PoolSample>>,
}

// These are parts of checkout_us, never additional handler time.
#[derive(Default, Serialize)]
struct PoolSample {
    passed: u32,
    failed: u32,
    unfinished: u32,
    unobserved: u32,
    before_ping_us: u64,
    ping_us: u64,
    after_ping_us: u64,
    unobserved_us: u64,
}

struct Ping {
    started: u64,
    completed: Option<(u64, bool)>,
}

impl PoolSample {
    fn add(&mut self, start: u64, end: u64, ping: Option<Ping>) {
        let Some(ping) = ping else {
            // New connections and timeouts before an idle socket is offered
            // have no before_acquire callback. Never infer a queue duration.
            self.unobserved += 1;
            self.unobserved_us += end - start;
            return;
        };
        self.before_ping_us += ping.started - start;
        if let Some((finished, passed)) = ping.completed {
            self.passed += u32::from(passed);
            self.failed += u32::from(!passed);
            self.ping_us += finished - ping.started;
            self.after_ping_us += end - finished;
        } else {
            self.unfinished += 1;
            self.ping_us += end - ping.started;
        }
    }
}

#[derive(Default, Serialize)]
struct Progress {
    reserved: u8,
    dispatched: u8,
    accounted: u8,
    succeeded: u8,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Failure {
    PoolTimeout,
    PoolClosed,
    Transport,
    Database,
    Other,
}

#[derive(Serialize)]
struct FailureSample {
    #[serde(flatten)]
    timing: Sample,
    status: u16,
    failure: Failure,
    stage: Stage,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkout_for: Option<Stage>,
    processing: Progress,
}

struct Clock {
    started: Instant,
    stage: Stage,
    sample: Sample,
    progress: Progress,
    checkout_for: Option<Stage>,
    ping: Option<Ping>,
    failed: Option<(Failure, Stage, Option<Stage>)>,
}

impl Clock {
    fn switch(&mut self, stage: Stage) -> Stage {
        let now = self.started.elapsed().as_micros() as u64;
        let previous = std::mem::replace(&mut self.stage, stage);
        let elapsed = now - self.sample.total_us;
        *self.sample.stages_us.entry(previous).or_default() += elapsed;
        if previous == Stage::Checkout
            && let Some(by_parent) = &mut self.sample.checkout_us
        {
            let parent = self.checkout_for.unwrap_or(Stage::Other);
            *by_parent.entry(parent).or_default() += elapsed;
            if let Some(pool) = &mut self.sample.pool {
                pool.entry(parent)
                    .or_default()
                    .add(self.sample.total_us, now, self.ping.take());
            }
        }
        self.sample.total_us = now;
        previous
    }
}

tokio::task_local! {
    static CLOCK: RefCell<Clock>;
}

// Observe the existing bounded ping only on a timed v3 route. SQLx can
// replace a failed idle connection before returning from the same acquire.
pub(crate) fn idle_ping_started() {
    let _ = CLOCK.try_with(|clock| {
        let mut c = clock.borrow_mut();
        if c.stage == Stage::Checkout && c.sample.pool.is_some() {
            c.ping = Some(Ping {
                started: c.started.elapsed().as_micros() as u64,
                completed: None,
            });
        }
    });
}

pub(crate) fn idle_ping_finished(passed: bool) {
    let _ = CLOCK.try_with(|clock| {
        let mut c = clock.borrow_mut();
        let Clock {
            started,
            ping: Some(ping),
            ..
        } = &mut *c
        else {
            return;
        };
        ping.completed = Some((started.elapsed().as_micros() as u64, passed));
    });
}

#[must_use]
pub struct Span(Option<Stage>);

impl Stage {
    pub fn enter(self) -> Span {
        Span(
            CLOCK
                .try_with(|clock| {
                    let mut clock = clock.borrow_mut();
                    let previous = clock.switch(self);
                    if self == Self::Checkout {
                        clock.checkout_for = Some(previous);
                    }
                    previous
                })
                .ok(),
        )
    }
}

// Record only confirmed, durable transitions. A lost commit acknowledgement
// cannot be distinguished locally from a rollback; reconcile with the ledger.
pub(crate) fn reserved() {
    let _ = CLOCK.try_with(|c| c.borrow_mut().progress.reserved += 1);
}

pub(crate) fn dispatched() {
    let _ = CLOCK.try_with(|c| c.borrow_mut().progress.dispatched += 1);
}

pub(crate) fn accounted(success: bool) {
    let _ = CLOCK.try_with(|c| {
        let mut c = c.borrow_mut();
        c.progress.accounted += 1;
        c.progress.succeeded += u8::from(success);
    });
}

// Capture the point of conversion, while nested stage guards are alive.
// The route only emits this sample if the handler ultimately fails.
pub(crate) fn database_failure(error: &sqlx::Error) {
    let _ = CLOCK.try_with(|clock| {
        let mut c = clock.borrow_mut();
        let failure = match error {
            sqlx::Error::PoolTimedOut => Failure::PoolTimeout,
            sqlx::Error::PoolClosed => Failure::PoolClosed,
            sqlx::Error::Io(_) | sqlx::Error::Tls(_) => Failure::Transport,
            sqlx::Error::Database(_) => Failure::Database,
            _ => Failure::Other,
        };
        let parent = if c.stage == Stage::Checkout {
            c.checkout_for
        } else {
            None
        };
        c.failed = Some((failure, c.stage, parent));
    });
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(previous) = self.0 {
            let _ = CLOCK.try_with(|clock| clock.borrow_mut().switch(previous));
        }
    }
}

async fn measure<T>(route: Route, version: u8, work: impl Future<Output = T>) -> (T, Clock) {
    let clock = Clock {
        started: Instant::now(),
        stage: Stage::Other,
        progress: Progress::default(),
        checkout_for: None,
        ping: None,
        failed: None,
        sample: Sample {
            route,
            total_us: 0,
            stages_us: BTreeMap::new(),
            checkout_us: (version >= 2).then(BTreeMap::new),
            pool: (version >= 3).then(BTreeMap::new),
        },
    };
    let cell = RefCell::new(clock);
    let mut scope = Box::pin(CLOCK.scope(cell, work));
    let result = scope.as_mut().await;
    let mut clock = scope
        .as_mut()
        .take_value()
        .expect("completed timing scope")
        .into_inner();
    clock.switch(Stage::Other);
    (result, clock)
}

impl Clock {
    fn unavailable(self) -> FailureSample {
        let (failure, stage, checkout_for) =
            self.failed.unwrap_or((Failure::Other, Stage::Other, None));
        FailureSample {
            timing: self.sample,
            status: 503,
            failure,
            stage,
            checkout_for,
            processing: self.progress,
        }
    }
}

pub async fn observe<T, E>(
    route: Route,
    work: impl Future<Output = Result<T, E>>,
    unavailable: fn(&E) -> bool,
) -> Result<T, E> {
    static THRESHOLD: OnceLock<Option<Duration>> = OnceLock::new();
    let Some(minimum) = THRESHOLD.get_or_init(|| {
        std::env::var("OPENEMPLOYEE_SEARCH_TIMING_MS")
            .ok()?
            .parse()
            .ok()
            .map(Duration::from_millis)
    }) else {
        return work.await;
    };
    static VERSION: OnceLock<u8> = OnceLock::new();
    let version = *VERSION.get_or_init(|| {
        match std::env::var("OPENEMPLOYEE_SEARCH_TIMING_VERSION").as_deref() {
            Ok("3") => 3,
            Ok("2") => 2,
            _ => 1,
        }
    });
    let (result, clock) = measure(route, version, work).await;
    if Duration::from_micros(clock.sample.total_us) >= *minimum {
        let (prefix, record) = match &result {
            Ok(_) => (
                "openemployee.search-timing",
                serde_json::to_string(&clock.sample),
            ),
            Err(err) if unavailable(err) => (
                "openemployee.search-unavailable",
                serde_json::to_string(&clock.unavailable()),
            ),
            _ => return result,
        };
        if let Ok(json) = record {
            let _ = writeln!(std::io::stderr().lock(), "{prefix}.v{version} {json}");
        }
    }
    result
}

pub(crate) async fn checkout(pool: &PgPool) -> Result<PoolConnection<Postgres>, crate::Error> {
    let _stage = Stage::Checkout.enter();
    Ok(pool.acquire().await?)
}

/// End a check that only read and locked rows. FOR SHARE can assign a
/// transaction ID; a commit may wait for WAL even with no data to retain.
/// Reservations, dispatches, charges and receipts must commit separately.
pub(crate) async fn release_read(tx: Transaction<'_, Postgres>) -> Result<(), crate::Error> {
    let _stage = Stage::ReadRelease.enter();
    tx.rollback().await?;
    Ok(())
}

// Mirror PgPool::begin[_with] so the checkout includes ping / reconnect but
// excludes BEGIN and the first statement. Never hold a connection for a timer.
pub(crate) async fn begin(
    pool: &PgPool,
    statement: Option<&'static str>,
) -> Result<Transaction<'static, Postgres>, crate::Error> {
    Ok(Transaction::begin(
        checkout(pool).await?,
        statement.map(SqlSafeStr::into_sql_str),
    )
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    #[ignore = "requires a disposable Postgres test cluster"]
    async fn one_search_checkout_keeps_receipts_and_reader_context_separate(db: PgPool) {
        use crate::{KnowledgeDocument, KnowledgeQuery, KnowledgeRecord, KnowledgeUse, Store};
        let pool = Store::pool_options()
            .max_connections(1)
            .connect_lazy_with((*db.connect_options()).clone());
        let store = Store { pool };
        let key = store.bootstrap("Dispatch", "Owner").await.unwrap();
        let owner = store.authenticate(&key).await.unwrap();
        let person = store.add_employee(&owner, "Reader").await.unwrap().id;
        let other = store.employee_session(&owner, person).await.unwrap();
        let collection = store
            .create_collection(&owner, uuid::Uuid::new_v4(), "Private")
            .await
            .unwrap();
        store
            .publish_knowledge(
                &owner,
                collection,
                0,
                KnowledgeDocument {
                    external_id: "CT-81".into(),
                    source_revision: "first".into(),
                    title: "Collection receipt".into(),
                    authority: KnowledgeUse::Record,
                    records: vec![KnowledgeRecord {
                        locator: "Date".into(),
                        text: "Monday".into(),
                    }],
                    url: None,
                    effective_from: None,
                    effective_until: None,
                },
            )
            .await
            .unwrap();
        let query = || KnowledgeQuery {
            query: "CT-81".into(),
            collection_id: Some(collection),
            limit: None,
        };
        // Alternate authorized and excluded readers on the same socket.
        for (token, id, visible) in [
            (&key, owner.id(), true),
            (&other, person, false),
            (&key, owner.id(), true),
        ] {
            let (answer, clock) = measure(
                Route::Search,
                3,
                store.search_for_session(token, query(), true),
            )
            .await;
            let (receipt, hits) = answer.unwrap().unwrap();
            assert_eq!(hits.len(), usize::from(visible));
            let pool = clock.sample.pool.unwrap();
            assert_eq!(pool.len(), 1);
            assert_eq!(pool[&Stage::Authentication].passed, 1);
            assert!(clock.sample.stages_us.contains_key(&Stage::ReceiptCommit));
            let stored: (uuid::Uuid, Option<uuid::Uuid>, i32) = sqlx::query_as(
                "SELECT principal_id,collection_id,hits FROM knowledge_queries WHERE id=$1",
            )
            .bind(receipt)
            .fetch_one(&db)
            .await
            .unwrap();
            assert_eq!(
                stored,
                (id, visible.then_some(collection), i32::from(visible))
            );
        }
        sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1")
            .bind(person)
            .execute(&db)
            .await
            .unwrap();
        assert!(
            store
                .search_for_session(&other, query(), true)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM knowledge_queries")
                .fetch_one(&db)
                .await
                .unwrap(),
            3
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM saved_searches")
                .fetch_one(&db)
                .await
                .unwrap(),
            0
        );
    }

    #[sqlx::test(migrations = false)]
    #[ignore = "requires a disposable Postgres test cluster"]
    async fn fresh_and_reused_connections_have_distinct_observations(db: PgPool) {
        let pool = crate::Store::pool_options()
            .max_connections(1)
            .connect_lazy_with((*db.connect_options()).clone());
        let (_, clock) = measure(Route::Search, 3, async {
            let _stage = Stage::CandidateAccess.enter();
            for _ in 0..2 {
                let mut connection = checkout(&pool).await.unwrap();
                sqlx::query("SELECT 1")
                    .execute(&mut *connection)
                    .await
                    .unwrap();
            }
        })
        .await;
        let parent = Stage::CandidateAccess;
        let sample = clock.sample;
        let observed = &sample.pool.as_ref().unwrap()[&parent];
        assert_eq!((observed.unobserved, observed.passed), (1, 1));
        assert_eq!((observed.failed, observed.unfinished), (0, 0));
        assert_eq!(
            observed.before_ping_us
                + observed.ping_us
                + observed.after_ping_us
                + observed.unobserved_us,
            sample.checkout_us.unwrap()[&parent],
        );
        pool.close().await;
        let (_, failed) = measure(Route::Search, 3, async {
            let _stage = Stage::Authentication.enter();
            assert!(checkout(&pool).await.is_err());
        })
        .await;
        let failed = serde_json::to_value(failed.unavailable()).unwrap();
        assert_eq!(failed["failure"], "pool_closed");
        assert_eq!(failed["pool"]["authentication"]["unobserved"], 1);
        assert_eq!(
            failed["pool"]["authentication"]["unobserved_us"],
            failed["stages_us"]["checkout"]
        );
    }

    #[tokio::test]
    async fn a_replaced_or_interrupted_ping_is_not_a_successful_check() {
        let (_, clock) = measure(Route::Hybrid, 3, async {
            let _stage = Stage::ResultCheck.enter();
            {
                let _slot = Stage::Checkout.enter();
                idle_ping_started();
                idle_ping_finished(false);
            }
            let _slot = Stage::Checkout.enter();
            idle_ping_started();
            crate::Error::from(sqlx::Error::PoolTimedOut)
        })
        .await;
        let failed = serde_json::to_value(clock.unavailable()).unwrap();
        assert_eq!(failed["failure"], "pool_timeout");
        let row = &failed["pool"]["result_check"];
        assert_eq!(row["failed"], 1);
        assert_eq!(row["unfinished"], 1);
        assert_eq!(row["passed"], 0);
        assert_eq!(row["unobserved"], 0);
        assert_eq!(
            row["before_ping_us"].as_u64().unwrap()
                + row["ping_us"].as_u64().unwrap()
                + row["after_ping_us"].as_u64().unwrap(),
            failed["stages_us"]["checkout"].as_u64().unwrap()
        );
    }

    #[tokio::test]
    async fn concurrent_requests_do_not_mix_stages_or_include_returned_data() {
        let left = measure(Route::Search, 2, async {
            let _stage = Stage::Lexical.enter();
            {
                let _pool = Stage::Checkout.enter();
                tokio::task::yield_now().await;
            }
            tokio::task::yield_now().await;
            "private search result"
        });
        let right = measure(Route::Hybrid, 1, async {
            let _stage = Stage::Vector.enter();
            tokio::task::yield_now().await;
        });
        let ((value, left), (_, right)) = tokio::join!(left, right);
        let (left, right) = (left.sample, right.sample);
        assert_eq!(left.total_us, left.stages_us.values().sum::<u64>());
        assert_eq!(right.total_us, right.stages_us.values().sum::<u64>());
        assert!(left.stages_us.contains_key(&Stage::Checkout));
        assert!(left.stages_us.contains_key(&Stage::Lexical));
        assert!(!left.stages_us.contains_key(&Stage::Vector));
        assert!(!right.stages_us.contains_key(&Stage::Lexical));
        assert!(right.stages_us.contains_key(&Stage::Vector));
        assert!(serde_json::to_value(&left).unwrap().get("pool").is_none());
        assert!(serde_json::to_value(&right).unwrap().get("pool").is_none());
        assert_eq!(
            left.checkout_us.as_ref().unwrap()[&Stage::Lexical],
            left.stages_us[&Stage::Checkout]
        );
        assert!(
            serde_json::to_value(&right)
                .unwrap()
                .get("checkout_us")
                .is_none()
        );
        assert!(!serde_json::to_string(&left).unwrap().contains(value));
    }

    #[tokio::test]
    async fn unavailable_keeps_the_failed_checkout_parent_and_only_confirmed_calls() {
        let (error, clock) = measure(Route::Hybrid, 2, async {
            {
                let _stage = Stage::Reservation.enter();
                let _checkout = Stage::Checkout.enter();
                tokio::task::yield_now().await;
            }
            reserved();
            dispatched();
            accounted(true);
            reserved();
            let _stage = Stage::Dispatch.enter();
            let _checkout = Stage::Checkout.enter();
            crate::Error::from(sqlx::Error::PoolTimedOut)
        })
        .await;
        assert!(matches!(error, crate::Error::Db(sqlx::Error::PoolTimedOut)));
        let json = serde_json::to_value(clock.unavailable()).unwrap();
        assert_eq!(json["stage"], "checkout");
        assert_eq!(json["checkout_for"], "dispatch");
        assert_eq!(
            json["checkout_us"]["dispatch"].as_u64().unwrap()
                + json["checkout_us"]["reservation"].as_u64().unwrap(),
            json["stages_us"]["checkout"].as_u64().unwrap()
        );
        assert_eq!(json["failure"], "pool_timeout");
        assert_eq!(
            json["processing"],
            serde_json::json!({"reserved":2,"dispatched":1,"accounted":1,"succeeded":1})
        );
        let (_, clock) = measure(Route::Search, 1, async {
            let _stage = Stage::ReceiptCommit.enter();
            crate::Error::from(sqlx::Error::Protocol("private provider output".into()))
        })
        .await;
        let json = serde_json::to_value(clock.unavailable()).unwrap();
        assert_eq!(json["stage"], "receipt_commit");
        assert!(json.get("checkout_for").is_none());
        assert_eq!(json["processing"]["reserved"], 0);
        assert!(!json.to_string().contains("private provider output"));
    }
}
