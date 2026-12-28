use super::*;
use std::time::Duration;

async fn waiting(pool: &sqlx::PgPool, count: i64) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let blocked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database()
                 AND state='active' AND wait_event_type='Lock'",
            )
            .fetch_one(pool)
            .await
            .unwrap();
            if blocked == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("requests did not reach the held lock");
}

async fn open_guest(f: &Interview) -> Value {
    f.get(&f.member)
        .await
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn guidance(f: &Interview) -> Value {
    let (_, book) = prepared_draft(f).await;
    let entry = book
        .draft
        .as_ref()
        .unwrap()
        .handbook
        .iter()
        .position(|h| h.topic == Topic::Outputs)
        .unwrap();
    f.save_fixture(1, book).await;
    json!({"kind":"revise","entry":entry,"guidance":"Compare both signed loan receipts."})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn reactivation_cannot_restore_a_full_invitation_or_a_prior_approval(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let owner = f.store.authenticate(&f.admin).await.unwrap();
    let edit = guidance(&f).await;
    let grant = f.invite("coauthor").await;
    let first = open_guest(&f).await;
    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
            .bind(f.member_id)
            .bind(enabled)
            .execute(&pool)
            .await
            .unwrap();
    }
    let current = f.store.employee_session(&owner, f.member_id).await.unwrap();
    assert_eq!(f.index(&current).await["items"], json!([]));
    assert_eq!(f.get(&current).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        f.send_from(&current, 1, &first, edit).await.status(),
        StatusCode::NOT_FOUND
    );
    let revoke = |id| json!({"kind":"revoke","invitation":id});
    assert_eq!(
        f.send(&f.admin, 1, revoke(grant)).await.status(),
        StatusCode::OK
    );
    let digest = &first["readiness"]["draft_digest"];
    let approve = json!({"kind":"review","approve":true,"digest":digest,"note":"Verified."});
    let publish = json!({"kind":"publish","digest":digest});
    for shift in ["employee", "admin", "legacy"] {
        let invitation = f.invite("reviewer").await;
        assert_eq!(
            f.send(&current, 1, approve.clone()).await.status(),
            StatusCode::OK
        );
        let ready = f.get(&f.admin).await.json::<Value>().await.unwrap();
        assert_eq!(ready["can_publish"], true);
        if shift == "legacy" {
            sqlx::query("UPDATE oe_interview_invitations SET participant_revision=NULL,editor_revision=NULL WHERE id=$1")
                .bind(invitation).execute(&pool).await.unwrap();
        } else {
            sqlx::query("UPDATE principals SET identity_revision=gen_random_uuid() WHERE kind=$1")
                .bind(shift)
                .execute(&pool)
                .await
                .unwrap();
        }
        assert_eq!(f.index(&current).await["items"], json!([]));
        assert_eq!(f.get(&current).await.status(), StatusCode::NOT_FOUND);
        let stale = f.get(&f.admin).await.json::<Value>().await.unwrap();
        assert_eq!(stale["can_publish"], false);
        assert_eq!(stale["review"]["unavailable"], 1);
        assert_eq!(
            f.send(&f.admin, 1, publish.clone()).await.status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            f.send(&f.admin, 1, revoke(invitation)).await.status(),
            StatusCode::OK
        );
    }
    f.invite("reviewer").await;
    assert_eq!(
        f.send(&f.admin, 1, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(f.send(&current, 1, approve).await.status(), StatusCode::OK);
    assert_eq!(f.send(&f.admin, 1, publish).await.status(), StatusCode::OK);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn re_inviting_a_teacher_does_not_adopt_an_old_edit(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let edit = guidance(&f).await;
    let first = f.invite("coauthor").await;
    let stale = open_guest(&f).await;
    let revoke = json!({"kind":"revoke","invitation":first});
    assert_eq!(f.send(&f.admin, 1, revoke).await.status(), StatusCode::OK);
    assert_eq!(
        f.send_from(&f.member, 1, &stale, edit.clone())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let next = f.invite("coauthor").await;
    assert_ne!(next, first);
    assert_eq!(
        f.send_from(&f.member, 1, &stale, edit.clone())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.send_from(&f.member, 1, &Value::Null, edit.clone())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let current = open_guest(&f).await;
    assert_eq!(current["invitation_id"], json!(next));
    assert_eq!(
        f.send_from(&f.member, 1, &current, edit).await.status(),
        StatusCode::OK
    );
    let saved: Vec<(i64, Uuid)> = sqlx::query_as(
        "SELECT revision,invitation_id FROM oe_interview_history WHERE event='corrected'",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(saved, vec![(2, next)]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn session_ending_during_a_wait_blocks_both_read_and_save(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let edit = guidance(&f).await;
    f.invite("coauthor").await;
    let view = open_guest(&f).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM onboarding_sessions WHERE id=$1 FOR UPDATE")
        .bind(f.session)
        .execute(&mut *gate)
        .await
        .unwrap();
    let (read, save, ()) = tokio::join!(
        f.get(&f.member),
        f.send_from(&f.member, 1, &view, edit),
        async {
            waiting(&pool, 2).await;
            let ended = sqlx::query(
                "UPDATE sessions SET revoked_at=clock_timestamp()
                WHERE principal_id=$1 AND revoked_at IS NULL",
            )
            .bind(f.member_id)
            .execute(&mut *gate)
            .await
            .unwrap();
            assert_eq!(ended.rows_affected(), 1);
            gate.commit().await.unwrap();
        }
    );
    assert_eq!(
        (read.status(), save.status()),
        (StatusCode::UNAUTHORIZED, StatusCode::UNAUTHORIZED)
    );
    let owner: Value = f.get(&f.admin).await.json().await.unwrap();
    assert_eq!(owner["revision"], 1);
    assert_eq!(owner["history"].as_array().unwrap().len(), 1);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn overlapping_saves_have_one_winner_and_one_version_conflict(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let teacher = guidance(&f).await;
    let mut owner = teacher.clone();
    owner["guidance"] = json!("Verify both lender and museum copies.");
    f.invite("coauthor").await;
    let view = open_guest(&f).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM onboarding_sessions WHERE id=$1 FOR UPDATE")
        .bind(f.session)
        .execute(&mut *gate)
        .await
        .unwrap();
    let (one, two, ()) = tokio::join!(
        f.send(&f.admin, 1, owner.clone()),
        f.send_from(&f.member, 1, &view, teacher.clone()),
        async {
            waiting(&pool, 2).await;
            gate.commit().await.unwrap();
        }
    );
    let mut results = [one.status(), two.status()];
    results.sort();
    assert_eq!(results, [StatusCode::OK, StatusCode::CONFLICT]);
    let result = open_guest(&f).await;
    let winner = if one.status() == StatusCode::OK {
        owner
    } else {
        teacher
    };
    assert_eq!(result["revision"], 2);
    let entry = winner["entry"].as_u64().unwrap() as usize;
    assert_eq!(
        result["workbook"]["draft"]["handbook"][entry]["guidance"],
        winner["guidance"]
    );
    assert_eq!(
        result["history"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|h| h["event"] == "corrected")
            .count(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn a_reviewer_expiring_during_publication_prevents_the_write(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let (digest, workbook) = prepared_draft(&f).await;
    f.save_fixture(1, workbook).await;
    let reviewer = f.invite("reviewer").await;
    let decision =
        json!({"kind":"review","digest":digest,"approve":true,"note":"Return terms verified."});
    assert_eq!(
        f.send(&f.member, 1, decision).await.status(),
        StatusCode::OK
    );
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE role_versions IN SHARE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query("UPDATE oe_interview_invitations SET expires_at=clock_timestamp()+interval '2 seconds' WHERE id=$1")
        .bind(reviewer).execute(&pool).await.unwrap();
    let publish = json!({"kind":"publish","digest":digest});
    let (response, ()) = tokio::join!(f.send(&f.admin, 1, publish), async {
        waiting(&pool, 1).await;
        sqlx::query("SELECT pg_sleep(greatest(0,extract(epoch FROM expires_at-clock_timestamp()))) FROM oe_interview_invitations WHERE id=$1")
            .bind(reviewer).execute(&mut *gate).await.unwrap();
        gate.commit().await.unwrap();
    });
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT
        (SELECT count(*) FROM role_versions WHERE digest=$1),
        (SELECT count(*) FROM oe_interview_history WHERE event='published'),
        (SELECT count(*) FROM history WHERE event='role.published')",
    )
    .bind(digest)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0));
}
