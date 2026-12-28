use super::*;

mod refusals;
mod repeats;

const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;
const CREATED: StatusCode = StatusCode::CREATED;
const SAVED: StatusCode = StatusCode::NO_CONTENT;

impl Fixture {
    async fn extra_grant(&self, name: &str) -> Value {
        let person = self.store.add_employee(&self.admin, name).await.unwrap().id;
        let id = Uuid::new_v4();
        self.store
            .set_local_role(
                &self.admin,
                id,
                RoleUpdate {
                    label: format!("{name} role"),
                    expected_revision: 0,
                    enabled: true,
                    permissions: [Permission::CreateTeams].into(),
                    people: [person].into(),
                    groups: Default::default(),
                    expires_at: None,
                },
            )
            .await
            .unwrap();
        json!({"role_id":id,"subject_id":person,"revision":1})
    }

    async fn campaign(&self) -> Value {
        let other = self.extra_grant("Assistant").await;
        json!({"grants":[self.scope(1),other],"reviewer_id":self.reviewer,
            "purpose":"Quarter close","reference":"PRIVATE-cycle","start_minutes":0,
            "review_minutes":10,"limit_minutes":120})
    }

    async fn history(&self, id: &str) -> Value {
        self.call(
            &self.token,
            &format!("?campaign_id={id}"),
            None,
            StatusCode::OK,
        )
        .await["items"]
            .clone()
    }
    async fn stop_campaign(&self, id: &str, status: StatusCode) {
        self.call(
            &self.token,
            &format!("/campaigns/{id}/withdraw"),
            Some(json!({"reference":"PRIVATE-stop"})),
            status,
        )
        .await;
    }
}

fn review<'a>(record: &'a Value, grant: &Value) -> &'a str {
    record["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["role_id"] == grant["role_id"])
        .unwrap()["id"]
        .as_str()
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_campaign_reserves_every_appointment_or_none(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let input = f.campaign().await;
    let make = |body, status| f.call(&f.token, "/campaigns", Some(body), status);
    let mut bad = input.clone();
    bad["grants"][1]["revision"] = json!(2);
    make(bad, STALE).await;
    let mut bad = input.clone();
    bad["grants"][1]["subject_id"] = json!(f.employee.id());
    make(bad, STALE).await;
    for revision in [1, 2] {
        let mut bad = input.clone();
        bad["grants"][1] = f.scope(revision);
        make(bad, INVALID).await;
    }
    let mut bad = input.clone();
    bad["reviewer_id"] = input["grants"][1]["subject_id"].clone();
    make(bad, INVALID).await;
    for (key, value) in [
        ("start_minutes", -1),
        ("start_minutes", 10081),
        ("review_minutes", 0),
        ("limit_minutes", 10),
        ("limit_minutes", 43201),
    ] {
        let mut bad = input.clone();
        bad[key] = json!(value);
        make(bad, INVALID).await;
    }
    for size in [0, 1, 26] {
        let mut bad = input.clone();
        bad["grants"] = json!(vec![f.scope(1); size]);
        make(bad, INVALID).await;
    }
    f.call(
        &f.reader,
        "/campaigns",
        Some(input.clone()),
        StatusCode::FORBIDDEN,
    )
    .await;
    assert_eq!(
        f.call(&f.token, "", None, StatusCode::OK).await["items"],
        json!([])
    );
    let send = || {
        f.client
            .post(format!("{}/campaigns", f.page))
            .bearer_auth(&f.token)
            .json(&input)
            .send()
    };
    let (a, b) = tokio::join!(send(), send());
    let mut codes = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    codes.sort();
    assert_eq!(codes, [201, 409]);
    assert_eq!(f.mine().await.as_array().unwrap().len(), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM history WHERE event='access_review.campaign_opened'"
        )
        .fetch_one(&f.pool)
        .await
        .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn future_reviews_reserve_but_do_not_disclose_or_authorize_before_start(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut input = f.campaign().await;
    input["start_minutes"] = json!(30);
    input["remind_minutes"] = input["review_minutes"].clone();
    let created = f
        .call(&f.token, "/campaigns", Some(input.clone()), CREATED)
        .await;
    let group = created["id"].as_str().unwrap();
    let id = review(&created, &f.scope(1));
    let other = review(&created, &input["grants"][1]);
    let items = f.history(group).await;
    assert_eq!(items.as_array().unwrap().len(), 2);
    for row in items.as_array().unwrap() {
        assert_eq!(row["status"], "scheduled");
        assert_eq!(row["campaign_id"], group);
        assert_eq!(row["reviewer_id"], json!(f.reviewer));
        assert_eq!(row["owner_id"], json!(f.admin.id()));
        for key in ["opened_at", "starts_at", "deadline", "limit_until"] {
            assert_eq!(row[key], items[0][key]);
        }
    }
    assert_eq!(f.mine().await, json!([]));
    let due = f
        .call(&f.reader, "/mine?due_only=true", None, StatusCode::OK)
        .await;
    assert_eq!(due["items"], json!([]));
    f.decide(&f.reader, id, "suspend", STALE).await;
    f.call(&f.token, "", Some(f.draft(1)), STALE).await;
    f.call(&f.token, "/campaigns", Some(input), STALE).await;
    assert!(f.allowed().await);
    // Advance this isolated schedule without touching the host clock.
    sqlx::query("UPDATE oe_access_reviews SET starts_at=opened_at")
        .execute(&f.pool)
        .await
        .unwrap();
    assert_eq!(f.mine().await.as_array().unwrap().len(), 2);
    f.decide(&f.subject, id, "suspend", MISSING).await;
    f.decide(&f.reader, id, "limit", SAVED).await;
    f.stop_campaign(group, SAVED).await;
    f.stop_campaign(group, STALE).await;
    f.decide(&f.reader, other, "keep", STALE).await;
    let items = f.history(group).await;
    assert_eq!(items[0]["status"], "withdrawn");
    assert_eq!(items[0]["evidence"], "PRIVATE-stop");
    assert_eq!(items[1]["status"], "limited");
    assert_eq!(items[1]["evidence"], "PRIVATE-review");
    assert_eq!(f.mine().await, json!([]));
    let audit:Vec<Value>=sqlx::query_scalar("SELECT detail FROM history WHERE event IN ('access_review.campaign_opened','access_review.campaign_withdrawn') ORDER BY seq")
        .fetch_all(&f.pool).await.unwrap();
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1]["items"], json!([other]));
    assert!(!json!(audit).to_string().contains("PRIVATE-"));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn one_stale_appointment_never_auto_approves_or_blocks_a_sibling(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut input = f.campaign().await;
    let third = f.extra_grant("Lead").await;
    input["grants"].as_array_mut().unwrap().push(third.clone());
    let created = f
        .call(&f.token, "/campaigns", Some(input.clone()), CREATED)
        .await;
    let group = created["id"].as_str().unwrap();
    let id = review(&created, &f.scope(1));
    let second = review(&created, &input["grants"][1]);
    let last = review(&created, &third);
    f.grant(1, true).await;
    f.grant(2, false).await;
    f.decide(&f.reader, id, "suspend", STALE).await;
    assert!(f.allowed().await);
    let pending = f.mine().await;
    assert_eq!(pending.as_array().unwrap().len(), 2);
    f.decide(&f.reader, second, "keep", SAVED).await;
    f.stop_campaign(group, SAVED).await;
    f.decide(&f.reader, last, "suspend", STALE).await;
    let next = f.open(3).await;
    let states = f.history(group).await;
    assert_eq!(states.as_array().unwrap().len(), 3);
    assert_eq!(states[0]["status"], "withdrawn");
    assert_eq!(states[1]["status"], "kept");
    assert_eq!(states[2]["status"], "stale");
    assert_eq!(f.mine().await[0]["id"], next);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn turnover_restore_and_renewal_do_not_resurrect_a_campaign(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let input = f.campaign().await;
    for change in [
        "UPDATE principals SET identity_revision=gen_random_uuid() WHERE kind='admin'",
        "UPDATE local_passkey_accounts SET revision=revision+1",
        "UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid(), review_required=true",
        "renew",
    ] {
        let opened = f
            .call(&f.token, "/campaigns", Some(input.clone()), CREATED)
            .await;
        let group = opened["id"].as_str().unwrap();
        let id = review(&opened, &f.scope(1));
        if change == "renew" {
            let mut next = f.licenses.require().await.unwrap();
            next.revision += 1;
            let (issuer, _) = signer();
            f.licenses.import(&issue(&issuer, &next)).await.unwrap();
        } else {
            sqlx::query(change).execute(&f.pool).await.unwrap();
        }
        if change.contains("oe_audit_retention") {
            f.call(&f.token, "/campaigns", Some(input.clone()), STALE)
                .await;
            sqlx::query("UPDATE oe_audit_retention SET review_required=false")
                .execute(&f.pool)
                .await
                .unwrap();
        }
        assert_eq!(f.mine().await, json!([]));
        f.decide(&f.reader, id, "suspend", STALE).await;
        f.stop_campaign(group, STALE).await;
        f.call(
            &f.token,
            &format!("/{id}/withdraw"),
            Some(json!({"reference":"old"})),
            STALE,
        )
        .await;
        assert!(
            f.history(group)
                .await
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["status"] == "stale")
        );
        assert!(f.allowed().await);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn earlier_single_reviews_survive_install_and_remain_exclusive(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let id = f.open(1).await;
    // Recreate the previous view's column contract over a saved direct review.
    sqlx::raw_sql(
        "DROP VIEW oe_access_review_state;
        ALTER TABLE oe_access_reviews DROP COLUMN starts_at, DROP COLUMN campaign_id;
        CREATE VIEW oe_access_review_state AS SELECT a.*,p.name AS subject,p.name AS owner,
        p.name AS reviewer,'pending'::text AS status FROM oe_access_reviews a
        JOIN principals p ON p.id=a.subject_id;",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    install(&f.pool).await.unwrap();
    install(&f.pool).await.unwrap();
    let direct = f.mine().await;
    assert_eq!(direct[0]["id"], id);
    assert!(direct[0]["campaign_id"].is_null());
    assert!(direct[0]["starts_at"].is_null());
    let input = f.campaign().await;
    f.call(&f.token, "/campaigns", Some(input.clone()), STALE)
        .await;
    assert_eq!(f.mine().await.as_array().unwrap().len(), 1);
    f.decide(&f.reader, &id, "keep", SAVED).await;
    let opened = f.call(&f.token, "/campaigns", Some(input), CREATED).await;
    let one = review(&opened, &f.scope(1));
    sqlx::query(
        "UPDATE oe_access_reviews SET opened_at=now()-interval '2 hours',
                 starts_at=now()-interval '1 hour',deadline=now() WHERE campaign_id IS NOT NULL",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    f.decide(&f.reader, one, "keep", STALE).await;
    f.stop_campaign(opened["id"].as_str().unwrap(), STALE).await;
    assert!(f.allowed().await);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_campaign_cannot_reserve_roles_during_a_license_import(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let request = f.campaign().await;
    let mut short = f.licenses.require().await.unwrap();
    short.revision += 1;
    short.valid_until = chrono::Utc::now() + chrono::Duration::minutes(5);
    let (issuer, _) = signer();
    let next = issue(&issuer, &short);

    // Hold the import after it takes the license lock, while the previous
    // term is still readable. A campaign must fail without reserving roles.
    let mut gate = f.pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM company WHERE singleton FOR UPDATE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let race = async {
        let (result, ()) = tokio::join!(f.licenses.import(&next), async {
            // The gate transaction can cache pg_stat_activity before the
            // import connection appears. Inspect the live lock wait instead.
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks
                 WHERE NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            f.call(&f.token, "/campaigns", Some(request.clone()), STALE)
                .await;
            gate.commit().await.unwrap();
        });
        result.unwrap();
    };
    tokio::time::timeout(std::time::Duration::from_secs(20), race)
        .await
        .expect("the campaign must not wait for a concurrent import");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM oe_access_reviews")
        .fetch_one(&f.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let opened = f.call(&f.token, "/campaigns", Some(request), CREATED).await;
    let history = f.history(opened["id"].as_str().unwrap()).await;
    let items = history.as_array().unwrap();
    assert_eq!(items.len(), 2);
    for item in items {
        let end: chrono::DateTime<chrono::Utc> =
            serde_json::from_value(item["deadline"].clone()).unwrap();
        assert_eq!(end.timestamp_micros(), short.valid_until.timestamp_micros());
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn review_window_cannot_start_outside_the_owners_term(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut short = f.licenses.require().await.unwrap();
    short.revision += 1;
    short.valid_until = chrono::Utc::now() + chrono::Duration::minutes(30);
    let (issuer, _) = signer();
    f.licenses.import(&issue(&issuer, &short)).await.unwrap();
    let mut request = f.campaign().await;
    request["start_minutes"] = json!(45);
    f.call(&f.token, "/campaigns", Some(request.clone()), STALE)
        .await;
    request["start_minutes"] = json!(20);
    request["review_minutes"] = json!(50);
    let opened = f.call(&f.token, "/campaigns", Some(request), CREATED).await;
    let group = opened["id"].as_str().unwrap();
    for item in f.history(group).await.as_array().unwrap() {
        assert_eq!(item["status"], "scheduled");
        let deadline: chrono::DateTime<chrono::Utc> =
            serde_json::from_value(item["deadline"].clone()).unwrap();
        assert_eq!(
            deadline.timestamp_micros(),
            short.valid_until.timestamp_micros()
        );
    }
    f.stop_campaign(group, SAVED).await;
    assert!(
        f.history(group)
            .await
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["status"] == "withdrawn")
    );
    assert_eq!(f.mine().await, json!([]));
}
