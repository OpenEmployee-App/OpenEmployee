use super::*;
use openemployee_store::local_access::GroupUpdate;
use std::time::Duration;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn renewal_cannot_extend_a_review_past_the_original_directory_grant(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let group = Uuid::new_v4();
    sqlx::query("INSERT INTO managed_request_authorities VALUES ($1,clock_timestamp()+interval '2 minutes')")
        .bind(group).execute(&f.pool).await.unwrap();
    sqlx::query("INSERT INTO managed_request_seats VALUES ($1,$2)")
        .bind(group)
        .bind(f.seat)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO managed_request_members VALUES ($1,$2)")
        .bind(group)
        .bind(f.employee.id())
        .execute(&f.pool)
        .await
        .unwrap();
    f.core
        .set_requester(&f.admin, f.seat, f.employee.id(), false)
        .await
        .unwrap();
    let (task, case) = f.blocked("directory").await;
    f.offer(&case).await;
    let capped: bool = sqlx::query_scalar(
        "SELECT q.expires_at=a.expires_at FROM oe_content_cases q CROSS JOIN managed_request_authorities a
         WHERE q.task_id=$1 AND a.id=$2",
    ).bind(task).bind(group).fetch_one(&f.pool).await.unwrap();
    assert!(capped);
    let proof = f.preview(&case).await;
    // A second preview is already being audited when the directory moves
    // the end forward. Its display deadline must match the final grant.
    let hold = f.pause_read().await;
    let shorten = async {
        f.waiting().await;
        let end: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
            "UPDATE managed_request_authorities SET expires_at=clock_timestamp()+interval '1 minute'
             WHERE id=$1 RETURNING expires_at",
        )
        .bind(group)
        .fetch_one(&f.pool)
        .await
        .unwrap();
        hold.commit().await.unwrap();
        end
    };
    let path = format!("quarantine/{case}/preview");
    let (response, shortened) = tokio::join!(
        f.call(&f.author, &path, Some(json!({})), StatusCode::OK),
        shorten
    );
    let cutoff: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(response["expires_at"].clone()).unwrap();
    assert_eq!(
        cutoff, shortened,
        "preview retained the superseded grant deadline"
    );
    let checked: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(response["checked_at"].clone()).unwrap();
    assert!(checked < cutoff);
    for (token, path) in [(&f.author, "quarantine/mine"), (&f.token, "quarantine")] {
        let page = f.call(token, path, None, StatusCode::OK).await;
        let cutoff: chrono::DateTime<chrono::Utc> =
            serde_json::from_value(page["items"][0]["expires_at"].clone()).unwrap();
        assert_eq!(cutoff, shortened);
    }
    // Shorten the remaining grant, then renew before revisiting the offer.
    sqlx::query("UPDATE managed_request_authorities SET expires_at=clock_timestamp() WHERE id=$1")
        .bind(group)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE managed_request_authorities SET expires_at=clock_timestamp()+interval '1 hour' WHERE id=$1")
        .bind(group).execute(&f.pool).await.unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{case}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    f.held_original(task).await;
    let audits: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT event,actor_id FROM oe_audit_evidence WHERE task_id=$1
          AND event LIKE 'quarantine.%' ORDER BY seq",
    )
    .bind(task)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        audits,
        [
            ("quarantine.mask_offered".into(), f.admin.id()),
            ("quarantine.mask_previewed".into(), f.employee.id()),
            ("quarantine.mask_previewed".into(), f.employee.id()),
        ]
    );
    // Fresh work is still eligible through the renewed grant.
    let (_, next) = f.blocked("fresh").await;
    f.offer(&next).await;
    f.preview(&next).await;
}

impl Fixture {
    pub(super) async fn group(&self, id: Uuid, expected_revision: i64, member: bool, seat: bool) {
        self.core
            .set_local_group(
                &self.admin,
                id,
                GroupUpdate {
                    expected_revision,
                    label: format!("Operations {expected_revision}"),
                    enabled: true,
                    members: member.then(|| self.employee.id()).into_iter().collect(),
                    requester_seats: seat.then_some(self.seat).into_iter().collect(),
                },
            )
            .await
            .unwrap();
    }

    pub(super) async fn group_only(&self) -> Uuid {
        let group = Uuid::new_v4();
        self.group(group, 0, true, true).await;
        self.core
            .set_requester(&self.admin, self.seat, self.employee.id(), false)
            .await
            .unwrap();
        group
    }

    async fn held_original(&self, task: Uuid) {
        let unchanged: bool = sqlx::query_scalar(
            "SELECT t.state='waiting' AND t.revision=1 AND c.released_at IS NULL
                AND t.input->>'request'='Check reference PRIVATE-NUMBER with finance.'
                AND NOT EXISTS(SELECT FROM oe_audit_evidence WHERE task_id=t.id
                             AND event IN ('task.revised','quarantine.mask_accepted'))
             FROM tasks t JOIN oe_content_cases c ON c.task_id=t.id WHERE t.id=$1",
        )
        .bind(task)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        assert!(unchanged);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn losing_the_last_local_route_ends_pending_and_offered_replacements(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let group = f.group_only().await;
    for (revision, member, seat) in [(1, false, true), (3, true, false)] {
        let (task, case) = f.blocked(&format!("offered-{revision}")).await;
        f.offer(&case).await;
        let proof = f.preview(&case).await;
        let (_, pending) = f.blocked(&format!("pending-{revision}")).await;
        f.group(group, revision, member, seat).await;
        f.group(group, revision + 1, true, true).await;
        install(&f.pool).await.unwrap();
        f.call(
            &f.author,
            &format!("quarantine/{case}/accept"),
            Some(proof),
            STALE,
        )
        .await;
        f.call(
            &f.token,
            &format!("quarantine/{pending}/decision"),
            Some(json!({"action":"offer_mask","minutes":5})),
            STALE,
        )
        .await;
        f.held_original(task).await;
    }
    assert_eq!(
        f.call(&f.author, "quarantine/mine", None, StatusCode::OK)
            .await["items"],
        json!([])
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn editing_one_group_does_not_end_continuous_access(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let first = f.group_only().await;
    let second = Uuid::new_v4();
    f.group(second, 0, true, true).await;
    let (task, case) = f.blocked("retained").await;
    f.offer(&case).await;
    let proof = f.preview(&case).await;
    f.group(first, 1, false, true).await;
    // Renaming the remaining group must not interrupt its grant.
    f.group(second, 1, true, true).await;
    f.call(
        &f.author,
        &format!("quarantine/{case}/accept"),
        Some(proof),
        StatusCode::NO_CONTENT,
    )
    .await;
    let lease = f.core.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), task);
    assert_eq!(
        f.core.plan_live(&lease).await.unwrap().input,
        json!({"request":"Check reference [redacted] with finance."})
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_new_policy_at_the_audit_boundary_rolls_back_the_revision(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let (task, case) = f.blocked("policy-race").await;
    f.offer(&case).await;
    let proof = f.preview(&case).await;
    sqlx::raw_sql(
        "CREATE FUNCTION change_policy() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
            INSERT INTO company_control_versions(revision,rules,created_by)
            SELECT 1,'{\"deny_model_sources\":[\"human.request\"]}',decided_by
            FROM oe_content_cases WHERE task_id=NEW.task_id;
            RETURN NEW;
         END $$;
         CREATE TRIGGER change_revision AFTER INSERT ON history FOR EACH ROW
            WHEN (NEW.event='quarantine.mask_accepted') EXECUTE FUNCTION change_policy()",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    f.call(
        &f.author,
        &format!("quarantine/{case}/accept"),
        Some(proof),
        STALE,
    )
    .await;
    f.held_original(task).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawal_wins_while_the_preview_or_replacement_is_being_journaled(pool: PgPool) {
    let f = Fixture::new(pool).await;
    for action in ["preview", "accept"] {
        let (task, case) = f.blocked(action).await;
        f.offer(&case).await;
        let payload = if action == "accept" {
            f.preview(&case).await
        } else {
            json!({})
        };
        let hold = f.pause_read().await;
        let withdraw = async {
            f.waiting().await;
            tokio::time::timeout(
                Duration::from_secs(10),
                f.call(
                    &f.token,
                    &format!("quarantine/{case}/withdraw"),
                    Some(json!({})),
                    StatusCode::NO_CONTENT,
                ),
            )
            .await
            .unwrap();
            hold.commit().await.unwrap();
        };
        let path = format!("quarantine/{case}/{action}");
        tokio::join!(f.call(&f.author, &path, Some(payload), STALE), withdraw);
        f.held_original(task).await;
        let previews: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE task_id=$1 AND event='quarantine.mask_previewed'",
        )
        .bind(task)
        .fetch_one(&f.pool)
        .await
        .unwrap();
        assert_eq!(previews, i64::from(action == "accept"));
    }
}
