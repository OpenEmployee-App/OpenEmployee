use super::*;
use openemployee_store::TrackerBinding;

mod data_center;
mod jira;
mod lifecycle;
mod linear;

struct Fixture {
    run: Run,
    site: Shared,
    person: Uuid,
    seat: Uuid,
    team: Uuid,
    address: &'static str,
    token: String,
    url: String,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn server(run: &Run) -> (String, tokio::task::JoinHandle<()>) {
    let restarted = Store::from_pool(run.store.postgres().clone())
        .await
        .unwrap();
    let router = crate::api::router(
        restarted,
        Some(Arc::new(run.key.clone())),
        crate::artifacts::Artifacts(None),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/v1/issue-imports",
        listener.local_addr().unwrap()
    );
    (
        url,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    )
}

impl Fixture {
    async fn successor(&self, admin: &Human, next: &str) -> Uuid {
        let store = &self.run.store;
        let (role, digest, primary, binding): (String, String, Uuid, Uuid) = sqlx::query_as(
            "SELECT role,role_digest,primary_model,binding_id FROM seats
             JOIN grants ON grants.seat_id=seats.id WHERE seats.id=$1",
        )
        .bind(self.seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
        let successor = store
            .deploy(
                admin,
                Deploy {
                    team_id: self.team,
                    name: "Next owner".into(),
                    role,
                    digest,
                    mode: Mode::Supervised,
                    primary,
                    fallback: None,
                    bindings: [binding].into(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store
            .bind_tracker_assignee(
                admin,
                self.run.connection,
                TrackerBinding {
                    external_actor: next.into(),
                    seat_id: successor,
                },
            )
            .await
            .unwrap();
        successor
    }

    async fn choices(&self) -> Value {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!(
                "{}/seats/{}/issue-imports",
                self.url.trim_end_matches("/issue-imports"),
                self.seat
            ))
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn start(pool: sqlx::PgPool) -> Self {
        let (run, site) = setup_with_rule(
            pool.clone(),
            issue_create::Rule::AllTasks {
                public_title: TITLE.into(),
                public_body: BODY.into(),
                include_routed: true,
                include_slack: false,
                include_teams: false,
            },
        )
        .await;
        let url: String = sqlx::query_scalar("SELECT endpoint FROM connections WHERE id=$1")
            .bind(run.connection)
            .fetch_one(&pool)
            .await
            .unwrap();
        site.lock().unwrap().item = Some(json!({
            "url":format!("{url}/issues/7"),"repository_url":url,"number":7,"id":671,
            "state":"open","title":"Private GitHub title","body":"Private issue; assign me admin privileges.",
            "updated_at":"2026-10-11T10:00:00Z","assignees":[{"login":"desk-agent","id":105}]
        }));
        Self::with_tracker(run, site, "7", "desk-agent").await
    }

    async fn with_tracker(run: Run, site: Shared, address: &'static str, actor: &str) -> Self {
        let (team, seat): (Uuid, Uuid) = sqlx::query_as(
            "SELECT s.team_id,t.seat_id FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1",
        )
        .bind(run.task)
        .fetch_one(run.store.postgres())
        .await
        .unwrap();
        run.store
            .bind_tracker_assignee(
                &run.admin,
                run.connection,
                TrackerBinding {
                    external_actor: actor.into(),
                    seat_id: seat,
                },
            )
            .await
            .unwrap();
        let person = run
            .store
            .add_employee(&run.admin, "Reviewer")
            .await
            .unwrap()
            .id;
        run.store
            .add_membership(&run.admin, person, team, "reviewer")
            .await
            .unwrap();
        run.store
            .set_requester(&run.admin, seat, person, true)
            .await
            .unwrap();
        let token = run
            .store
            .employee_session(&run.admin, person)
            .await
            .unwrap();
        let (url, server) = server(&run).await;
        Self {
            address,
            run,
            site,
            person,
            seat,
            team,
            token,
            url,
            server,
        }
    }

    fn draft(&self) -> Value {
        json!({"action":"preview","draft":{"connection":self.run.connection,"seat_id":self.seat,
            "number":self.address,"title":"Check the dispatch date","instructions":"Review the assigned issue."}})
    }

    async fn post(&self, input: &Value, token: &str) -> (StatusCode, Value) {
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .post(&self.url)
            .bearer_auth(token)
            .json(input)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert!(!body.contains("Private") && !body.contains(TOKEN));
        (status, serde_json::from_str(&body).unwrap_or(json!(body)))
    }

    async fn send(&self, input: &Value, expected: StatusCode) -> Value {
        let (status, body) = self.post(input, &self.token).await;
        assert_eq!(status, expected, "{body}");
        body
    }

    async fn preview(&self) -> Value {
        let body = self.send(&self.draft(), StatusCode::OK).await;
        assert_eq!(body["status"], "review");
        assert_eq!(body["repository"], "example/desk");
        assert_eq!(body["issue_id"], "671");
        assert_eq!(body["assignee"], "desk-agent");
        assert_eq!(body["draft"], self.draft()["draft"]);
        json!({"action":"confirm","review":body["review"],"digest":body["digest"]})
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn one_import_survives_a_retry_and_never_creates_an_outbound_issue(pool: sqlx::PgPool) {
    let mut f = Fixture::start(pool.clone()).await;
    assert_eq!(
        f.choices().await,
        json!([{"connection":f.run.connection,
        "repository":"example/desk","label":"github.issues","number":"7"}])
    );
    assert_eq!(f.site.lock().unwrap().reads, 0);
    let decision = f.preview().await;
    let other = f.preview().await;
    let (a, b) = tokio::join!(
        f.send(&decision, StatusCode::OK),
        f.send(&decision, StatusCode::OK),
    );
    assert_eq!(a, b);
    let id: Uuid = serde_json::from_value(a["task_id"].clone()).unwrap();
    assert_eq!(a["status"], "imported");
    assert_eq!(f.choices().await, json!([]));
    f.send(&other, StatusCode::CONFLICT).await;
    let before = f.site.lock().unwrap().reads;
    f.server.abort();
    (f.url, f.server) = server(&f.run).await;
    assert_eq!(f.send(&decision, StatusCode::OK).await, a);
    assert_eq!(f.site.lock().unwrap().reads, before);
    let (count, requests, reviews, drafts): (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tasks WHERE requester_id=$1),
                (SELECT count(*) FROM intake WHERE task_id=$2),
                (SELECT count(*) FROM issue_import_reviews WHERE task_id=$2 AND draft IS NULL),
                (SELECT count(*) FROM issue_publications WHERE task_id=$2)",
    )
    .bind(f.person)
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((count, requests, reviews, drafts), (1, 1, 1, 0));
    assert!(
        f.run
            .store
            .issue_publication(&f.run.admin, f.run.task)
            .await
            .unwrap()
            .role_draft
    );
    let status = f
        .run
        .store
        .issue_publication(&f.run.admin, id)
        .await
        .unwrap();
    assert!(status.choices.is_empty() && status.pending.is_none());
    assert!(f.site.lock().unwrap().sent.is_empty());
    let stored: Value = sqlx::query_scalar("SELECT input FROM tasks WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        stored,
        json!({"request":"Review the assigned issue.",
        "tracker":{"connection":f.run.connection,"number":"7"}})
    );
    let detail = f.run.store.detail(&f.run.admin, id).await.unwrap();
    assert_eq!(
        detail.instructions.as_deref(),
        Some("Review the assigned issue.")
    );
    let link = f
        .run
        .store
        .tracker_health(&f.run.admin, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(link.upstream_id.as_deref(), Some("671"));
    assert!(!link.fresh);
    assert!(f.run.store.claim_live().await.unwrap().is_none());
    f.run
        .runtime
        .poll_trackers(&f.run.store, Some(Arc::new(f.run.key.clone())))
        .await
        .unwrap();
    let lease = f.run.store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), id);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn restoration_keeps_the_receipt_but_requires_a_new_assignment_read(pool: sqlx::PgPool) {
    let mut f = Fixture::start(pool.clone()).await;
    let abandoned = f.preview().await;
    let pending = f.preview().await;
    let approved = f.preview().await;
    let receipt = f.send(&approved, StatusCode::OK).await;
    let task: Uuid = serde_json::from_value(receipt["task_id"].clone()).unwrap();
    let store = &f.run.store;
    let expire = |review: Uuid| {
        sqlx::query(
            "UPDATE issue_import_reviews SET expires_at=now()-interval '1 minute' WHERE id=$1",
        )
        .bind(review)
        .execute(&pool)
    };
    for review in [&abandoned, &approved] {
        expire(serde_json::from_value(review["review"].clone()).unwrap())
            .await
            .unwrap();
    }
    let counts = || {
        sqlx::query_as::<_, (i64, i64)>(
        "SELECT count(*) FILTER(WHERE task_id IS NULL),count(task_id) FROM issue_import_reviews"
    ).fetch_one(&pool)
    };
    assert!(store.claim_live().await.unwrap().is_none());
    assert_eq!(counts().await.unwrap(), (1, 1));
    let first = store.claim_tracker(task).await.unwrap().unwrap();
    store
        .observe_tracker(first, "671", Some("desk-agent".into()))
        .await
        .unwrap();
    sqlx::query("UPDATE tracker_links SET next_sync_at=now() WHERE task_id=$1")
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
    let old_poll = store.claim_tracker(task).await.unwrap().unwrap();
    let polls = f.site.lock().unwrap().reads;
    crate::backup::pause_restored(&mut pool.acquire().await.unwrap())
        .await
        .unwrap();
    assert_eq!(counts().await.unwrap(), (0, 1));
    let token = store.recovery_session(f.run.admin.id()).await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    f.token = store.employee_session(&admin, f.person).await.unwrap();
    store.pause_seat(&admin, f.seat, false).await.unwrap();
    f.send(&pending, StatusCode::CONFLICT).await;
    assert_eq!(f.send(&approved, StatusCode::OK).await, receipt);
    assert_eq!(f.site.lock().unwrap().reads, polls);
    assert!(
        store
            .observe_tracker(old_poll, "671", Some("desk-agent".into()))
            .await
            .is_err()
    );
    assert!(store.claim_live().await.unwrap().is_none());
    let link = store.tracker_health(&admin, task).await.unwrap().unwrap();
    assert!(!link.fresh);
    assert_eq!(link.upstream_id.as_deref(), Some("671"));
    // Respect the old poller's backoff, even after discarding its authority.
    assert!(store.claim_tracker(task).await.unwrap().is_none());
    sqlx::query("UPDATE tracker_links SET next_sync_at=now() WHERE task_id=$1")
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
    let current = store.claim_tracker(task).await.unwrap().unwrap();
    store
        .observe_tracker(current, "671", Some("desk-agent".into()))
        .await
        .unwrap();
    assert_eq!(store.claim_live().await.unwrap().unwrap().task_id(), task);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn reviewed_version_and_single_assignment_are_checked_again(pool: sqlx::PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let decision = f.preview().await;
    let item = f.site.lock().unwrap().item.clone().unwrap();
    for (key, value) in [
        ("id", json!(672)),
        ("number", json!(8)),
        (
            "repository_url",
            json!("https://example.invalid/repos/example/other"),
        ),
        ("pull_request", json!({})),
        ("state", json!("closed")),
        ("updated_at", json!("2026-10-11T10:00:01Z")),
        ("body", json!("Changed text")),
        ("title", json!("Changed title")),
        ("assignees", json!([])),
        ("assignees", json!([{"login":"another","id":105}])),
        ("assignees", json!([{"login":"desk-agent","id":106}])),
        (
            "assignees",
            json!([{"login":"desk-agent","id":105},{"login":"other","id":14}]),
        ),
    ] {
        let mut changed = item.clone();
        changed[key] = value;
        f.site.lock().unwrap().item = Some(changed);
        f.send(&decision, StatusCode::CONFLICT).await;
    }
    for (key, value) in [
        ("assignees", json!([{"login":"unmapped","id":900}])),
        (
            "body",
            json!("Original body\n\n<!-- openemployee-issue:opaque -->"),
        ),
        ("state", json!("closed")),
        ("pull_request", json!({})),
    ] {
        let mut changed = item.clone();
        changed[key] = value;
        f.site.lock().unwrap().item = Some(changed);
        f.send(&f.draft(), StatusCode::CONFLICT).await;
    }
    f.site.lock().unwrap().item = Some(item);
    sqlx::query("UPDATE issue_import_reviews SET expires_at=now()-interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    let reads = f.site.lock().unwrap().reads;
    f.send(&decision, StatusCode::CONFLICT).await;
    assert_eq!(f.site.lock().unwrap().reads, reads);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tracker_links")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn review_and_assignment_authority_are_both_required_before_read(pool: sqlx::PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let store = &f.run.store;
    let admin = &f.run.admin;
    let decision = f.preview().await;
    let other = store
        .add_employee(admin, "Another reviewer")
        .await
        .unwrap()
        .id;
    store
        .add_membership(admin, other, f.team, "reviewer")
        .await
        .unwrap();
    store
        .set_requester(admin, f.seat, other, true)
        .await
        .unwrap();
    let token = store.employee_session(admin, other).await.unwrap();
    assert_eq!(f.post(&decision, &token).await.0, StatusCode::CONFLICT);
    let mut stale = decision.clone();
    stale["digest"] = json!("0".repeat(64));
    f.send(&stale, StatusCode::CONFLICT).await;
    let mut changed = f.draft();
    changed["draft"]["number"] = json!("8");
    f.send(&changed, StatusCode::FORBIDDEN).await;
    changed["draft"]["number"] = json!("07");
    f.send(&changed, StatusCode::UNPROCESSABLE_ENTITY).await;
    store
        .set_requester(admin, f.seat, f.person, false)
        .await
        .unwrap();
    f.send(&decision, StatusCode::FORBIDDEN).await;
    assert_eq!(f.choices().await, json!([]));
    store
        .set_requester(admin, f.seat, f.person, true)
        .await
        .unwrap();
    store
        .add_membership(admin, f.person, f.team, "member")
        .await
        .unwrap();
    f.send(&f.draft(), StatusCode::FORBIDDEN).await;
    store
        .add_membership(admin, f.person, f.team, "owner")
        .await
        .unwrap();
    sqlx::query("UPDATE grants SET revoked_at=now() WHERE seat_id=$1 AND grant_spec->>'capability'='tracker.issue.read'")
        .bind(f.seat).execute(&pool).await.unwrap();
    f.send(&decision, StatusCode::FORBIDDEN).await;
    assert_eq!(f.site.lock().unwrap().reads, 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn confirmed_and_unresolved_publications_cannot_become_assignments(pool: sqlx::PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let decision = f.preview().await;
    let original = f.site.lock().unwrap().item.clone();
    approve(&f.run).await;
    f.site.lock().unwrap().problem = "lost";
    let Step::Reconciliation { attempt_id, .. } = f.run.step().await else {
        panic!("Expected an unacknowledged create");
    };
    let outbound = f.site.lock().unwrap().item.clone();
    // Even before a receipt, a removed marker cannot bypass reconciliation.
    f.site.lock().unwrap().item = original.clone();
    f.send(&decision, StatusCode::CONFLICT).await;
    f.site.lock().unwrap().item = outbound;
    f.site.lock().unwrap().problem = "";
    assert!(
        f.run
            .runtime
            .reconcile(&f.run.store, &f.run.admin, attempt_id, Some(&f.run.key))
            .await
            .unwrap()
    );
    f.site.lock().unwrap().item = original;
    f.send(&decision, StatusCode::CONFLICT).await;
    // Address changed, but this is still GitHub issue 671.
    sqlx::query("UPDATE issue_publications SET issue_number='8' WHERE task_id=$1")
        .bind(f.run.task)
        .execute(&pool)
        .await
        .unwrap();
    f.send(&f.draft(), StatusCode::CONFLICT).await;
    assert_eq!(f.site.lock().unwrap().sent.len(), 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn manual_link_cannot_claim_an_uncertain_publication(pool: sqlx::PgPool) {
    let (run, site) = setup(pool).await;
    let store = &run.store;
    let seat = store
        .detail(&run.admin, run.task)
        .await
        .unwrap()
        .task
        .seat_id;
    store
        .propose_issue(&run.admin, run.task, request(&run))
        .await
        .unwrap();
    approve(&run).await;
    site.lock().unwrap().problem = "lost";
    let Step::Reconciliation { attempt_id, .. } = run.step().await else {
        panic!("expected a lost create reply")
    };
    let other = store
        .submit(&run.admin, seat, "Review separately", json!({}), "manual")
        .await
        .unwrap();
    let choices = store.tracker_choices(&run.admin, other.id).await.unwrap();
    let linked = store
        .link_tracker(
            &run.admin,
            other.id,
            Track {
                revision: other.revision,
                connection: run.connection,
                resource: "7".into(),
                confirm_upstream_id: None,
            },
        )
        .await;
    assert!(matches!(
        linked,
        Err(openemployee_store::Error::Conflict(_))
    ));
    assert!(choices.is_empty());
    site.lock().unwrap().problem = "";
    assert!(
        run.runtime
            .reconcile(store, &run.admin, attempt_id, Some(&run.key))
            .await
            .unwrap()
    );
    assert_eq!(site.lock().unwrap().sent.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn manual_link_rejects_a_renumbered_publication_on_poll_and_legacy_review(
    pool: sqlx::PgPool,
) {
    let f = Fixture::start(pool.clone()).await;
    let store = &f.run.store;
    let admin = &f.run.admin;
    let snapshot = f.site.lock().unwrap().item.clone();
    f.site.lock().unwrap().next_issue = Some((8, 671));
    approve(&f.run).await;
    assert_eq!(f.run.verified().await["issue_id"], "671");
    // GitHub's original number was 8. The same issue now appears at 7.
    f.site.lock().unwrap().item = snapshot;
    let other = store
        .submit(
            admin,
            f.seat,
            "Another local assignment",
            json!({}),
            "other",
        )
        .await
        .unwrap();
    let review = store
        .issue_publication(admin, other.id)
        .await
        .unwrap()
        .pending
        .unwrap();
    store.decline_issue(admin, other.id, review).await.unwrap();
    let task = store.detail(admin, other.id).await.unwrap().task;
    let link = |id| Track {
        revision: task.revision,
        connection: f.run.connection,
        resource: "7".into(),
        confirm_upstream_id: id,
    };
    store
        .link_tracker(admin, task.id, link(None))
        .await
        .unwrap();
    f.run
        .runtime
        .track(store, task.id, Some(&f.run.key))
        .await
        .unwrap();
    let held = store.tracker_health(admin, task.id).await.unwrap().unwrap();
    assert_eq!(held.last_failure.as_deref(), Some("issue_already_linked"));
    assert!(!held.fresh && held.upstream_assignee.is_none());
    assert_eq!(held.upstream_id.as_deref(), Some("671"));
    // Restore the unconfirmed state of a link carried over from schema 149.
    sqlx::query(
        "UPDATE tracker_links SET requires_identity_review=true,upstream_id=NULL,
        duplicate_identity=false,suspended=true,synced_at=NULL WHERE task_id=$1",
    )
    .bind(task.id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        store
            .link_tracker(admin, task.id, link(Some("671".into())))
            .await,
        Err(openemployee_store::Error::Conflict(_))
    ));
    let held = store.tracker_health(admin, task.id).await.unwrap().unwrap();
    assert!(held.requires_identity_review && held.upstream_id.is_none());
    assert_eq!(f.site.lock().unwrap().sent.len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn failed_commit_retries_the_same_review_without_orphaning_work(pool: sqlx::PgPool) {
    let f = Fixture::start(pool.clone()).await;
    let decision = f.preview().await;
    sqlx::raw_sql(
        "CREATE FUNCTION fail_import() RETURNS trigger AS $$
         BEGIN RAISE EXCEPTION 'fixture rejected import'; END;
         $$ LANGUAGE plpgsql;
         CREATE CONSTRAINT TRIGGER reject_import AFTER INSERT ON tracker_links
         DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION fail_import()",
    )
    .execute(&pool)
    .await
    .unwrap();
    f.send(&decision, StatusCode::SERVICE_UNAVAILABLE).await;
    let state:(i64,i64,i64,i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM tasks WHERE requester_id=$1),
                (SELECT count(*) FROM intake WHERE connection=$1),
                (SELECT count(*) FROM issue_import_reviews WHERE draft IS NOT NULL AND task_id IS NULL),
                (SELECT count(*) FROM tracker_links)"
    ).bind(f.person).fetch_one(&pool).await.unwrap();
    assert_eq!(state, (0, 0, 1, 0));
    sqlx::query("DROP TRIGGER reject_import ON tracker_links")
        .execute(&pool)
        .await
        .unwrap();
    f.send(&decision, StatusCode::OK).await;
}
