use super::*;
use crate::{Deploy, NewConnection, RegisterModel, WorkspaceCodeGrant, WorkspaceProvider};
use openemployee_domain::{
    Mode, RolePack, browser_handoff::HandoffState, integrations::ModelProfile,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use sqlx::PgPool;

const ORIGIN: &str = "https://billing.example.test";
struct Fixture {
    store: Store,
    owner: Human,
    reviewer: Human,
    team: Uuid,
    request: BrowserHandoff,
    signer: Ed25519KeyPair,
}

impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store
            .bootstrap("Private browser", "Administrator")
            .await
            .unwrap();
        let owner = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&owner, "Finance").await.unwrap().id;
        let person = store.add_employee(&owner, "Reviewer").await.unwrap().id;
        store
            .add_membership(&owner, person, team, "reviewer")
            .await
            .unwrap();
        let reviewer = store
            .authenticate(&store.employee_session(&owner, person).await.unwrap())
            .await
            .unwrap();
        let profile: ModelProfile=serde_json::from_value(json!({"label":"Unused","model":"unused",
            "endpoint":"https://model.example.test","data":{"scope":"all_authorized"},"max_call_micros":0})).unwrap();
        let model = store
            .register_model(
                &owner,
                RegisterModel {
                    profile,
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let role: RolePack =
            serde_json::from_str(include_str!("../../../../fixtures/portal/role.json")).unwrap();
        let digest = store.publish_role(&owner, role.clone()).await.unwrap();
        let connection = store
            .register_connection(
                &owner,
                NewConnection {
                    provider: "browser.form".into(),
                    label: "Approved portal".into(),
                    endpoint: ORIGIN.into(),
                    team_id: Some(team),
                    credential: None,
                    operations: vec![
                        serde_json::from_str(include_str!(
                            "../../../../fixtures/portal/operation.json"
                        ))
                        .unwrap(),
                    ],
                },
                None,
            )
            .await
            .unwrap();
        let binding = store
            .allow_binding(
                &owner,
                team,
                Grant {
                    capability: "invoice.reconcile".into(),
                    connection: connection.id,
                    resource: "1042".into(),
                    include_children: false,
                    require_review: true,
                    expires_at: None,
                    arguments: Default::default(),
                },
            )
            .await
            .unwrap();
        let seat = store
            .deploy(
                &owner,
                Deploy {
                    team_id: team,
                    name: "Accounts".into(),
                    role: role.role,
                    digest: digest.clone(),
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings: [binding].into(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store
            .configure_workspace_host("private-login", WorkspaceProvider::Libvirt, 1, 300)
            .await
            .unwrap();
        store
            .grant_workspace_browser(
                &owner,
                seat,
                WorkspaceCodeGrant {
                    host: "private-login".into(),
                    enabled: true,
                },
            )
            .await
            .unwrap();
        let task = store
            .submit(
                &owner,
                seat,
                "Check one record",
                json!({"request":"Read it"}),
                "portal-check",
            )
            .await
            .unwrap();
        let signer = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let config = |origin: &str| Provider {
            binding_id: binding,
            role_digest: digest.clone(),
            origin: origin.into(),
            public_key_hex: hex::encode(signer.public_key().as_ref()),
        };
        assert!(store.browser_handoff_desk(&owner, task.id).await.unwrap()["options"].is_null());
        assert!(
            store
                .configure_browser_sign_in(&reviewer, seat, Some(config(ORIGIN)))
                .await
                .is_err()
        );
        for bad in [
            "http://billing.example.test",
            "https://other.example.test",
            "https://billing.example.test/login",
        ] {
            assert!(
                store
                    .configure_browser_sign_in(&owner, seat, Some(config(bad)))
                    .await
                    .is_err()
            );
        }
        store
            .configure_browser_sign_in(&owner, seat, Some(config(ORIGIN)))
            .await
            .unwrap();
        let desk = store.browser_handoff_desk(&owner, task.id).await.unwrap();
        let request = BrowserHandoff {
            id: Uuid::new_v4(),
            task_id: task.id,
            seat_id: seat,
            task_revision: task.revision,
            assigned_human: reviewer.id(),
            origin: ORIGIN.into(),
            grant_digest: desk["options"]["grant_digest"].as_str().unwrap().into(),
            state: HandoffState::Pending,
            expires_at: Utc::now() + chrono::Duration::minutes(5),
        };
        Self {
            store,
            owner,
            reviewer,
            team,
            request,
            signer,
        }
    }
    async fn open(&self) -> Challenge {
        self.store
            .create_browser_handoff(&self.owner, self.request.clone())
            .await
            .unwrap();
        self.store
            .take_over_browser_handoff(&self.reviewer, self.request.id)
            .await
            .unwrap();
        self.store
            .authorize_browser_fill(&self.reviewer, self.request.id)
            .await
            .unwrap()
    }
    fn proof(&self, c: &Challenge, phase: &str) -> String {
        hex::encode(
            self.signer
                .sign(&canonical_json(&json!([
                    "openemployee.private-login.v1",
                    phase,
                    c.id,
                    c.task_id,
                    c.seat_id,
                    c.assigned_human,
                    c.task_revision,
                    c.origin,
                    c.grant_digest,
                    c.nonce
                ])))
                .as_ref(),
        )
    }
    async fn state(&self) -> String {
        sqlx::query_scalar("SELECT state FROM tasks WHERE id=$1")
            .bind(self.request.task_id)
            .fetch_one(self.store.postgres())
            .await
            .unwrap()
    }
    async fn report(&self) -> crate::ArtifactRevision {
        self.store
            .save_artifact(
                &self.owner,
                crate::Draft {
                    task: self.request.task_id,
                    label: "Portal status check".into(),
                    prior: None,
                    days: 1,
                },
                &sha256(b"status"),
                6,
            )
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn private_login_fences_work_requires_bound_authority_and_explicit_readback(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let store = &f.store;
    let h = &f.request;
    let lease = store.claim_live().await.unwrap().unwrap();
    for mut request in [h.clone(), h.clone(), h.clone()].into_iter().enumerate() {
        match request.0 {
            0 => request.1.origin = "https://other.example.test".into(),
            1 => request.1.grant_digest = "b".repeat(64),
            _ => request.1.state = HandoffState::HumanActive,
        }
        assert!(
            store
                .create_browser_handoff(&f.owner, request.1)
                .await
                .is_err()
        );
    }
    let mut second = h.clone();
    second.id = Uuid::new_v4();
    let (one, two) = tokio::join!(
        store.create_browser_handoff(&f.owner, h.clone()),
        store.create_browser_handoff(&f.owner, second)
    );
    assert_ne!(one.is_ok(), two.is_ok());
    let id = one.or(two).unwrap().id;
    assert_eq!(f.state().await, "waiting");
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(store.hold(&lease, "old lease").await.is_err());
    assert!(matches!(
        store.retry_held(&f.owner, h.task_id, h.task_revision).await,
        Err(Error::Conflict(_))
    ));
    assert!(store.take_over_browser_handoff(&f.owner, id).await.is_err());
    store
        .take_over_browser_handoff(&f.reviewer, id)
        .await
        .unwrap();
    let different = store
        .authenticate(
            &store
                .employee_session(&f.owner, f.reviewer.id())
                .await
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(store.authorize_browser_fill(&different, id).await.is_err());
    let c = store.authorize_browser_fill(&f.reviewer, id).await.unwrap();
    assert!(store.authorize_browser_fill(&f.reviewer, id).await.is_err());
    let submit = f.proof(&c, "submit");
    let done = f.proof(&c, "verified-return");
    let send = || store.begin_browser_submission(&f.reviewer, id, &submit);
    let (a, b) = tokio::join!(send(), send());
    assert_ne!(a.is_ok(), b.is_ok());
    for (who, revision, origin, proof) in [
        (&different, 1, ORIGIN, &done),
        (&f.reviewer, 1, "https://foreign.example.test", &done),
        (&f.reviewer, 2, ORIGIN, &done),
        (&f.reviewer, 1, ORIGIN, &submit),
    ] {
        assert!(
            store
                .resume_browser_handoff(who, id, revision, &c.grant_digest, origin, proof)
                .await
                .is_err()
        );
    }
    assert_eq!(f.state().await, "waiting");
    let resume =
        || store.resume_browser_handoff(&f.reviewer, id, 1, &c.grant_digest, ORIGIN, &done);
    resume().await.unwrap();
    assert!(resume().await.is_err());
    assert_eq!(
        store.claim_live().await.unwrap().unwrap().task_id(),
        h.task_id
    );
    sqlx::query("INSERT INTO history(actor_id,task_id,event,detail) VALUES ($1,$2,'effect.dispatch_journaled',$3),
        ($1,$2,'effect.verified',$3),($1,$2,'artifact.published',$3)")
        .bind(f.owner.id()).bind(h.task_id).bind(json!({"cookie":"fixture-must-not-appear"})).execute(&pool).await.unwrap();
    let desk = store
        .browser_handoff_desk(&f.owner, h.task_id)
        .await
        .unwrap();
    let events = &desk["events"];
    assert_eq!(
        events
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["event"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "browser.handoff_created",
            "browser.private_step",
            "browser.handoff_returned",
            "effect.dispatch_journaled",
            "effect.verified",
            "artifact.published"
        ]
    );
    assert!(!events.to_string().contains("fixture-must-not-appear"));
    assert!(!desk.to_string().contains(&c.nonce.to_string()));
    assert!(!desk.to_string().contains(&done));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn stale_or_revoked_authority_cannot_resume_or_repeat_a_submission(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let c = f.open().await;
    let store = &f.store;
    store
        .begin_browser_submission(&f.reviewer, c.id, &f.proof(&c, "submit"))
        .await
        .unwrap();
    let done = f.proof(&c, "verified-return");
    let resume = || {
        store.resume_browser_handoff(
            &f.reviewer,
            c.id,
            c.task_revision,
            &c.grant_digest,
            ORIGIN,
            &done,
        )
    };
    sqlx::query("UPDATE grants SET revoked_at=clock_timestamp() WHERE seat_id=$1")
        .bind(c.seat_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(resume().await.is_err());
    sqlx::query("UPDATE grants SET revoked_at=NULL WHERE seat_id=$1")
        .bind(c.seat_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
        .bind(c.seat_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(resume().await.is_err());
    store
        .add_membership(&f.owner, f.reviewer.id(), f.team, "member")
        .await
        .unwrap();
    assert!(
        store
            .check_browser_control(&f.reviewer, c.id)
            .await
            .is_err()
    );
    assert!(
        store
            .browser_handoff_desk(&f.reviewer, c.task_id)
            .await
            .is_err()
    );
    assert_eq!(
        store
            .stop_browser_handoff(&f.owner, c.id, Stop::Revoke)
            .await
            .unwrap(),
        "reconciliation"
    );
    assert_eq!(f.state().await, "needs_reconciliation");
    assert!(
        store
            .reconcile_browser_handoff(&f.owner, c.id, c.task_revision, Uuid::new_v4())
            .await
            .is_err()
    );
    assert!(store.claim_live().await.unwrap().is_none());
    assert!(resume().await.is_err());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_or_canceled_sign_in_cannot_leak_control(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let c = f.open().await;
    sqlx::query("UPDATE browser_handoffs SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(c.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        f.store
            .check_browser_control(&f.reviewer, c.id)
            .await
            .is_err()
    );
    assert!(
        f.store
            .begin_browser_submission(&f.reviewer, c.id, &f.proof(&c, "submit"))
            .await
            .is_err()
    );
    assert_eq!(
        f.store
            .stop_browser_handoff(&f.owner, c.id, Stop::Revoke)
            .await
            .unwrap(),
        "expired"
    );
    assert_eq!(f.state().await, "waiting");
    let mut next = f.request.clone();
    next.id = Uuid::new_v4();
    f.store
        .create_browser_handoff(&f.owner, next.clone())
        .await
        .unwrap();
    f.store
        .cancel(&f.owner, c.task_id, c.task_revision)
        .await
        .unwrap();
    assert!(
        f.store
            .take_over_browser_handoff(&f.reviewer, next.id)
            .await
            .is_err()
    );
    assert_eq!(f.state().await, "canceled");
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn changed_appointment_cannot_resurrect_control_or_reuse_old_evidence(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let store = &f.store;
    let older = f.report().await;
    let c = f.open().await;
    store
        .begin_browser_submission(&f.reviewer, c.id, &f.proof(&c, "submit"))
        .await
        .unwrap();
    for role in ["member", "reviewer"] {
        store
            .add_membership(&f.owner, f.reviewer.id(), f.team, role)
            .await
            .unwrap();
        assert!(
            store
                .check_browser_control(&f.reviewer, c.id)
                .await
                .is_err()
        );
    }
    assert!(
        store
            .resume_browser_handoff(
                &f.reviewer,
                c.id,
                c.task_revision,
                &c.grant_digest,
                ORIGIN,
                &f.proof(&c, "verified-return")
            )
            .await
            .is_err()
    );
    assert_eq!(
        store
            .stop_browser_handoff(&f.owner, c.id, Stop::Revoke)
            .await
            .unwrap(),
        "reconciliation"
    );
    let publish = |id| store.publish_artifact(&f.owner, id, crate::PublishAudience::Team);
    let reconcile = |id| store.reconcile_browser_handoff(&f.owner, c.id, c.task_revision, id);
    publish(older.id).await.unwrap();
    assert!(reconcile(older.id).await.is_err());
    let expired = f.report().await;
    publish(expired.id).await.unwrap();
    sqlx::query("UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(expired.id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(reconcile(expired.id).await.is_err());
    let check = f.report().await;
    assert!(reconcile(check.id).await.is_err());
    publish(check.id).await.unwrap();
    assert!(reconcile(check.artifact_id).await.is_err());
    assert_eq!(f.state().await, "needs_reconciliation");
    reconcile(check.id).await.unwrap();
    assert!(reconcile(check.id).await.is_err());
    assert_eq!(f.state().await, "waiting");
    assert!(store.claim_live().await.unwrap().is_none());
}
