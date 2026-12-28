use super::*;
use crate::api::workload_bindings::dispatch::{Channel, EntraClient, Reader, Reply};
use openemployee::{ChannelRead, ChannelReader, Runtime};
use openemployee_store::{Lease, LivePermit, Preparation, Step};
use std::{
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

#[derive(Clone, Copy, PartialEq)]
enum Pause {
    None,
    Issue,
    Read,
    Offline,
    Mismatch,
}

struct Adapter {
    registration: Uuid,
    expected: Target,
    trust: Trust,
    key: SigningKey,
    pause: Pause,
    calls: Mutex<Vec<Uuid>>,
    reads: Mutex<Vec<Uuid>>,
    ready: Notify,
    resume: Notify,
}

impl Adapter {
    fn local(e: &Enrollment, pause: Pause) -> Arc<Self> {
        Arc::new(Self {
            registration: e.id,
            expected: e.target.clone(),
            trust: Trust {
                tenant: e.trust.tenant,
                client: e.trust.client,
                account: e.trust.account,
                issuer: e.trust.issuer.clone(),
                verifier: e.trust.verifier,
            },
            key: e.key.clone(),
            pause,
            calls: Mutex::default(),
            reads: Mutex::default(),
            ready: Notify::new(),
            resume: Notify::new(),
        })
    }

    async fn block(&self, stage: Pause) {
        if self.pause == stage {
            self.ready.notify_one();
            self.resume.notified().await;
        }
    }
}

impl EntraClient for Adapter {
    fn trust(&self, id: Uuid, generation: i64) -> Option<Trust> {
        (id == self.registration && generation == 1).then(|| Trust {
            tenant: self.trust.tenant,
            client: self.trust.client,
            account: self.trust.account,
            issuer: self.trust.issuer.clone(),
            verifier: self.trust.verifier,
        })
    }

    fn exchange(&self, claim: Challenge) -> Reply<'_, ed25519_dalek::Signature> {
        Box::pin(async move {
            assert!(claim.target == self.expected);
            self.calls.lock().unwrap().push(claim.request);
            self.block(Pause::Issue).await;
            (self.pause != Pause::Offline).then(|| self.key.sign(&claim.message()))
        })
    }

    fn channel<'a>(&'a self, attempt: Uuid, team: Uuid, channel: &'a str) -> Reply<'a, Channel> {
        Box::pin(async move {
            assert_eq!(self.expected.resource, format!("{team}/{channel}"));
            assert!(self.calls.lock().unwrap().contains(&attempt));
            self.reads.lock().unwrap().push(attempt);
            self.block(Pause::Read).await;
            Some(Channel {
                team,
                id: if self.pause == Pause::Mismatch {
                    "different".into()
                } else {
                    channel.into()
                },
                display_name: "Operations".into(),
            })
        })
    }
}

// Never allow a regression in a synthetic test to send a request beyond
// the loopback fixture. Real Graph URLs are registration identifiers only.
struct Confined(Reader);

impl ChannelReader for Confined {
    fn read<'a>(
        &'a self,
        store: &'a Store,
        lease: &'a Lease,
        permit: &'a LivePermit,
    ) -> Pin<Box<dyn Future<Output = ChannelRead> + Send + 'a>> {
        Box::pin(async move {
            let choice = self.0.read(store, lease, permit).await;
            assert!(
                !matches!(choice, ChannelRead::Unmanaged),
                "managed channel reached static transport"
            );
            choice
        })
    }
}

impl Fixture {
    fn running(&self, client: Option<Arc<Adapter>>) -> Runtime {
        let service = client.map(|adapter| (self.site.clone(), adapter as Arc<dyn EntraClient>));
        Runtime::new(Duration::from_secs(15))
            .unwrap()
            .with_channel_reader(Arc::new(Confined(Reader { service })))
    }

    async fn queued(&self, target: &Target) -> Uuid {
        let core = &self.site.core;
        let request = Uuid::new_v4().to_string();
        let task = core
            .submit(
                &self.admin,
                self.seat,
                "Read the approved channel",
                json!({}),
                &request,
            )
            .await
            .unwrap();
        let lease = core.claim_live().await.unwrap().unwrap();
        let proposal=core.propose(&lease,serde_json::from_value(json!({
            "capability":target.capability,"target":{"connection":target.connection,"resource":target.resource},
            "arguments":{}
        })).unwrap()).await.unwrap();
        assert!(matches!(
            core.prepare_live(&lease, proposal).await.unwrap(),
            Preparation::WaitingReview
        ));
        let review = core
            .detail(&self.admin, task.id)
            .await
            .unwrap()
            .review
            .unwrap();
        core.approve(&self.admin, review.id, &review.digest)
            .await
            .unwrap();
        task.id
    }

    async fn assert_held(&self, step: Step, id: Uuid) {
        assert_eq!(step, Step::Held { task_id: id });
        let result = self.site.core.detail(&self.admin, id).await.unwrap();
        assert!(result.receipts.is_empty());
        assert_eq!(result.task.state, "waiting");
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn approved_channel_uses_one_bound_attempt_and_no_static_fallback(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let e = f.enrolled().await;
    let id = f.queued(&e.target).await;
    f.assert_held(
        Box::pin(f.running(None).step(&f.site.core, None))
            .await
            .unwrap(),
        id,
    )
    .await;
    for stage in [Pause::Offline, Pause::Mismatch, Pause::None] {
        let client = Adapter::local(&e, stage);
        let runtime = f.running(Some(client.clone()));
        let task = f.queued(&e.target).await;
        let step = Box::pin(runtime.step(&f.site.core, None)).await.unwrap();
        assert_eq!(client.calls.lock().unwrap().len(), 1);
        assert_eq!(
            client.reads.lock().unwrap().len(),
            usize::from(stage != Pause::Offline)
        );
        if stage != Pause::None {
            f.assert_held(step, task).await;
            continue;
        }
        let Step::Verified {
            task_id,
            attempt_id,
        } = step
        else {
            panic!("expected the exact channel receipt");
        };
        assert_eq!(task, task_id);
        assert_eq!(*client.reads.lock().unwrap(), [attempt_id]);
        let result = f.site.core.detail(&f.admin, task).await.unwrap();
        assert_eq!(result.receipts.len(), 1);
        assert_eq!(
            result.receipts[0].evidence,
            json!({
            "id":e.target.resource.split_once('/').unwrap().1,"displayName":"Operations"})
        );
        let logged: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE event='identity.workload_returned'
            AND actor_id=$1 AND detail->>'request_id'=$2",
        )
        .bind(e.target.principal)
        .bind(attempt_id.to_string())
        .fetch_one(&f.pool)
        .await
        .unwrap();
        assert_eq!(logged, 1);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawal_during_issue_or_read_keeps_the_response_out_of_task_evidence(pool: PgPool) {
    let f = Fixture::new(pool).await;
    for stage in [Pause::Issue, Pause::Read] {
        let e = f.enrolled().await;
        let client = Adapter::local(&e, stage);
        let task = f.queued(&e.target).await;
        let runtime = f.running(Some(client.clone()));
        let changed = async {
            tokio::time::timeout(Duration::from_secs(30), client.ready.notified())
                .await
                .unwrap();
            f.withdraw_review(&e).await;
            client.resume.notify_one();
        };
        let (step, ()) = tokio::join!(Box::pin(runtime.step(&f.site.core, None)), changed);
        f.assert_held(step.unwrap(), task).await;
        assert_eq!(client.calls.lock().unwrap().len(), 1);
        assert_eq!(
            client.reads.lock().unwrap().len(),
            usize::from(stage == Pause::Read)
        );
        assert_eq!(f.broker().outstanding(e.id).await.unwrap().len(), 1);
        let returned: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE event='identity.workload_returned'",
        )
        .fetch_one(&f.pool)
        .await
        .unwrap();
        assert_eq!(returned, 0);
        assert!(matches!(
            Box::pin(runtime.step(&f.site.core, None)).await.unwrap(),
            Step::Idle
        ));
    }
}
