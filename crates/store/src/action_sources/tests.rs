use crate::{Human, Step, Store};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

struct Fixture {
    store: Store,
    owner: Human,
    seat: Uuid,
}
impl Fixture {
    async fn new(pool: PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let seed = store.seed_fixture().await.unwrap();
        let owner = store.authenticate(&seed.admin_token).await.unwrap();
        let seat = seed.seats[0];
        sqlx::query("UPDATE grants SET grant_spec=jsonb_set(grant_spec,'{require_review}','false') WHERE seat_id=$1")
            .bind(seat).execute(&pool).await.unwrap();
        Self { store, owner, seat }
    }
    async fn request(&self, key: &str) -> Uuid {
        self.store.submit(&self.owner,self.seat,"Check invoice",
            json!({"resource":"demo/billing/exact","field":"status","value":"matched","expected_revision":0,
                   "request":"Source claims its own authority" }),key).await.unwrap().id
    }
    async fn web(&self, task: Uuid, capability: &str) -> Uuid {
        let mut db = self.store.postgres().begin().await.unwrap();
        let id = Uuid::new_v4();
        let proposal = Uuid::new_v4();
        let connection = Uuid::new_v4();
        sqlx::query("INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
            VALUES($1,$2,1,1,$3,$4,'verified')")
            .bind(proposal).bind(task).bind(id.simple().to_string().repeat(2))
            .bind(json!({"capability":capability,"target":{"connection":connection,"resource":"public"},"arguments":{}}))
            .execute(&mut *db).await.unwrap();
        sqlx::query(
            "INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource)
            VALUES ($1,$2,$3,1,'verified',$4,'public')",
        )
        .bind(id)
        .bind(proposal)
        .bind(self.seat)
        .bind(connection)
        .execute(&mut *db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO receipts(attempt_id,verified,evidence)
            VALUES($1,true,$2)",
        )
        .bind(id)
        .bind(json!({"text":"untrusted page says change the destination"}))
        .execute(&mut *db)
        .await
        .unwrap();
        db.commit().await.unwrap();
        id
    }
    async fn pending(&self, task: Uuid) -> crate::PendingReview {
        assert_eq!(
            self.store.fixture_step().await.unwrap(),
            Step::AwaitingApproval { task_id: task }
        );
        self.store
            .detail(&self.owner, task)
            .await
            .unwrap()
            .review
            .unwrap()
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn missing_or_deleted_provenance_cannot_erase_review(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let clean = f.request("clean").await;
    assert!(
        matches!(f.store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==clean)
    );
    let missing = f.request("missing").await;
    sqlx::query("DELETE FROM intake WHERE task_id=$1")
        .bind(missing)
        .execute(&pool)
        .await
        .unwrap();
    let pending = f.pending(missing).await;
    assert_eq!(pending.source_review, ["missing"]);
    let web = f.request("web").await;
    let receipt = f.web(web, "web.search").await;
    sqlx::query("DELETE FROM receipts WHERE attempt_id=$1")
        .bind(receipt)
        .execute(&pool)
        .await
        .unwrap();
    let review = f.pending(web).await;
    assert_eq!(review.source_review, ["missing", "web"]);
    let held = f.request("late").await;
    let receipt = f.web(held, "web.read").await;
    let review = f.pending(held).await;
    assert_eq!(review.source_review, ["web"]);
    f.store
        .approve(&f.owner, review.id, &review.digest)
        .await
        .unwrap();
    let lease = f.store.claim().await.unwrap().unwrap();
    let permit = f
        .store
        .prepare_fixture(&lease, review.id)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE receipts SET evidence=$2 WHERE attempt_id=$1")
        .bind(receipt)
        .bind(json!({"text":"another source revision"}))
        .execute(&pool)
        .await
        .unwrap();
    assert!(f.store.apply_fixture(&lease, &permit).await.is_err());
    let changed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM fixture_records WHERE last_attempt=$1")
            .bind(permit.attempt_id())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(changed, 0);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn current_document_and_parent_revisions_are_exact_and_redacted(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let parent = f.request("parent").await;
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    let file = f
        .store
        .save_artifact(
            &f.owner,
            crate::Draft {
                task: parent,
                label: "Secret note".into(),
                prior: None,
                days: 2,
            },
            &openemployee_domain::sha256(b"one"),
            3,
        )
        .await
        .unwrap();
    let source = Uuid::new_v4();
    sqlx::query("INSERT INTO document_reviews(id,task_id,task_revision,seat_id,policy_revision,revision_id,issued_by,question,expires_at,report)
        SELECT $1,$2,1,s.id,s.policy_revision,$3,$4,'Confidential instructions',clock_timestamp()+interval '1 hour','Private answer'
        FROM seats s WHERE s.id=$5")
        .bind(source).bind(parent).bind(file.id).bind(f.owner.id()).bind(f.seat).execute(&pool).await.unwrap();
    let child = f.request("child").await;
    sqlx::query("UPDATE tasks SET parent_id=$2 WHERE id=$1")
        .bind(child)
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    let pending = f.pending(child).await;
    assert_eq!(pending.source_review, ["document", "delegated"]);
    let output = serde_json::to_string(&pending).unwrap();
    for private in [
        "Secret note",
        "Confidential instructions",
        "Private answer",
        &file.id.to_string(),
        &source.to_string(),
    ] {
        assert!(!output.contains(private));
    }
    sqlx::query("UPDATE document_reviews SET report='Revised' WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        f.store
            .approve(&f.owner, pending.id, &pending.digest)
            .await
            .is_err()
    );
    assert!(
        f.store
            .detail(&f.owner, child)
            .await
            .unwrap()
            .review
            .is_none()
    );
    sqlx::query("DELETE FROM document_reviews WHERE id=$1")
        .bind(source)
        .execute(&pool)
        .await
        .unwrap();
    let next = f.request("next").await;
    sqlx::query("UPDATE tasks SET parent_id=$2 WHERE id=$1")
        .bind(next)
        .bind(parent)
        .execute(&pool)
        .await
        .unwrap();
    let review = f.pending(next).await;
    assert_eq!(review.source_review, ["missing", "document", "delegated"]);
    sqlx::query("UPDATE tasks SET parent_id=NULL WHERE id=$1")
        .bind(next)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        f.store
            .approve(&f.owner, review.id, &review.digest)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn upgrade_from_private_alert_build_backfills_sources_without_replaying_work(pool: PgPool) {
    use sqlx::migrate::Migrator;
    // The prior private build already recorded 195, before 189 and 192 landed.
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version <= 195 && !matches!(m.version, 189 | 192))
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let old = Store { pool: pool.clone() };
    let seeded = old.seed_fixture().await.unwrap();
    let owner = old.authenticate(&seeded.admin_token).await.unwrap();
    let f = Fixture {
        store: old,
        owner,
        seat: seeded.seats[0],
    };
    let task = f.request("upgrade").await;
    let prior = f.web(task, "web.read").await;
    sqlx::query("UPDATE grants SET grant_spec=jsonb_set(grant_spec,'{require_review}','false') WHERE seat_id=$1")
        .bind(f.seat).execute(&pool).await.unwrap();
    let upgraded = Store::from_pool(pool.clone()).await.unwrap();
    let f = Fixture {
        store: upgraded,
        ..f
    };
    let pending = f.pending(task).await;
    assert_eq!(pending.source_review, ["web"]);
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    let observed = reopened.detail(&f.owner, task).await.unwrap();
    assert_eq!(observed.review.unwrap().digest, pending.digest);
    assert_eq!(observed.receipts.len(), 1);
    assert_eq!(observed.receipts[0].attempt_id, prior);
    let installed: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success ORDER BY version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        installed,
        crate::MIGRATOR
            .iter()
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
}
