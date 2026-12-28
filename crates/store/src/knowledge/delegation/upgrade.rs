use super::*;

struct ReviewFixture {
    store: Store,
    admin: Human,
    seat: Uuid,
    worker: Uuid,
    source: Uuid,
    collection: Uuid,
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn replacing_a_private_review_does_not_reuse_or_refund_consent(pool: sqlx::PgPool) {
    let ReviewFixture {
        store,
        admin,
        seat,
        source,
        collection,
        ..
    } = before(pool.clone(), i64::MAX).await;
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO knowledge_identities(id,connection_id,principal_id,subject,secret,expires_at)
             VALUES(gen_random_uuid(),$1,$2,'reader','',now()+interval '1 day')",
    )
    .bind(source)
    .bind(admin.id())
    .execute(&pool)
    .await
    .unwrap();
    let grant = store
        .delegate_source(
            &admin,
            Delegate {
                id: Uuid::new_v4(),
                collection,
                seat,
                item: "19".into(),
                purpose: "Check dates".into(),
                duty: "review".into(),
                standing: false,
                expires_at: Utc::now() + chrono::Duration::hours(1),
            },
        )
        .await
        .unwrap();
    let input = json!({"personal_research":grant});
    let task = store
        .submit(&admin, seat, "Review", input.clone(), "private")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert_eq!(
        store.delegated_read(&lease).await.unwrap().unwrap().id,
        grant
    );
    assert!(matches!(store.plan_live(&lease).await, Err(Error::Denied)));
    assert!(matches!(
        store.prepare_live(&lease, Uuid::new_v4()).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store
            .revise(&admin, task.id, 1, "Change scope", input.clone())
            .await,
        Err(Error::Invalid(_))
    ));
    assert_eq!(
        store.delegated_read(&lease).await.unwrap().unwrap().id,
        grant
    );
    sqlx::query("UPDATE task_delegations SET report='fixture', source_revision='v1',recorded_at=now() WHERE task_id=$1")
        .bind(task.id).execute(&pool).await.unwrap();
    let note = crate::Correction {
        revision: 1,
        scope: crate::FeedbackScope::Task,
        note: "Review another item".into(),
    };
    assert!(matches!(
        store.correct(&admin, task.id, note).await,
        Err(Error::Conflict(_))
    ));
    assert!(store.personal_evidence(&admin, task.id).await.is_ok());
    let replacement = json!({"request":"Use team records", "period": "March"});
    let changed = store
        .revise(&admin, task.id, 1, "Team report", replacement.clone())
        .await
        .unwrap();
    assert_eq!(changed.revision, 2);
    assert!(store.delegated_read(&lease).await.is_err());
    assert!(store.personal_evidence(&admin, task.id).await.is_err());
    assert!(matches!(
        store.submit(&admin, seat, "Again", input, "again").await,
        Err(Error::Denied)
    ));
    let lease = store.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.input, replacement);
    assert!(store.delegated_read(&lease).await.unwrap().is_none());
    for invalid in [json!(Uuid::new_v4()), Value::Null] {
        assert!(matches!(
            store
                .revise(
                    &admin,
                    task.id,
                    2,
                    "Private",
                    json!({"personal_research":invalid})
                )
                .await,
            Err(Error::Invalid(_))
        ));
    }
    store.cancel(&admin, task.id, 2).await.unwrap();
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT t.state='canceled' AND t.input=$2 AND d.report IS NULL AND d.source_revision IS NULL
           AND d.expires_at<=clock_timestamp() AND d.revision=1 AND t.revision=3
         FROM task_delegations d JOIN tasks t ON t.id=d.task_id WHERE t.id=$1"
    ).bind(task.id).bind(replacement).fetch_one(&pool).await.unwrap());

    // Old servers accepted a replacement field without deriving a grant.
    let legacy = store
        .submit(&admin, seat, "Legacy", json!({}), "legacy")
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET revision=revision+1,input=$2 WHERE id=$1")
        .bind(legacy.id)
        .bind(json!({"personal_research":grant}))
        .execute(&pool)
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(matches!(
        store.delegated_read(&lease).await,
        Err(Error::Denied)
    ));
    assert!(matches!(store.plan_live(&lease).await, Err(Error::Denied)));
    store.hold(&lease, "access_unavailable").await.unwrap();
    assert!(matches!(
        store.retry_held(&admin, legacy.id, 2).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        store.detail(&admin, legacy.id).await.unwrap().task.state,
        "waiting"
    );
}

fn read_grant(worker: Uuid) -> CollectionGrant {
    CollectionGrant {
        principal_id: worker,
        can_delegate: false,
        can_publish: false,
        expires_at: None,
    }
}

async fn before(pool: sqlx::PgPool, version: i64) -> ReviewFixture {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < version)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let worker: Uuid =
        sqlx::query_scalar("UPDATE seats SET mode='supervised' WHERE id=$1 RETURNING principal_id")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
    let source = store
        .register_knowledge_source(
            &admin,
            NewSource {
                label: "Issues".into(),
                provider: "github.issues".into(),
                endpoint: "http://127.0.0.1:1".into(),
                index_credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let collection = store
        .select_source(
            &admin,
            source,
            SelectSource {
                label: "Cases".into(),
                external_id: "issues".into(),
                synchronized: false,
            },
        )
        .await
        .unwrap();
    sqlx::query("UPDATE knowledge_members SET can_delegate=true WHERE collection_id=$1")
        .bind(collection)
        .execute(&pool)
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, 1, worker, Some(read_grant(worker)))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO seat_research(seat_id,role_digest,revision,policy,owner_id)
        SELECT id,role_digest,1,$2,$3 FROM seats WHERE id=$1",
    )
    .bind(seat)
    .bind(json!({"duty":"review","collections":[collection]}))
    .bind(admin.id())
    .execute(&pool)
    .await
    .unwrap();
    ReviewFixture {
        store,
        admin,
        seat,
        worker,
        source,
        collection,
    }
}

// Upgrade with actual pre-141 rows, including an exception already invalidated
// by an earlier worker account change. No historical consent may be rebased.
#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn upgrade_preserves_only_current_personal_exceptions(pool: sqlx::PgPool) {
    let ReviewFixture {
        store,
        admin,
        seat,
        worker,
        source,
        collection,
    } = before(pool.clone(), 141).await;
    let bind = |id| {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO knowledge_identities
        (id,connection_id,principal_id,subject,secret,expires_at)
        VALUES(gen_random_uuid(),$1,$2,'fixture','',now()+interval '1 day') RETURNING id",
        )
        .bind(source)
        .bind(id)
        .fetch_one(&pool)
    };
    let personal = bind(admin.id()).await.unwrap();
    let issue = || {
        sqlx::query_scalar::<_,Uuid>("INSERT INTO knowledge_delegations
        (id,employee_id,identity_id,seat_id,collection_id,role_digest,duty,purpose,item,
         employee_binding,worker_binding,generation,policy_revision,standing,expires_at)
        SELECT gen_random_uuid(),h.principal_id,$1,s.id,c.id,s.role_digest,'review','Deadline','19',
            h.binding,w.binding,c.generation,s.policy_revision,true,now()+interval '1 hour'
        FROM knowledge_collections c JOIN knowledge_members h ON h.collection_id=c.id AND h.principal_id=$2
        JOIN seats s ON s.id=$3 JOIN knowledge_members w ON w.collection_id=c.id AND w.principal_id=s.principal_id
        WHERE c.id=$4 RETURNING id")
        .bind(personal).bind(admin.id()).bind(seat).bind(collection).fetch_one(&pool)
    };
    let active =
        || sqlx::query_scalar::<_, Uuid>("SELECT id FROM active_delegations").fetch_all(&pool);
    let stale = issue().await.unwrap();
    assert_eq!(active().await.unwrap(), vec![stale]);
    store
        .revoke_source_identity(&admin, bind(worker).await.unwrap())
        .await
        .unwrap();
    assert!(active().await.unwrap().is_empty());
    let valid = issue().await.unwrap();
    let withdrawn = issue().await.unwrap();
    store.revoke_delegation(&admin, withdrawn).await.unwrap();
    assert_eq!(active().await.unwrap(), vec![valid]);

    crate::MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(active().await.unwrap(), vec![valid]);
    store
        .revoke_source_identity(&admin, bind(worker).await.unwrap())
        .await
        .unwrap();
    assert_eq!(active().await.unwrap(), vec![valid]);
    store
        .set_collection_grant(&admin, collection, 2, worker, None)
        .await
        .unwrap();
    store
        .set_collection_grant(&admin, collection, 3, worker, Some(read_grant(worker)))
        .await
        .unwrap();
    assert!(active().await.unwrap().is_empty());
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable Postgres"]
async fn upgrade_ends_withdrawn_drafts_without_erasing_a_fresh_consent(pool: sqlx::PgPool) {
    let ReviewFixture {
        store,
        admin,
        seat,
        source,
        collection,
        ..
    } = before(pool.clone(), 162).await;
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(admin.id())
        .execute(&pool)
        .await
        .unwrap();
    let bind = || {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO knowledge_identities(id,connection_id,principal_id,subject,secret,expires_at)
             VALUES(gen_random_uuid(),$1,$2,'reader','',now()+interval '1 day') RETURNING id",
        )
        .bind(source)
        .bind(admin.id())
        .fetch_one(&pool)
    };
    let consent = || Delegate {
        id: Uuid::new_v4(),
        collection,
        seat,
        item: "19".into(),
        purpose: "Check dates".into(),
        duty: "review".into(),
        standing: false,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    let stage = async |label: &str| {
        let grant = store.delegate_source(&admin, consent()).await.unwrap();
        let task = store
            .submit(
                &admin,
                seat,
                "Review",
                json!({"personal_research":grant}),
                label,
            )
            .await
            .unwrap();
        sqlx::query("UPDATE task_delegations SET report='fixture', source_revision='v1',recorded_at=now() WHERE task_id=$1")
            .bind(task.id).execute(&pool).await.unwrap();
        (task.id, grant)
    };
    let prior = bind().await.unwrap();
    let (detached, _) = stage("detached").await;
    store.revoke_source_identity(&admin, prior).await.unwrap();
    let current = bind().await.unwrap();
    let (withdrawn, grant) = stage("withdrawn").await;
    // Schema 161 ended the grant itself on departure, but left the draft.
    sqlx::query("UPDATE knowledge_delegations SET revoked_at=now() WHERE id=$1")
        .bind(grant)
        .execute(&pool)
        .await
        .unwrap();
    let (fresh, _) = stage("authorized").await;
    let drafts = || {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT task_id FROM task_delegations WHERE report IS NOT NULL",
        )
        .fetch_all(&pool)
    };
    assert_eq!(drafts().await.unwrap().len(), 3);

    crate::MIGRATOR.run(&pool).await.unwrap();
    assert_eq!(drafts().await.unwrap(), vec![fresh]);
    assert!(store.personal_evidence(&admin, fresh).await.is_ok());
    for id in [withdrawn, detached] {
        assert!(store.personal_evidence(&admin, id).await.is_err());
        assert!(
            sqlx::query_scalar::<_, bool>(
                "SELECT d.revoked_at IS NOT NULL AND t.expires_at<=d.revoked_at
                AND t.report IS NULL AND t.source_revision IS NULL AND t.recorded_at IS NOT NULL
             FROM task_delegations t JOIN knowledge_delegations d ON d.id=t.grant_id
             WHERE t.task_id=$1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
        );
    }
    store.revoke_source_identity(&admin, prior).await.unwrap();
    assert_eq!(drafts().await.unwrap(), vec![fresh]);

    // Simulate a second API replica disconnecting the replacement identity.
    // Issuance must wait for the commit, not create a dangling delegation
    // after the trigger has already withdrawn the earlier grants.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE knowledge_identities SET revoked_at=clock_timestamp() WHERE id=$1")
        .bind(current)
        .execute(&mut *tx)
        .await
        .unwrap();
    let request = consent();
    let id = request.id;
    let release = async {
        use std::time::Duration;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap()
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the new delegation must wait for disconnect");
        tx.commit().await.unwrap();
    };
    let (issuance, ()) = tokio::join!(store.delegate_source(&admin, request), release);
    assert!(matches!(issuance, Err(Error::Denied)));
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM knowledge_delegations WHERE id=$1)"
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    assert!(drafts().await.unwrap().is_empty());
}
