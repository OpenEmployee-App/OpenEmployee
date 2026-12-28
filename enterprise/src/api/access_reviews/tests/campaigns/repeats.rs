use super::*;

mod linked;

impl Fixture {
    fn site(&self) -> Official {
        Official {
            core: self.store.clone(),
            licenses: self.licenses.clone(),
        }
    }

    async fn recurring(&self) -> Value {
        let mut input = self.campaign().await;
        input["repeat"] = json!({"every_days":7,"cycles":3});
        input["remind_minutes"] = json!(5);
        input
    }

    async fn windows(&self, series: &str) -> Value {
        self.call(
            &self.token,
            &format!("?campaign_id={series}"),
            None,
            StatusCode::OK,
        )
        .await["schedule"]
            .clone()
    }

    async fn move_window(&self, series: &str, n: i32, missed: bool) {
        // Move only the selected due window in this disposable database.
        sqlx::query("UPDATE oe_access_review_cycles
             SET scheduled_for=now()-interval '10 minutes',remind_at=now()-interval '5 minutes',
             deadline=CASE WHEN $3 THEN now()-interval '1 minute' ELSE now()+interval '5 minutes' END
             WHERE series_id=$1 AND cycle_no=$2")
            .bind(Uuid::parse_str(series).unwrap()).bind(n).bind(missed)
            .execute(&self.pool).await.unwrap();
    }

    async fn open_series(&self, input: Value) -> String {
        self.call(&self.token, "/campaigns", Some(input), CREATED)
            .await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    async fn keep_all(&self) {
        let rows = self.mine().await;
        assert_eq!(rows.as_array().unwrap().len(), 2);
        for row in rows.as_array().unwrap() {
            self.decide(&self.reader, row["id"].as_str().unwrap(), "keep", SAVED)
                .await;
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn workers_open_only_one_cycle_without_visiting_admin_and_keep_original_deadline(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let series = f.open_series(f.recurring().await).await;
    let site = f.site();
    assert!(!cycles::advance(&site).await.unwrap());
    f.keep_all().await;
    f.move_window(&series, 2, false).await;
    install(&f.pool).await.unwrap();
    let (a, b) = tokio::join!(cycles::advance(&site), cycles::advance(&site));
    assert_ne!(a.unwrap(), b.unwrap());
    let pending = f.mine().await;
    assert_eq!(pending.as_array().unwrap().len(), 2);
    let windows = f.windows(&series).await;
    assert_eq!(windows[1]["state"], "opened");
    assert_eq!(windows[2]["state"], "scheduled");
    for item in pending.as_array().unwrap() {
        assert_eq!(item["campaign_id"], windows[1]["id"]);
        assert_eq!(item["deadline"], windows[1]["deadline"]);
        assert_eq!(item["limit_until"], windows[1]["limit_until"]);
        assert_eq!(item["remind_at"], windows[1]["remind_at"]);
        assert_eq!(item["revision"], 1);
        assert!(item["evidence"].is_null());
    }
    assert_eq!(
        f.call(&f.subject, "/mine", None, StatusCode::OK).await["items"],
        json!([])
    );
    f.keep_all().await;
    assert_eq!(f.mine().await, json!([]));
    f.move_window(&series, 3, true).await;
    assert!(cycles::advance(&site).await.unwrap());
    assert!(!cycles::advance(&site).await.unwrap());
    assert_eq!(f.windows(&series).await[2]["state"], "missed");
    assert_eq!(f.mine().await, json!([]));
    assert!(f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn stopping_repeats_is_owner_only_and_withdrawal_cannot_reassign_later(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let series = f.open_series(f.recurring().await).await;
    let path = format!("/campaigns/{series}/stop-repeats");
    let evidence = Some(json!({"reference":"CASE-11"}));
    f.call(&f.reader, &path, evidence.clone(), StatusCode::FORBIDDEN)
        .await;
    f.call(&f.token, &path, evidence.clone(), SAVED).await;
    f.call(&f.token, &path, evidence, STALE).await;
    let windows = f.windows(&series).await;
    assert_eq!(windows[1]["state"], "stopped");
    assert_eq!(windows[2]["evidence"], "CASE-11");
    f.keep_all().await;
    let next = f.open_series(f.recurring().await).await;
    let item = f.mine().await[0]["id"].as_str().unwrap().to_owned();
    f.call(
        &f.token,
        &format!("/{item}/withdraw"),
        Some(json!({"reference":"WITHDRAW-9"})),
        SAVED,
    )
    .await;
    assert_eq!(f.mine().await.as_array().unwrap().len(), 1);
    assert_eq!(f.windows(&next).await[1]["evidence"], "WITHDRAW-9");
    f.move_window(&next, 2, false).await;
    assert!(!cycles::advance(&f.site()).await.unwrap());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_prior_keep_does_not_cover_reappointment_or_changed_leadership(pool: PgPool) {
    let f = Fixture::new(pool).await;
    for (sql, reason) in [
        (
            "UPDATE principals SET identity_revision=gen_random_uuid() WHERE kind='admin'",
            "owner_changed",
        ),
        (
            "UPDATE local_passkey_accounts SET revision=revision+1",
            "reviewer_changed",
        ),
        (
            "UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid()",
            "recovery_changed",
        ),
        ("renew", "term_changed"),
        ("reappoint", "appointment_changed"),
    ] {
        let series = f.open_series(f.recurring().await).await;
        f.keep_all().await;
        f.move_window(&series, 2, false).await;
        match sql {
            "renew" => {
                let mut next = f.licenses.require().await.unwrap();
                next.revision += 1;
                let (issuer, _) = signer();
                f.licenses.import(&issue(&issuer, &next)).await.unwrap();
            }
            "reappoint" => {
                f.grant(1, true).await;
                f.grant(2, false).await;
            }
            _ => {
                sqlx::query(sql).execute(&f.pool).await.unwrap();
            }
        }
        assert!(cycles::advance(&f.site()).await.unwrap());
        assert_eq!(f.mine().await, json!([]));
        let windows = f.windows(&series).await;
        for n in [1, 2] {
            assert_eq!(windows[n]["state"], "blocked");
            assert_eq!(windows[n]["reason"], reason);
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reminders_follow_only_live_pending_assignments_and_never_reveal_the_series(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut input = f.campaign().await;
    let group = f.open_series(input.clone()).await;
    assert_eq!(f.windows(&group).await, json!([]));
    assert!(
        f.mine()
            .await
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["remind_at"].is_null())
    );
    f.keep_all().await;
    input["remind_minutes"] = json!(5);
    let id = f.open_series(input).await;
    let due = |token| f.call(token, "/mine?due_only=true", None, StatusCode::OK);
    assert_eq!(due(&f.reader).await["items"], json!([]));
    sqlx::query("UPDATE oe_access_review_cycles SET remind_at=scheduled_for")
        .execute(&f.pool)
        .await
        .unwrap();
    let mine = due(&f.reader).await;
    assert_eq!(mine["items"].as_array().unwrap().len(), 2);
    assert!(mine.get("schedule").is_none());
    assert_eq!(mine["items"][0]["reminder_due"], true);
    assert_eq!(due(&f.subject).await["items"], json!([]));
    f.decide(
        &f.reader,
        mine["items"][0]["id"].as_str().unwrap(),
        "keep",
        SAVED,
    )
    .await;
    assert_eq!(due(&f.reader).await["items"].as_array().unwrap().len(), 1);
    f.stop_campaign(&id, SAVED).await;
    assert_eq!(due(&f.reader).await["items"], json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn invalid_schedules_roll_back_and_an_intervening_review_blocks_the_whole_repeat(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let valid = f.recurring().await;
    for (days, count, reminder, expected) in [
        (0, 2, 1, INVALID),
        (7, 1, 1, INVALID),
        (7, 13, 1, INVALID),
        (7, 3, 11, INVALID),
        (7, 3, 0, INVALID),
        (90, 12, 2, INVALID),
        (18, 3, 2, STALE),
    ] {
        let mut bad = valid.clone();
        bad["repeat"] = json!({"every_days":days,"cycles":count});
        bad["remind_minutes"] = json!(reminder);
        f.call(&f.token, "/campaigns", Some(bad), expected).await;
    }
    let mut overlap = valid.clone();
    overlap["repeat"]["every_days"] = json!(1);
    overlap["review_minutes"] = json!(1441);
    overlap["limit_minutes"] = json!(5000);
    f.call(&f.token, "/campaigns", Some(overlap), INVALID).await;
    assert_eq!(f.mine().await, json!([]));
    let group = f.open_series(valid).await;
    f.keep_all().await;
    let direct = f.open(1).await;
    f.move_window(&group, 2, false).await;
    assert!(cycles::advance(&f.site()).await.unwrap());
    let current = f.mine().await;
    assert_eq!(current.as_array().unwrap().len(), 1);
    assert_eq!(current[0]["id"], direct);
    let windows = f.windows(&group).await;
    assert_eq!(windows[1]["reason"], "review_conflict");
    assert_eq!(windows[2]["state"], "blocked");
    assert!(f.allowed().await);
}
