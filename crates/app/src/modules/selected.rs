use super::*;
use openemployee_store::{ArtifactRevision, Draft, Human, PublishAudience};

pub(super) async fn exercise(
    store: &Store,
    admin: &Human,
    task: Uuid,
    files: &BlobStore,
    root: &std::path::Path,
    base: &str,
) -> LedgerPermit {
    let pool = store.postgres();
    let (seat, team): (Uuid, Uuid) = sqlx::query_as(
        "SELECT s.id,s.team_id FROM tasks t JOIN seats s ON s.id=t.seat_id WHERE t.id=$1",
    )
    .bind(task)
    .fetch_one(pool)
    .await
    .unwrap();
    let user = store
        .add_employee(admin, "Ledger reviewer")
        .await
        .unwrap()
        .id;
    store
        .add_membership(admin, user, team, "reviewer")
        .await
        .unwrap();
    let session = store.employee_session(admin, user).await.unwrap();
    let reviewer = store.authenticate(&session).await.unwrap();
    let module = store
        .module_for_task(&reviewer, task, "charges")
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let invoke = async |input: Value| {
        client.post(format!("{base}/tasks/{task}/transform")).bearer_auth(&session)
            .json(&json!({"name":"charges","expected_role_digest":module.release.role_digest,"input":input}))
            .send().await.unwrap()
    };
    let add = async |task, data: &[u8], prior| {
        let digest = files.write(data).await.unwrap();
        store
            .save_artifact(
                admin,
                Draft {
                    task,
                    label: "Ledger.json".into(),
                    prior,
                    days: 1,
                },
                &digest,
                data.len() as i64,
            )
            .await
            .unwrap()
    };
    let select = |file: &ArtifactRevision| json!({"artifact":{"revision_id":file.id,"expected_sha256":file.sha256}});
    let access = async |file: &ArtifactRevision| {
        store
            .select_ledger(&reviewer, task, &module, file.id, &file.sha256)
            .await
            .unwrap()
    };
    let original = add(task, br#"{"amounts_minor":[80,-30,11]}"#, None).await;
    let later = add(task, br#"{"amounts_minor":[50]}"#, Some(original.id)).await;
    let other = store
        .submit(admin, seat, "Unrelated", json!({}), "unrelated")
        .await
        .unwrap();
    let foreign = add(other.id, br#"{"amounts_minor":[80,-30,11]}"#, None).await;
    assert_eq!(
        invoke(select(&foreign)).await.status(),
        StatusCode::NOT_FOUND
    );
    let mut stale = select(&original);
    stale["artifact"]["expected_sha256"] = json!(later.sha256);
    assert_eq!(invoke(stale).await.status(), StatusCode::CONFLICT);
    let mut mixed = select(&original);
    mixed["amounts_minor"] = json!([91]);
    assert_eq!(
        invoke(mixed).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let response = invoke(select(&original))
        .await
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        response,
        json!({"value":91,"sha256":module.sha256,
        "artifact":{"revision_id":original.id,"sha256":original.sha256}})
    );
    for data in [
        b"4".as_slice(),
        br#"{"amounts_minor":[4],"path":"other"}"#,
        b"not JSON",
    ] {
        let malformed = add(task, data, None).await;
        assert_eq!(
            invoke(select(&malformed)).await.status(),
            StatusCode::BAD_REQUEST
        );
    }
    let oversized = add(task, &vec![b' '; 8193], None).await;
    assert_eq!(
        invoke(select(&oversized)).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // Delay delivery after computation. Neither a new grant nor a wider
    // audience can stand in for the original reviewed selection.
    let held = access(&original).await;
    let inline = store
        .select_transform(&reviewer, task, "charges")
        .await
        .unwrap();
    store
        .add_membership(admin, user, team, "member")
        .await
        .unwrap();
    assert_eq!(
        invoke(select(&original)).await.status(),
        StatusCode::NOT_FOUND
    );
    store
        .add_membership(admin, user, team, "reviewer")
        .await
        .unwrap();
    assert!(record_ledger(store, files, held).await.is_err());
    assert!(store.record_transform(inline).await.is_err());
    let held = access(&original).await;
    store
        .publish_artifact(admin, original.id, PublishAudience::Team)
        .await
        .unwrap();
    assert!(record_ledger(store, files, held).await.is_err());
    let held = access(&later).await;
    tokio::fs::write(root.join(&later.sha256), br#"{"amounts_minor":[99]}"#)
        .await
        .unwrap();
    assert!(record_ledger(store, files, held).await.is_err());
    assert_eq!(invoke(select(&later)).await.status(), StatusCode::CONFLICT);
    let held = access(&original).await;
    sqlx::query("UPDATE artifact_revisions SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(original.id)
        .execute(pool)
        .await
        .unwrap();
    assert!(record_ledger(store, files, held).await.is_err());
    assert_eq!(
        invoke(select(&original)).await.status(),
        StatusCode::NOT_FOUND
    );
    let records: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT actor_id,detail FROM history WHERE task_id=$1 AND event='module.ledger_calculated'",
    )
    .bind(task)
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(records.len(), 1);
    let (actor, detail) = &records[0];
    assert_eq!(*actor, user);
    assert_eq!(detail["revision_id"], json!(original.id));
    assert_eq!(detail["input_sha256"], original.sha256);
    assert_eq!(detail["module_sha256"], module.sha256);
    assert!(!detail.to_string().contains("amounts_minor"));

    let pending = add(task, br#"{"amounts_minor":[110,35]}"#, None).await;
    let permit = access(&pending).await;
    read_ledger(files, &permit).await.ok().unwrap();
    permit
}
