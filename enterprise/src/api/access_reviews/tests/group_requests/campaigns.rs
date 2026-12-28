use super::*;
mod recovery;
mod repeats;

const BATCH: &str = "/group-requests/campaigns";
const CREATED: StatusCode = StatusCode::CREATED;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

impl Group {
    async fn batch(&self) -> Value {
        let mut grants = vec![];
        for seat in [self.seat, self.second] {
            let mut request = self.request(seat).await;
            let fields = request.as_object_mut().unwrap();
            fields.remove("purpose");
            fields.remove("reference");
            grants.push(request);
        }
        grants[0]["review_minutes"] = json!(30);
        grants[0]["remind_minutes"] = json!(30);
        json!({"grants":grants,"purpose":"End seasonal access","reference":"PRIVATE-batch","start_minutes":0})
    }
    async fn launch(&self, input: Value, status: StatusCode) -> Value {
        self.f.call(&self.f.token, BATCH, Some(input), status).await
    }
    async fn stop(&self, id: &str, status: StatusCode) {
        self.f
            .call(
                &self.f.token,
                &format!("{BATCH}/{id}/withdraw"),
                Some(json!({"reference":"PRIVATE-release"})),
                status,
            )
            .await;
    }
    async fn series(&self, id: &str) -> Value {
        self.f
            .call(
                &self.f.token,
                &format!("?campaign_id={id}"),
                None,
                StatusCode::OK,
            )
            .await["items"]
            .clone()
    }
}

fn item(rows: &Value, seat: Uuid) -> &Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["seat_id"] == json!(seat))
        .unwrap()
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn delayed_group_routes_remain_reserved_and_only_the_named_reviewer_gets_a_reminder(
    pool: PgPool,
) {
    let group = Group::new(pool.clone()).await;
    let f = &group.f;
    let mut input = group.batch().await;
    let second = f
        .store
        .add_employee(&f.admin, "Second reviewer")
        .await
        .unwrap()
        .id;
    let reader = f.store.employee_session(&f.admin, second).await.unwrap();
    enroll(&pool, second).await;
    input["grants"][1]["reviewer_id"] = json!(second);
    input["start_minutes"] = json!(10);
    let record = group.launch(input.clone(), CREATED).await;
    let id = record["id"].as_str().unwrap();
    let first = item(&record["items"], group.seat)["id"].as_str().unwrap();
    let other = item(&record["items"], group.second)["id"].as_str().unwrap();
    let rows = group.series(id).await;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["starts_at"], rows[1]["starts_at"]);
    assert_ne!(rows[0]["deadline"], rows[1]["deadline"]);
    for row in rows.as_array().unwrap() {
        assert_eq!(row["status"], "scheduled");
        assert_eq!(row["reminder_due"], false);
    }
    assert_eq!(f.mine().await, json!([]));
    group.decide(first, "remove", STALE).await;
    f.call(&f.token, PATH, Some(group.request(group.seat).await), STALE)
        .await;
    group.launch(input, STALE).await;
    sqlx::query("UPDATE oe_group_request_reviews SET starts_at=opened_at,remind_at=remind_at-interval '10 minutes'").execute(&pool).await.unwrap();
    let due = f
        .call(
            &f.reader,
            &format!("/mine?due_only=true&campaign_id={id}"),
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(due["items"].as_array().unwrap().len(), 1);
    assert_eq!(due["items"][0]["id"], first);
    assert_eq!(due["items"][0]["reminder_due"], true);
    assert_eq!(
        f.call(&reader, "/mine?due_only=true", None, StatusCode::OK)
            .await["items"],
        json!([])
    );
    assert_eq!(
        f.call(&reader, "/mine", None, StatusCode::OK).await["items"][0]["id"],
        other
    );
    group.decide(other, "keep", MISSING).await;
    group.decide(first, "remove", SAVED).await;
    let vote = json!({"decision":"remove","reference":"PRIVATE-other"});
    f.call(
        &reader,
        &format!("{PATH}/{other}/decision"),
        Some(vote),
        SAVED,
    )
    .await;
    assert_eq!(f.mine().await, json!([]));
    let rows = group.series(id).await;
    assert_eq!(item(&rows, group.second)["route_revision"], 2);
    for row in rows.as_array().unwrap() {
        assert_eq!(row["status"], "removed");
        assert_eq!(row["group_revision"], 1);
        assert_eq!(row["reminder_due"], false);
    }
    group.stop(id, STALE).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_batch_reserves_no_route_if_another_is_invalid_or_conflicting(pool: PgPool) {
    let group = Group::new(pool.clone()).await;
    let f = &group.f;
    let valid = group.batch().await;
    for size in [0, 1, 26] {
        let mut input = valid.clone();
        input["grants"] = json!(vec![valid["grants"][0].clone(); size]);
        group.launch(input, INVALID).await;
    }
    for (field, value) in [
        ("review_minutes", 0),
        ("review_minutes", 10081),
        ("remind_minutes", 0),
        ("remind_minutes", 91),
    ] {
        let mut input = valid.clone();
        input["grants"][1][field] = json!(value);
        group.launch(input, INVALID).await;
    }
    let mut duplicate = valid.clone();
    duplicate["grants"][1] = valid["grants"][0].clone();
    group.launch(duplicate, INVALID).await;
    let mut stale = valid.clone();
    stale["grants"][1]["group_revision"] = json!(2);
    group.launch(stale, STALE).await;
    let mut self_review = valid.clone();
    self_review["grants"][1]["reviewer_id"] = json!(f.employee.id());
    group.launch(self_review, STALE).await;
    f.call(&f.reader, BATCH, Some(valid.clone()), StatusCode::FORBIDDEN)
        .await;
    assert_eq!(f.mine().await, json!([]));
    let first = group.open(group.seat).await;
    group.launch(valid.clone(), STALE).await;
    assert_eq!(f.mine().await.as_array().unwrap().len(), 1);
    group.decide(&first, "keep", SAVED).await;
    let send = || {
        f.client
            .post(format!("{}{BATCH}", f.page))
            .bearer_auth(&f.token)
            .json(&valid)
            .send()
    };
    let (left, right) = tokio::join!(send(), send());
    let mut codes = [
        left.unwrap().status().as_u16(),
        right.unwrap().status().as_u16(),
    ];
    codes.sort();
    assert_eq!(codes, [201, 409]);
    assert_eq!(f.mine().await.as_array().unwrap().len(), 2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM oe_group_request_reviews WHERE campaign_id IS NOT NULL"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        2
    );
}
