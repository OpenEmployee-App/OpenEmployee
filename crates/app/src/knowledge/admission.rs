use super::{ApiError, Route, Stage};
use axum::Extension;
use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

const WAITING: usize = 128;
const MAX_WAIT: Duration = Duration::from_secs(45);

#[derive(Clone)]
pub(crate) struct SearchGate {
    running: Arc<Semaphore>,
    waiting: Arc<Semaphore>,
    hybrid_only: bool,
}

impl SearchGate {
    pub(crate) fn new(limit: u32, hybrid_only: bool) -> Self {
        Self {
            running: Arc::new(Semaphore::new(limit as usize)),
            waiting: Arc::new(Semaphore::new(WAITING)),
            hybrid_only,
        }
    }

    // Queue before opening a database connection or resolving identity.
    // The normal checks run with current permissions after admission.
    pub(super) async fn enter(
        gate: Option<Extension<Self>>,
        route: Route,
    ) -> Result<Option<OwnedSemaphorePermit>, ApiError> {
        let Some(Extension(gate)) = gate else {
            return Ok(None);
        };
        // Exact reads never join a hybrid-only queue, even when every
        // waiting slot is occupied by a slow processor request.
        if gate.hybrid_only && matches!(route, Route::Search) {
            return Ok(None);
        }
        let _stage = Stage::Admission.enter();
        if let Ok(permit) = gate.running.clone().try_acquire_owned() {
            return Ok(Some(permit));
        }
        let _wait = gate
            .waiting
            .try_acquire()
            .map_err(|_| ApiError::SearchBusy)?;
        let permit = tokio::time::timeout(MAX_WAIT, gate.running.acquire_owned())
            .await
            .map_err(|_| ApiError::SearchBusy)?
            .map_err(|_| ApiError::SearchBusy)?;
        Ok(Some(permit))
    }
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests {
    use super::*;
    use axum::{
        http::{StatusCode, header},
        response::IntoResponse,
    };

    #[tokio::test]
    async fn overflow_and_cancelled_waiters_do_not_take_an_execution_slot() {
        let gate = SearchGate::new(1, false);
        let active = gate.running.clone().try_acquire_owned().unwrap();
        let reserved = gate.waiting.try_acquire_many((WAITING - 1) as u32).unwrap();
        let waiting = tokio::spawn(SearchGate::enter(
            Some(Extension(gate.clone())),
            Route::Hybrid,
        ));
        tokio::time::timeout(Duration::from_secs(5), async {
            while gate.waiting.available_permits() != 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let Err(busy) = SearchGate::enter(Some(Extension(gate.clone())), Route::Search).await
        else {
            panic!("an overfull queue must not admit another search");
        };
        let response = busy.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(response.headers()[header::RETRY_AFTER], "1");
        waiting.abort();
        assert!(waiting.await.is_err());
        drop(reserved);
        assert_eq!(gate.waiting.available_permits(), WAITING);
        assert_eq!(gate.running.available_permits(), 0);
        drop(active);
        assert_eq!(gate.running.available_permits(), 1);
        assert!(matches!(
            SearchGate::enter(None, Route::Search).await,
            Ok(None)
        ));
    }

    #[tokio::test]
    async fn a_full_hybrid_only_queue_does_not_reject_exact_reads() {
        let gate = SearchGate::new(1, true);
        let limited = Some(Extension(gate.clone()));
        let Ok(Some(active)) = SearchGate::enter(limited.clone(), Route::Hybrid).await else {
            panic!("missing hybrid permit");
        };
        let _waiters = gate.waiting.try_acquire_many(WAITING as u32).unwrap();
        assert!(matches!(
            SearchGate::enter(limited.clone(), Route::Hybrid).await,
            Err(ApiError::SearchBusy)
        ));
        assert!(matches!(
            SearchGate::enter(limited, Route::Search).await,
            Ok(None)
        ));
        assert_eq!(gate.running.available_permits(), 0);
        drop(active);
        assert_eq!(gate.running.available_permits(), 1);
    }
}
