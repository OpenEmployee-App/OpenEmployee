use super::*;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn an_owner_sees_a_recoverable_hold_without_a_report_or_a_wake(pool: PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let admin = f.store.authenticate(&f.token).await.unwrap();
    let employee = f.store.add_employee(&admin, "Owner").await.unwrap();
    let token = f.store.employee_session(&admin, employee.id).await.unwrap();
    let who = f.store.authenticate(&token).await.unwrap();
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(f.seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    f.store
        .add_membership(&admin, employee.id, team, "owner")
        .await
        .unwrap();
    let status = || f.store.workspace_status(&who, f.seat);
    let mut ctrl = f.controller().await;
    assert!(!status().await.unwrap().host_check_required);
    f.wake(HOST).await.unwrap();
    assert!(!status().await.unwrap().host_check_required);
    assert_eq!(f.publish(0, f.rules()).await, StatusCode::OK);
    let pending = status().await.unwrap();
    assert_eq!(pending.controller_connected, Some(true));
    assert!(pending.host_check_required);
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert!(!status().await.unwrap().host_check_required);
    f.wake(HOST).await.unwrap();
    let start = ctrl.next().await.unwrap().unwrap();
    ctrl.finish(&start, true).await.unwrap();
    assert_eq!(status().await.unwrap().purposes, ["code"]);
    assert_eq!(
        f.send(&f.claim("noncompliant").await).await,
        StatusCode::NO_CONTENT
    );
    let blocked = status().await.unwrap();
    assert!(blocked.host_check_required);
    assert_eq!(blocked.state.as_deref(), Some("stopping"));
    assert!(
        !blocked.waiting_for_capacity
            && blocked.purposes.is_empty()
            && blocked.idle_until.is_none()
    );
    let public = json!(blocked);
    for key in [
        "controller_id",
        "revision",
        "host",
        "tenant",
        "public_key",
        "machine_id",
        "image_sha256",
        "verdict",
    ] {
        assert!(public.get(key).is_none());
    }
    let stop = ctrl.next().await.unwrap().unwrap();
    assert_eq!(stop.action, VmAction::Stop);
    ctrl.finish(&stop, true).await.unwrap();
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert!(status().await.unwrap().host_check_required);
    let fixed = f.list(&f.second).await;
    assert_eq!(
        f.unlock(&f.second, &fixed["hosts"][1]["revision"]).await,
        StatusCode::NO_CONTENT
    );
    assert!(status().await.unwrap().host_check_required);
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    let ready = status().await.unwrap();
    assert_eq!(ready.state.as_deref(), Some("off"));
    assert!(!ready.host_check_required);
    assert!(ctrl.next().await.unwrap().is_none());
    // Retaining a requirement without its checker must not show a ready host.
    sqlx::query("DROP FUNCTION oe_workspace_evidence_until(text)")
        .execute(&pool)
        .await
        .unwrap();
    assert!(status().await.unwrap().host_check_required);
    assert!(f.wake(HOST).await.is_err());
    install(&pool).await.unwrap();
    assert_eq!(
        f.send(&f.claim("compliant").await).await,
        StatusCode::NO_CONTENT
    );
    assert!(!status().await.unwrap().host_check_required);
    f.store
        .add_membership(&admin, employee.id, team, "reviewer")
        .await
        .unwrap();
    assert!(matches!(
        status().await,
        Err(openemployee_store::Error::NotFound)
    ));
}
