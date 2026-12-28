use super::*;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
};
use serde_json::{Value, json};

const DENIED: &str = "release.apply_denied";

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn rejected_signoff_is_redacted_attributed_and_idempotent(pool: sqlx::PgPool) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = core.seed_fixture().await.unwrap();
    let token = fixture.admin_token;
    let owner = core.authenticate(&token).await.unwrap();
    let operator: Uuid = sqlx::query_scalar(
        "INSERT INTO principals(id,kind,name)
        VALUES(gen_random_uuid(),'admin','PRIVATE operator') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let second = core.recovery_session(operator).await.unwrap();
    let user = core.add_employee(&owner, "PRIVATE person").await.unwrap();
    let ordinary = core.employee_session(&owner, user.id).await.unwrap();
    let target = core.directory(&owner).await.unwrap().remove(0);
    let mut pack = core
        .export_role(&owner, &target.role, &target.role_digest)
        .await
        .unwrap();
    pack.mission.push_str(" Verify PRIVATE release conditions.");
    let digest = core.publish_role(&owner, pack).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let key = issue(&issuer, &claims(org, Utc::now()));
    licenses.import(&key).await.unwrap();
    Delivery::install(&pool).await.unwrap();
    let routes = crate::rollouts::mount(core.clone(), licenses.clone())
        .await
        .unwrap();
    let app = Router::new()
        .route("/api/v1/enterprise/audit", get(audit))
        .with_state(Official {
            core,
            licenses: licenses.clone(),
        })
        .merge(routes);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!(
        "http://{}/api/v1/enterprise",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();

    let stage = || {
        let request = http
            .post(format!("{base}/rollouts"))
            .bearer_auth(&token)
            .json(&json!({"minutes":20,"changes":[{
                "seat":target.id,"expected_digest":target.role_digest,"digest":digest
            }]}));
        async move {
            let value: Value = request
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            serde_json::from_value::<Uuid>(value["signoff"]["id"].clone()).unwrap()
        }
    };
    let apply = |id: Uuid, who: &str| {
        http.post(format!("{base}/rollouts/{id}/apply"))
            .bearer_auth(who)
            .send()
    };
    let decisions = || {
        sqlx::query_as::<_, (Uuid, Value)>(
            "SELECT actor_id,detail FROM history
        WHERE event=$1 ORDER BY seq",
        )
        .bind(DENIED)
        .fetch_all(&pool)
    };
    let expired = stage().await;
    let withdrawn = stage().await;
    let delayed = stage().await;
    let accepted = stage().await;
    sqlx::query(
        "UPDATE oe_role_rollouts SET approved_at=clock_timestamp()-interval '1 hour',
            expires_at=clock_timestamp()-interval '1 minute' WHERE id=$1",
    )
    .bind(expired)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE oe_role_release_grants SET withdrawn_at=clock_timestamp() WHERE rollout_id=$1",
    )
    .bind(withdrawn)
    .execute(&pool)
    .await
    .unwrap();
    let unknown = Uuid::new_v4();
    for id in [unknown, expired] {
        let refusal = apply(id, &ordinary).await.unwrap();
        assert_eq!(refusal.status(), StatusCode::FORBIDDEN);
        assert!(refusal.bytes().await.unwrap().is_empty());
    }
    assert_eq!(
        apply(unknown, &token).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("DELETE FROM oe_entitlements")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        apply(expired, &token).await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    licenses.import(&key).await.unwrap();
    assert!(decisions().await.unwrap().is_empty());
    let (a, b) = tokio::join!(apply(expired, &second), apply(expired, &second));
    for refusal in [a.unwrap(), b.unwrap()] {
        assert_eq!(refusal.status(), StatusCode::CONFLICT);
        assert!(refusal.bytes().await.unwrap().is_empty());
    }
    assert_eq!(decisions().await.unwrap(), [(operator, json!({}))]);
    assert_eq!(
        apply(expired, &token).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(decisions().await.unwrap().len(), 2);

    // The retry marker cannot survive a failed audit projection.
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT fixture_projection_failed
        CHECK(event<>'release.apply_denied') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        apply(withdrawn, &second).await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(decisions().await.unwrap().len(), 2);
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT fixture_projection_failed")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        apply(withdrawn, &second).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        decisions().await.unwrap(),
        [
            (operator, json!({})),
            (owner.id(), json!({})),
            (operator, json!({}))
        ]
    );
    // The seat update precedes its first history write. Force the signoff
    // to expire at that boundary, after the initial approval check.
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE history IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oe_role_rollouts SET expires_at=clock_timestamp()+interval '3 seconds' WHERE id=$1",
    )
    .bind(delayed)
    .execute(&pool)
    .await
    .unwrap();
    let (result, ()) = tokio::join!(apply(delayed, &token), async {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity
                WHERE datname=current_database() AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("role change did not reach its journal write");
        sqlx::query("SELECT pg_sleep(greatest(0,extract(epoch FROM expires_at-clock_timestamp()))) FROM oe_role_rollouts WHERE id=$1")
            .bind(delayed).execute(&mut *gate).await.unwrap();
        gate.commit().await.unwrap();
    });
    assert_eq!(result.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(decisions().await.unwrap().len(), 4);
    let leaked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history
        WHERE event IN ('release.applied','seat.role_pinned')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(leaked, 0);
    let unchanged: String = sqlx::query_scalar("SELECT role_digest FROM seats WHERE id=$1")
        .bind(target.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(unchanged, target.role_digest);

    for _ in 0..2 {
        assert_eq!(
            apply(accepted, &second).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
    }
    let page: Vec<Value> = http
        .get(format!("{base}/audit"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = page
        .iter()
        .filter(|row| row["event"] == DENIED || row["event"] == "release.applied")
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 5);
    for (record, (event, actor)) in rows.iter().zip([
        ("release.applied", operator),
        (DENIED, owner.id()),
        (DENIED, operator),
        (DENIED, owner.id()),
        (DENIED, operator),
    ]) {
        assert_eq!(record["event"], event);
        assert_eq!(record["actor_id"], json!(actor));
        assert_eq!(record["class"], "company");
        assert_eq!(record["task_id"], Value::Null);
        assert_eq!(record.as_object().unwrap().len(), 9);
    }
    let text = json!(page).to_string();
    for private in [
        expired.to_string(),
        withdrawn.to_string(),
        delayed.to_string(),
        accepted.to_string(),
        target.id.to_string(),
        digest,
        "PRIVATE".into(),
    ] {
        assert!(!text.contains(&private));
    }
    server.abort();
}
