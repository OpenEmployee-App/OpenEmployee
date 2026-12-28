use super::*;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use ed25519_dalek::{Signer, SigningKey};
use openemployee_store::{
    PreviewService, Store, VmAction, WorkspaceController, WorkspaceProvider, WorkspacePurpose,
    WorkspaceRequest,
};
use sha2::{Digest, Sha256};

mod audit;
mod owner;

const HOST: &str = "west";
struct Fixture {
    store: Store,
    token: String,
    second: String,
    seat: Uuid,
    machine: Uuid,
    key: SigningKey,
    root: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let token = seed.admin_token;
        let owner = store.authenticate(&token).await.unwrap();
        let second = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let other = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO principals(id,name,kind) VALUES($1,'Other administrator','admin')",
        )
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO sessions(digest,principal_id,expires_at) VALUES($1,$2,clock_timestamp()+interval '1 hour')")
            .bind(Sha256::digest(second.as_bytes()).to_vec()).bind(other).execute(&pool).await.unwrap();
        for person in [owner.id(), other] {
            super::super::access_reviews::tests::enroll(&pool, person).await;
        }
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        Delivery::install(&pool).await.unwrap();
        install(&pool).await.unwrap();
        for host in [HOST, "east"] {
            store
                .configure_workspace_host(host, WorkspaceProvider::Simulated, 1, 300)
                .await
                .unwrap();
        }
        let router = routes()
            .with_state(Official {
                core: store.clone(),
                licenses: licenses.clone(),
            })
            .merge(crate::controls::routes(store.clone(), licenses));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!(
            "http://{}/api/v1/enterprise",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            store,
            token,
            second,
            seat: seed.seats[0],
            machine: Uuid::new_v4(),
            key: SigningKey::from_bytes(&[0x19; 32]),
            root,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            server,
        }
    }
    async fn controller(&self) -> WorkspaceController {
        self.store
            .workspace_controller(HOST, WorkspaceProvider::Simulated)
            .await
            .unwrap()
    }
    fn rules(&self) -> Value {
        json!({"workspace_proof":{"provider":"ops","tenant":"north",
           "public_key":B64.encode(self.key.verifying_key().as_bytes()),
           "hosts":{(HOST):{"backend":"simulated","image_sha256":"b".repeat(64),"machine_id":self.machine}}}})
    }
    async fn publish(&self, revision: i64, rules: Value) -> StatusCode {
        self.client
            .post(format!("{}/policy", self.root))
            .bearer_auth(&self.token)
            .json(&json!({"rules":rules,"expected_revision":revision}))
            .send()
            .await
            .unwrap()
            .status()
    }
    async fn list(&self, token: &str) -> Value {
        self.client
            .get(format!("{}/posture/hosts", self.root))
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
    async fn claim(&self, verdict: &str) -> Value {
        let page = self.list(&self.token).await;
        let now = Utc::now();
        assert_eq!(page["hosts"][1]["host"], HOST);
        json!({"provider":"ops","tenant":"north","machine_id":self.machine,"image_sha256":"b".repeat(64),
            "host":HOST,"backend":"simulated","controller_id":page["hosts"][1]["controller_id"],
            "organization":page["organization"],"policy_revision":page["policy_revision"],
            "observed_at":now,"expires_at":now+Duration::minutes(3),"verdict":verdict})
    }
    async fn send(&self, obs: &Value) -> StatusCode {
        let payload = B64.encode(serde_json::to_vec(obs).unwrap());
        let sig = self
            .key
            .sign(format!("openemployee-workspace-v1.{payload}").as_bytes());
        self.client
            .post(format!("{}/posture/hosts/signals", self.root))
            .json(&json!({"payload":payload,"signature":B64.encode(sig.to_bytes())}))
            .send()
            .await
            .unwrap()
            .status()
    }
    async fn wake(
        &self,
        name: &str,
    ) -> std::result::Result<openemployee_store::WorkspaceLeaseView, openemployee_store::Error>
    {
        let admin = self.store.authenticate(&self.token).await.unwrap();
        self.store
            .request_workspace(
                &admin,
                self.seat,
                WorkspaceRequest {
                    host: name.into(),
                    purpose: WorkspacePurpose::Code,
                    seconds: 900,
                },
            )
            .await
    }
    async fn unlock(&self, token: &str, revision: &Value) -> StatusCode {
        self.client
            .post(format!("{}/posture/hosts/{HOST}/release", self.root))
            .bearer_auth(token)
            .json(&json!({"revision":revision,"reference":"CASE-22"}))
            .send()
            .await
            .unwrap()
            .status()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_fresh_check_after_a_gap_must_stop_the_old_boot_before_new_work(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    let previous = f.wake(HOST).await.unwrap();
    let start = ctrl.next().await.unwrap().unwrap();
    ctrl.finish(&start, true).await.unwrap();
    let mut short = f.claim("compliant").await;
    let until = Utc::now() + Duration::seconds(3);
    short["expires_at"] = json!(until);
    assert_eq!(f.send(&short).await, StatusCode::NO_CONTENT);
    assert!(ctrl.next().await.unwrap().is_none());
    sqlx::query(
        "SELECT pg_sleep(greatest(0,extract(epoch FROM $1::timestamptz-clock_timestamp())))",
    )
    .bind(until)
    .execute(&pool)
    .await
    .unwrap();
    assert!(f.wake(HOST).await.is_err());
    let owner = f.store.authenticate(&f.token).await.unwrap();
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let stale = f.store.workspace_status(&owner, f.seat).await.unwrap();
    assert_eq!(stale.state.as_deref(), Some("running"));
    assert!(stale.host_check_required && stale.purposes.is_empty());
    // Do not poll the controller during the gap. The reporter returns first.
    let renewal = f.claim("compliant").await;
    assert_eq!(f.send(&renewal).await, StatusCode::NO_CONTENT);
    assert_eq!(f.send(&renewal).await, STALE);
    let new = f.wake(HOST).await.unwrap();
    assert_ne!(new.id, previous.id);
    assert_eq!(new.state, "stopping");
    let recovered = f.store.workspace_status(&owner, f.seat).await.unwrap();
    assert_eq!(recovered.state.as_deref(), Some("stopping"));
    assert!(!recovered.host_check_required);
    let stop = ctrl.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(stop.generation > start.generation);
    ctrl.finish(&stop, true).await.unwrap();
    let next = ctrl.next().await.unwrap().unwrap();
    assert_eq!(next.action, VmAction::Start);
    assert!(next.generation > stop.generation);
    ctrl.finish(&next, true).await.unwrap();
    let active: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM current_workspace_leases")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(active, [new.id]);
    let reporter = proof_audit::only_reporter(&pool).await;
    assert_ne!(reporter, owner.id());
    crate::delivery::tests::check_posture_receipts(
        &pool,
        before,
        &[
            (owner.id(), None, "workspace.inspected"),
            (owner.id(), None, "admin.workspace_hosts_inspected"),
            (reporter, None, "workspace_host.renewed_after_lapse"),
            (owner.id(), None, "workspace.requested"),
            (owner.id(), None, "workspace.inspected"),
        ],
        "workspace_host.renewed_after_lapse",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn controller_replacement_requires_fresh_evidence_and_closes_old_leases(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut ctrl = f.controller().await;
    assert_eq!(f.list(&f.token).await["hosts"][1]["state"], "unmanaged");
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let status = f.list(&f.token).await;
    assert_eq!(status["hosts"][0]["state"], "unlisted");
    assert_eq!(status["hosts"][1]["state"], "unknown");
    assert!(f.wake("east").await.is_err());
    assert!(f.wake(HOST).await.is_err());
    let first = f.claim("compliant").await;
    assert_eq!(f.send(&first).await, StatusCode::NO_CONTENT);
    assert_eq!(f.send(&first).await, STALE);
    assert_eq!(f.list(&f.token).await["hosts"][1]["state"], "eligible");
    let lease = f.wake(HOST).await.unwrap();
    let cutoff = serde_json::from_value::<DateTime<Utc>>(first["expires_at"].clone()).unwrap();
    assert!(lease.expires_at <= cutoff);
    let step = ctrl.next().await.unwrap().unwrap();
    assert_eq!(step.action, VmAction::Start);
    ctrl.finish(&step, true).await.unwrap();
    let admin = f.store.authenticate(&f.token).await.unwrap();
    let viewer = f.store.authenticate(&f.second).await.unwrap();
    let origin = "preview.example.test";
    let console = "desk.example.test";
    let service = f
        .store
        .add_preview_service(
            &admin,
            PreviewService {
                seat: f.seat,
                host: HOST.into(),
                label: "Preview".into(),
                endpoint: "https://service.example.test/site".into(),
                preview_origin: format!("https://{origin}"),
                console_origin: format!("https://{console}"),
                max_seconds: 600,
                daily_viewer_seconds: None,
                viewers: [admin.id(), viewer.id()].into(),
            },
        )
        .await
        .unwrap();
    let pending = f
        .store
        .launch_preview(&viewer, service, console)
        .await
        .unwrap();
    let active = f
        .store
        .launch_preview(&admin, service, console)
        .await
        .unwrap();
    let visit = f
        .store
        .activate_preview(origin, active.url.rsplit('/').next().unwrap())
        .await
        .unwrap();
    assert_eq!(
        f.store
            .preview_access(origin, &visit)
            .await
            .unwrap()
            .workspace_state,
        "running"
    );
    drop(ctrl);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while f.list(&f.token).await["hosts"][1]["state"] != "offline" {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    // Neither credential may still work while the host is disconnected,
    // even though the original proof and both reservations have time left.
    let entry = pending.url.rsplit('/').next().unwrap();
    assert!(f.store.preview_access(origin, &visit).await.is_err());
    assert!(f.store.activate_preview(origin, entry).await.is_err());
    let mut replacement = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match f
                .store
                .workspace_controller(HOST, WorkspaceProvider::Simulated)
                .await
            {
                Ok(c) => break c,
                Err(openemployee_store::Error::Conflict(_)) => tokio::task::yield_now().await,
                Err(e) => panic!("{e}"),
            }
        }
    })
    .await
    .unwrap();
    let next = f.claim("compliant").await;
    assert_ne!(next["controller_id"], first["controller_id"]);
    assert_eq!(f.send(&first).await, STALE);
    assert!(f.wake(HOST).await.is_err());
    let stop = replacement.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    assert!(stop.generation > step.generation);
    replacement.finish(&stop, true).await.unwrap();
    assert_eq!(f.send(&next).await, StatusCode::NO_CONTENT);
    assert!(f.store.preview_access(origin, &visit).await.is_err());
    assert!(f.store.activate_preview(origin, entry).await.is_err());
    assert!(replacement.next().await.unwrap().is_none());
    let old: bool =
        sqlx::query_scalar("SELECT closed_at IS NOT NULL FROM workspace_leases WHERE id=$1")
            .bind(lease.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(old);
    f.wake(HOST).await.unwrap();
    sqlx::query("UPDATE oe_host_sessions SET valid_until=clock_timestamp()-interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.list(&f.token).await["hosts"][1]["state"], "stale");
    assert!(replacement.next().await.unwrap().is_none());
    assert!(f.wake(HOST).await.is_err());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn drift_during_boot_needs_independent_recovery_and_new_signal(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let good = f.claim("compliant").await;
    assert_eq!(f.send(&good).await, StatusCode::NO_CONTENT);
    f.wake(HOST).await.unwrap();
    let start = ctrl.next().await.unwrap().unwrap();
    assert_eq!(start.action, VmAction::Start);
    let mut drift = f.claim("compliant").await;
    drift["image_sha256"] = json!("c".repeat(64));
    assert_eq!(f.send(&drift).await, StatusCode::NO_CONTENT);
    assert_eq!(f.send(&good).await, STALE);
    ctrl.finish(&start, true).await.unwrap();
    let stop = ctrl.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    ctrl.finish(&stop, true).await.unwrap();
    let held = f.list(&f.second).await;
    assert_eq!(held["hosts"][1]["state"], "held");
    assert_eq!(held["hosts"][1]["can_release"], false);
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert!(f.wake(HOST).await.is_err());
    let fixed = f.list(&f.second).await;
    assert_eq!(fixed["hosts"][1]["can_release"], true);
    assert_eq!(f.list(&f.token).await["hosts"][1]["can_release"], false);
    let revision = &fixed["hosts"][1]["revision"];
    assert_eq!(
        f.unlock(&f.second, &held["hosts"][1]["revision"]).await,
        STALE
    );
    assert_eq!(f.unlock(&f.token, revision).await, STALE);
    let delayed = f.claim("compliant").await;
    assert_eq!(f.unlock(&f.second, revision).await, StatusCode::NO_CONTENT);
    assert_eq!(f.send(&delayed).await, STALE);
    assert!(f.wake(HOST).await.is_err());
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert!(ctrl.next().await.unwrap().is_none());
    f.wake(HOST).await.unwrap();
    assert_eq!(ctrl.next().await.unwrap().unwrap().action, VmAction::Start);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_scheduled_correction_limits_proof_without_shortening_the_signed_file(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let _ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool, verifier).await.unwrap();
    let original = licenses.require().await.unwrap();
    let pre_import = f.claim("compliant").await;
    assert_eq!(f.send(&pre_import).await, StatusCode::NO_CONTENT);
    let previous_lease = f.wake(HOST).await.unwrap();
    let delayed = f.claim("compliant").await;
    let mut correction = original.clone();
    correction.revision += 1;
    correction.valid_from = Utc::now() + Duration::minutes(1);
    correction.valid_until = correction.valid_from + Duration::days(1);
    licenses.import(&issue(&issuer, &correction)).await.unwrap();
    assert_eq!(licenses.require().await.unwrap(), original);
    assert_eq!(f.send(&delayed).await, STALE);
    assert!(f.wake(HOST).await.is_err());
    let fresh = f.claim("compliant").await;
    assert_eq!(f.send(&fresh).await, StatusCode::NO_CONTENT);
    let lease = f.wake(HOST).await.unwrap();
    assert_ne!(previous_lease.id, lease.id);
    let closed: bool =
        sqlx::query_scalar("SELECT closed_at IS NOT NULL FROM workspace_leases WHERE id=$1")
            .bind(previous_lease.id)
            .fetch_one(f.store.postgres())
            .await
            .unwrap();
    assert!(closed);
    assert_eq!(
        lease.expires_at.timestamp_micros(),
        correction.valid_from.timestamp_micros()
    );
    // An identical download changes neither the effective term nor the proof.
    licenses.import(&issue(&issuer, &correction)).await.unwrap();
    assert_eq!(f.list(&f.token).await["hosts"][1]["state"], "eligible");
    assert_eq!(licenses.require().await.unwrap(), original);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn restore_discards_queued_reports_and_preserves_a_hold(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let _ctrl = f.controller().await;
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let initial = f.claim("compliant").await;
    assert_eq!(f.send(&initial).await, StatusCode::NO_CONTENT);
    let mut adverse = initial.clone();
    adverse["verdict"] = json!("noncompliant");
    assert_eq!(f.send(&adverse).await, StatusCode::NO_CONTENT);
    assert_eq!(f.send(&initial).await, STALE);
    let before = f.claim("compliant").await;
    sqlx::query(
        "UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid(),review_required=true",
    )
    .execute(&pool)
    .await
    .unwrap();
    let pending = f.claim("compliant").await;
    assert_eq!(f.send(&pending).await, STALE);
    sqlx::query("UPDATE oe_audit_retention SET review_required=false")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.send(&before).await, STALE);
    assert_eq!(f.send(&pending).await, STALE);
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert!(f.wake(HOST).await.is_err());
    let host = &f.list(&f.second).await["hosts"][1];
    assert_eq!(host["state"], "held");
    assert_eq!(host["can_release"], true);
    assert_eq!(
        f.unlock(&f.second, &host["revision"]).await,
        StatusCode::NO_CONTENT
    );
    assert!(f.wake(HOST).await.is_err());
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    f.wake(HOST).await.unwrap();
}
