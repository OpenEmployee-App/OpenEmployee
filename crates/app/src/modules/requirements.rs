use super::*;
use openemployee_domain::{RolePack, ToolModule, sha256};
use openemployee_store::{Human, RequireTransform, RolePin, Step};

struct Fixture {
    store: Store,
    admin: Human,
    reviewer: Human,
    team: Uuid,
    seat: Uuid,
    task: Uuid,
    release: ModuleRelease,
    sha: String,
    token: String,
    root: std::path::PathBuf,
}

impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seeded = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&seeded.admin_token).await.unwrap();
        let seat = seeded.seats[0];
        let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        let user = store.add_employee(&admin, "Review lead").await.unwrap().id;
        store
            .add_membership(&admin, user, team, "reviewer")
            .await
            .unwrap();
        let token = store.employee_session(&admin, user).await.unwrap();
        let reviewer = store.authenticate(&token).await.unwrap();
        let task = store
            .submit(
                &admin,
                seat,
                "Review invoice",
                change("amount"),
                "invoice-review",
            )
            .await
            .unwrap()
            .id;
        let root = std::env::temp_dir().join(format!("oe-requirement-{}", Uuid::new_v4()));
        let mut f = Self {
            store,
            admin,
            reviewer,
            team,
            seat,
            task,
            token,
            root,
            sha: String::new(),
            release: ModuleRelease {
                role: "billing".into(),
                role_digest: String::new(),
                name: "quantity".into(),
            },
        };
        f.pin_version(1).await;
        f
    }

    async fn pin_version(&mut self, delta: i64) {
        let mut role: RolePack =
            serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
        let current = self
            .store
            .transform_requirements(&self.admin, self.task)
            .await
            .unwrap();
        let bytes = wat::parse_str(format!(
            r#"(module (func (export "transform") (param i64) (result i64) local.get 0 i64.const {delta} i64.add))"#
        )).unwrap();
        self.sha = sha256(&bytes);
        role.capabilities.push("compute.transform".into());
        role.tool_modules.push(ToolModule {
            name: "quantity".into(),
            sha256: self.sha.clone(),
            input: TransformKind::Integer,
            capabilities: vec!["compute.transform".into()],
        });
        self.release.role_digest = self.store.publish_role(&self.admin, role).await.unwrap();
        let files = Artifacts(Some(Arc::new(BlobStore::open(&self.root).unwrap())));
        let token = self.store.recovery_session(self.admin.id()).await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("authorization", format!("Bearer {token}").parse().unwrap());
        let (_, staged) = stage(
            State(self.store.clone()),
            Extension(files.clone()),
            headers.clone(),
            Query(self.release.clone()),
            Bytes::from(bytes),
        )
        .await
        .ok()
        .unwrap();
        if !staged.approved {
            approve(
                State(self.store.clone()),
                Extension(files),
                headers,
                Json(Approve {
                    release: self.release.clone(),
                    expected_sha256: self.sha.clone(),
                    checks: vec![TransformCheck {
                        input: TransformInput::Integer(4),
                        expected: 4 + delta,
                    }],
                }),
            )
            .await
            .ok()
            .unwrap();
        }
        self.store
            .pin_role(
                &self.admin,
                self.seat,
                RolePin {
                    expected_digest: current.role_digest,
                    digest: self.release.role_digest.clone(),
                },
            )
            .await
            .unwrap();
    }

    async fn input(&self) -> RequireTransform {
        let view = self
            .store
            .transform_requirements(&self.admin, self.task)
            .await
            .unwrap();
        RequireTransform {
            seat_id: self.seat,
            revision: view.revision,
            policy_revision: view.policy_revision,
            company_revision: view.company_revision,
            role_digest: view.role_digest,
            name: self.release.name.clone(),
            sha256: self.sha.clone(),
            replaces: view.required.first().map(|r| r.id),
        }
    }

    async fn require(&self) -> Uuid {
        self.store
            .require_transform(&self.reviewer, self.task, self.input().await)
            .await
            .unwrap()
    }

    async fn blocked(&self, reason: &str) {
        let view = self
            .store
            .transform_requirements(&self.admin, self.task)
            .await
            .unwrap();
        assert_eq!(view.required[0].blocked_by.as_deref(), Some(reason));
        assert!(self.store.claim().await.unwrap().is_none());
    }
}

fn change(key: &str) -> Value {
    json!({"resource":format!("demo/billing/{key}"),"field":"status","value":"matched","expected_revision":0})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn revocation_blocks_new_dispatch_but_not_a_receipt_for_an_applied_effect(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool.clone()).await;
    let store = &f.store;
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: f.task }
    );
    let old = store
        .detail(&f.admin, f.task)
        .await
        .unwrap()
        .review
        .unwrap();
    f.require().await;
    assert!(store.approve(&f.admin, old.id, &old.digest).await.is_err());
    let restarted = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        restarted.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: f.task }
    );
    let review = store
        .detail(&f.admin, f.task)
        .await
        .unwrap()
        .review
        .unwrap();
    assert_ne!(review.digest, old.digest);
    store
        .approve(&f.admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = store.claim().await.unwrap().unwrap();
    assert!(
        store
            .require_transform(&f.admin, f.task, f.input().await)
            .await
            .is_err()
    );
    let permit = store
        .prepare_fixture(&lease, review.id)
        .await
        .unwrap()
        .unwrap();
    assert!(store.apply_fixture(&lease, &permit).await.unwrap());
    store.revoke_module(&f.admin, &f.release).await.unwrap();
    assert!(store.apply_fixture(&lease, &permit).await.is_err());
    assert!(
        matches!(store.finish_fixture(&lease,permit).await.unwrap(),Step::Verified{task_id,..} if task_id==f.task)
    );
    let done = store.detail(&f.admin, f.task).await.unwrap();
    assert_eq!(done.task.state, "done");
    assert_eq!(done.receipts.len(), 1);
    assert!(done.receipts[0].verified);
    tokio::fs::remove_dir_all(f.root).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn revoked_on_an_active_lease_cannot_prepare_a_write(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    f.require().await;
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: f.task }
    );
    let review = f
        .store
        .detail(&f.admin, f.task)
        .await
        .unwrap()
        .review
        .unwrap();
    f.store
        .approve(&f.admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = f.store.claim().await.unwrap().unwrap();
    f.store.revoke_module(&f.admin, &f.release).await.unwrap();
    assert!(f.store.prepare_fixture(&lease, review.id).await.is_err());
    f.store.hold(&lease, "module_revoked").await.unwrap();
    let attempts: i64 = sqlx::query_scalar("SELECT count(*) FROM attempts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 0);
    tokio::fs::remove_dir_all(f.root).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn restoring_pauses_dependent_work_until_a_fresh_local_review(pool: sqlx::PgPool) {
    let mut f = Fixture::new(pool.clone()).await;
    let id = f.require().await;
    let old = f.input().await;
    let mut connection = pool.acquire().await.unwrap();
    crate::backup::pause_restored(&mut connection)
        .await
        .unwrap();
    drop(connection);
    f.store = Store::from_pool(pool.clone()).await.unwrap();
    let token = f.store.recovery_session(f.admin.id()).await.unwrap();
    f.admin = f.store.authenticate(&token).await.unwrap();
    f.store.pause_seat(&f.admin, f.seat, false).await.unwrap();
    f.blocked("restored").await;
    assert!(
        f.store
            .require_transform(&f.reviewer, f.task, old)
            .await
            .is_err()
    );
    let fresh = f.input().await;
    assert_eq!(fresh.replaces, Some(id));
    let new = f
        .store
        .require_transform(&f.admin, f.task, fresh)
        .await
        .unwrap();
    assert_ne!(new, id);
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: f.task }
    );
    tokio::fs::remove_dir_all(f.root).await.unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn revision_and_authority_changes_require_explicit_replacement(pool: sqlx::PgPool) {
    let mut f = Fixture::new(pool.clone()).await;
    let addr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/tasks/{}/transform-requirements",
        addr.local_addr().unwrap(),
        f.task
    );
    let app = crate::api::router(f.store.clone(), None, Artifacts(None));
    let server = tokio::spawn(async move { axum::serve(addr, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = async || client.get(&url).bearer_auth(&f.token).send().await.unwrap();
    let input = f.input().await;
    let post = async |input: &RequireTransform| {
        client
            .post(&url)
            .bearer_auth(&f.token)
            .json(input)
            .send()
            .await
            .unwrap()
    };
    assert!(
        get().await.json::<Value>().await.unwrap()["required"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let mut bad = input.clone();
    bad.sha256 = "f".repeat(64);
    assert_eq!(post(&bad).await.status(), StatusCode::CONFLICT);
    let response = post(&input).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let id = response.json::<Value>().await.unwrap()["id"].clone();
    assert_eq!(
        get().await.json::<Value>().await.unwrap()["required"][0]["id"],
        id
    );
    assert_eq!(post(&input).await.status(), StatusCode::CONFLICT);
    f.store
        .add_membership(&f.admin, f.reviewer.id(), f.team, "member")
        .await
        .unwrap();
    assert_eq!(get().await.status(), StatusCode::NOT_FOUND);
    assert_eq!(post(&input).await.status(), StatusCode::NOT_FOUND);
    f.store
        .add_membership(&f.admin, f.reviewer.id(), f.team, "reviewer")
        .await
        .unwrap();
    f.blocked("reviewer_changed").await;
    server.abort();
    f.require().await;
    let old = f.input().await;
    f.store
        .revise(&f.admin, f.task, old.revision, "Revised", change("new"))
        .await
        .unwrap();
    f.blocked("task_changed").await;
    assert!(
        f.store
            .require_transform(&f.reviewer, f.task, old)
            .await
            .is_err()
    );
    f.require().await;
    let prior = f.input().await;
    f.pin_version(2).await;
    f.blocked("role_changed").await;
    assert!(
        f.store
            .require_transform(&f.reviewer, f.task, prior.clone())
            .await
            .is_err()
    );
    f.pin_version(1).await;
    f.blocked("policy_changed").await;
    assert!(
        f.store
            .require_transform(&f.reviewer, f.task, prior)
            .await
            .is_err()
    );
    f.require().await;
    let old = f.input().await;
    sqlx::query(
        "INSERT INTO company_control_versions (revision,rules,created_by) VALUES (1,'{}',$1)",
    )
    .bind(f.admin.id())
    .execute(&pool)
    .await
    .unwrap();
    f.blocked("policy_changed").await;
    assert!(
        f.store
            .require_transform(&f.reviewer, f.task, old)
            .await
            .is_err()
    );
    f.require().await;
    f.store.revoke_module(&f.admin, &f.release).await.unwrap();
    f.blocked("revoked").await;
    let other = f
        .store
        .submit(
            &f.admin,
            f.seat,
            "Unrelated",
            change("unrelated"),
            "unrelated",
        )
        .await
        .unwrap();
    assert_eq!(
        f.store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: other.id }
    );
    f.pin_version(2).await;
    f.require().await;
    assert_eq!(f.store.claim().await.unwrap().unwrap().task_id(), f.task);
    tokio::fs::remove_dir_all(f.root).await.unwrap();
}
