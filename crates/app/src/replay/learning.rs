use super::*;

struct Panel {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl Panel {
    fn new(f: &Learning, task: Uuid, token: &str) -> Self {
        Self {
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            url: format!("{}/api/v1/tasks/{task}/learning", f.url),
            token: token.to_owned(),
        }
    }

    async fn get(&self) -> reqwest::Response {
        self.client
            .get(&self.url)
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
    }

    async fn view(&self) -> Value {
        let response = self.get().await.error_for_status().unwrap();
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        let view = response.json::<Value>().await.unwrap();
        let body = view.to_string();
        assert!(
            !body.contains("PRIVATE") && !body.contains("127.0.0.1") && !body.contains(&self.token)
        );
        view
    }

    async fn post(&self, view: &Value, mut input: Value, expected: StatusCode) -> Value {
        input["review_token"] = view["review_token"].clone();
        let response = self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .json(&input)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, expected, "{body}");
        assert!(!body.contains("PRIVATE"));
        serde_json::from_str(&body).unwrap_or(Value::Null)
    }
}

async fn correction(f: &Learning) -> (Uuid, Uuid) {
    let task = f
        .store
        .submit(
            &f.admin,
            f.seat,
            "PRIVATE work",
            json!({"note":"PRIVATE source"}),
            "desk",
        )
        .await
        .unwrap();
    let note = f
        .store
        .correct(
            &f.admin,
            task.id,
            Correction {
                scope: FeedbackScope::Task,
                revision: task.revision,
                note: "PRIVATE correction".into(),
            },
        )
        .await
        .unwrap();
    (task.id, note)
}

fn draft(note: Uuid) -> Value {
    json!({"action":"draft","duty":"match","basis":{"kind":"feedback","feedback_id":note}})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn subject_lookup_finds_older_provenance_without_reviving_withdrawn_methods(
    pool: sqlx::PgPool,
) {
    let f = learning(&pool).await;
    let (source, note) = correction(&f).await;
    let original = f
        .store
        .suggest_skill(
            &f.admin,
            source,
            serde_json::from_value(json!({
                "name":"year-close","duty":"match","method":"Check the annual remittance register.",
                "basis":draft(note)["basis"],
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO seat_skill_versions(id,seat_id,task_id,role_digest,name,duty,method,feedback_id,proposed_by)
         SELECT gen_random_uuid(),v.seat_id,v.task_id,v.role_digest,'monthly-'||n,v.duty,
            'Check the monthly register.',v.feedback_id,v.proposed_by
         FROM seat_skill_versions v CROSS JOIN generate_series(1,110) n WHERE v.id=$1",
    ).bind(original).execute(&pool).await.unwrap();
    let task = f
        .store
        .submit(&f.admin, f.seat, "Current review", json!({}), "current")
        .await
        .unwrap();
    let panel = Panel::new(&f, task.id, &f.token);
    assert!(!panel.view().await.to_string().contains("annual remittance"));
    assert!(
        !f.store
            .seat_skills(&f.admin, f.seat)
            .await
            .unwrap()
            .iter()
            .any(|m| m.id == original)
    );
    let find = |token: &str, subject: &str| {
        panel
            .client
            .post(format!("{}/find", panel.url))
            .bearer_auth(token)
            .json(&json!({
                "seat_id": f.seat,"revision":task.revision,"subject":subject,
            }))
    };
    let reply = find(&f.token, "ANNUAL REMITTANCE").send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(reply.headers()["cache-control"], "private, no-store");
    let tag = reply.headers()["etag"].clone();
    let found = reply.json::<Value>().await.unwrap();
    assert_eq!(found["matches"].as_array().unwrap().len(), 1);
    let hit = &found["matches"][0];
    assert_eq!(hit["id"], json!(original));
    assert_eq!(hit["source_task"], json!(source));
    assert_eq!(hit["basis"], "feedback");
    assert_eq!(hit["eligible_for_primary"], false);
    assert!(!found.to_string().contains("PRIVATE"));
    let other = f.store.add_employee(&f.admin, "Member").await.unwrap().id;
    f.store
        .add_membership(&f.admin, other, f.team, "member")
        .await
        .unwrap();
    let token = f.store.employee_session(&f.admin, other).await.unwrap();
    assert_eq!(
        find(&token, "annual").send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        find(&f.token, " %_ ")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["matches"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    f.store.revoke_feedback(&f.admin, note).await.unwrap();
    let stale = find(&f.token, "ANNUAL REMITTANCE")
        .header("if-match", tag)
        .send()
        .await
        .unwrap();
    assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
    let after = find(&f.token, "annual")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(after["matches"], json!([]));
    assert!(!after.to_string().contains(&source.to_string()));
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn history_and_draft_retries_follow_current_method_source_rules(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let (task, note) = correction(&f).await;
    let panel = Panel::new(&f, task, &f.token);
    let api = format!("{}/api/v1", f.url);
    let list = async || {
        panel
            .client
            .get(format!("{api}/seats/{}/skills", f.seat))
            .bearer_auth(&f.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Vec<Value>>()
            .await
            .unwrap()
    };
    let submit = |method: &str| {
        panel.client.post(format!("{api}/tasks/{task}/skills")).bearer_auth(&f.token)
            .json(&json!({"name":"check","method":method,"duty":"match","basis":draft(note)["basis"]}))
            .send()
    };
    let generate = |duty: &str| {
        panel
            .client
            .post(format!("{api}/tasks/{task}/skills/draft"))
            .bearer_auth(&f.token)
            .json(&json!({"duty":duty,"basis":draft(note)["basis"]}))
            .send()
    };
    let rules = |revision, rules: Value| {
        f.store.set_source_rules(
            &f.admin,
            f.seat,
            serde_json::from_value(json!({"expected_revision":revision,"rules":rules})).unwrap(),
        )
    };
    let authored = "Verify the sample against the original statement.";
    assert_eq!(
        submit(authored).await.unwrap().status(),
        StatusCode::CREATED
    );
    let generated = generate("match")
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(list().await.len(), 2);

    let rule = |mode| json!({"id":"statement","source":"learning.skill","literal":"original statement","mode":mode});
    let block =
        json!({"id":"records","source":"human.feedback","literal":"Cross-check","mode":"block"});
    rules(0, json!([rule("report_only"), block])).await.unwrap();
    let seen = list().await;
    assert!(seen.iter().any(|m| m["method"] == authored));
    assert!(
        !seen
            .iter()
            .any(|m| m["generated"] == true && m.get("method").is_some())
    );
    assert_eq!(panel.view().await["methods"].as_array().unwrap().len(), 1);
    assert_eq!(
        generate("match").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        generate("exception").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    rules(1, json!([rule("redact"), block])).await.unwrap();
    assert!(list().await.iter().all(|m| m.get("method").is_none()));
    assert_eq!(panel.view().await["methods"], json!([]));
    assert_eq!(
        submit(authored).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    rules(2, json!([])).await.unwrap();
    let retry = generate("match").await.unwrap();
    assert_eq!(retry.status(), StatusCode::OK);
    assert_eq!(retry.json::<Value>().await.unwrap()["id"], generated["id"]);
    assert!(list().await.iter().all(|m| m["method"].is_string()));

    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,$1,$2)")
        .bind(json!({"deny_model_sources":["human.feedback"]}))
        .bind(f.admin.id())
        .execute(&pool)
        .await
        .unwrap();
    assert!(list().await.iter().all(|m| m.get("method").is_none()));
    assert_eq!(
        generate("match").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        submit("Check the dates.").await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn an_old_learning_view_cannot_reverse_an_intervening_decision(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let (task, _) = correction(&f).await;
    let owner = Panel::new(&f, task, &f.token);
    let original = owner.view().await;
    let review = |auto| json!({"action":"review","auto_promote":auto});
    owner.post(&original, review(true), StatusCode::OK).await;
    owner
        .post(&owner.view().await, review(false), StatusCode::OK)
        .await;
    owner
        .post(&original, review(true), StatusCode::CONFLICT)
        .await;
    let current = owner.view().await;
    assert_eq!(current["auto_promote"], false);
    owner.post(&current, review(true), StatusCode::OK).await;
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn desk_requires_current_review_and_confirms_replay_consequences(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let (task, note) = correction(&f).await;
    let owner = Panel::new(&f, task, &f.token);
    let user = f.store.add_employee(&f.admin, "Reviewer").await.unwrap().id;
    let session = f.store.employee_session(&f.admin, user).await.unwrap();
    let reviewer = Panel::new(&f, task, &session);
    assert_eq!(reviewer.get().await.status(), StatusCode::NOT_FOUND);
    f.store
        .add_membership(&f.admin, user, f.team, "reviewer")
        .await
        .unwrap();
    let initial = reviewer.view().await;
    assert_eq!(initial["seat_id"], json!(f.seat));
    assert_eq!(initial["task_id"], json!(task));
    assert_eq!(
        initial["primary"],
        json!({"id":f.profile,"label":"Replay","can_replay":true})
    );
    assert_eq!(initial["duties"][0]["id"], "match");
    assert_eq!(initial["evidence"][0]["basis"], draft(note)["basis"]);
    assert_eq!(initial["owner"], false);
    assert_eq!(initial["auto_promote"], Value::Null);
    assert_eq!(initial["replay_may_activate"], false);
    let enable = json!({"action":"review","auto_promote":true});
    reviewer
        .post(&initial, enable.clone(), StatusCode::FORBIDDEN)
        .await;
    let id = reviewer
        .post(&initial, draft(note), StatusCode::CREATED)
        .await["id"]
        .clone();
    let reviewed = reviewer.view().await;
    assert_eq!(reviewed["methods"][0]["replay"], "untested");
    assert_eq!(reviewed["methods"][0]["can_replay"], true);
    let replay = json!({"action":"replay","version":id});
    let own_view = owner.view().await;
    owner
        .post(&reviewed, enable.clone(), StatusCode::CONFLICT)
        .await;
    owner.post(&own_view, enable, StatusCode::OK).await;
    reviewer
        .post(&reviewed, replay.clone(), StatusCode::CONFLICT)
        .await;
    let current = reviewer.view().await;
    assert_eq!(current["replay_may_activate"], true);
    assert_eq!(current["methods"][0]["replay"], "untested");
    let result = reviewer.post(&current, replay, StatusCode::OK).await;
    assert_eq!(result["activated"], true);
    let tested = reviewer.view().await;
    let method = &tested["methods"][0];
    assert_eq!(method["active"], true);
    assert_eq!(method["replay"], "passed");
    assert_eq!(method["can_unpin"], false);
    let unpin = json!({"action":"pin","name":method["name"],"expected":id,"version":null});
    reviewer
        .post(&tested, unpin.clone(), StatusCode::FORBIDDEN)
        .await;
    let tested_by_owner = owner.view().await;
    assert_eq!(tested_by_owner["methods"][0]["can_unpin"], true);
    assert_eq!(tested_by_owner["auto_promote"], true);
    owner
        .post(
            &tested_by_owner,
            json!({"action":"pin","name":method["name"],"expected":id}),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    owner.post(&tested_by_owner, unpin, StatusCode::OK).await;
    let inactive = owner.view().await;
    assert_eq!(inactive["methods"][0]["can_pin"], true);
    owner
        .post(
            &inactive,
            json!({"action":"pin","name":method["name"],"expected":null,"version":id}),
            StatusCode::OK,
        )
        .await;
    f.store
        .add_membership(&f.admin, user, f.team, "member")
        .await
        .unwrap();
    assert_eq!(reviewer.get().await.status(), StatusCode::NOT_FOUND);
    reviewer
        .post(&tested, draft(note), StatusCode::NOT_FOUND)
        .await;
    f.store
        .add_membership(&f.admin, user, f.team, "reviewer")
        .await
        .unwrap();
    reviewer
        .post(&tested, draft(note), StatusCode::CONFLICT)
        .await;
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn only_current_reviewed_receipts_appear_and_a_pending_action_blocks_pinning(
    pool: sqlx::PgPool,
) {
    let f = learning(&pool).await;
    let runtime = Runtime::new(std::time::Duration::from_secs(5)).unwrap();
    let (task, _) = f.approved(&runtime, "learning-choices").await;
    let panel = Panel::new(&f, task, &f.token);
    assert_eq!(panel.view().await["checkpoint"], false);
    let Step::Verified { attempt_id, .. } = runtime.step(&f.store, None).await.unwrap() else {
        panic!()
    };
    assert_eq!(
        runtime.step(&f.store, None).await.unwrap(),
        Step::OutcomeReview { task_id: task }
    );
    let before = panel.view().await;
    assert_eq!(before["evidence"], json!([]));
    let revision = before["revision"].as_i64().unwrap();
    f.store
        .verify_outcome(&f.admin, task, revision, None)
        .await
        .unwrap();
    let private = f
        .store
        .correct(
            &f.admin,
            task,
            Correction {
                revision,
                scope: FeedbackScope::Personal,
                note: "PRIVATE preference".into(),
            },
        )
        .await
        .unwrap();
    let view = panel.view().await;
    assert!(!view.to_string().contains(&private.to_string()));
    assert_eq!(view["evidence"].as_array().unwrap().len(), 1);
    let receipt = &view["evidence"][0];
    assert_eq!(receipt["capability"], "fixture.record.put");
    assert_eq!(
        receipt["basis"],
        json!({"kind":"receipt","attempt_id":attempt_id})
    );
    let request = json!({"action":"draft","duty":"match","basis":receipt["basis"]});
    panel
        .post(&view, request.clone(), StatusCode::CREATED)
        .await;
    let available = panel.view().await;
    f.store
        .revoke(&f.admin, Revocable::Binding, f.binding)
        .await
        .unwrap();
    panel.post(&available, request, StatusCode::CONFLICT).await;
    let after = panel.view().await;
    assert_eq!(after["methods"], json!([]));
    assert_eq!(after["evidence"], json!([]));
    assert_eq!(f.writes.load(Ordering::SeqCst), 1);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn withdrawn_version_is_hidden_and_the_owner_can_restore_earlier_guidance(
    pool: sqlx::PgPool,
) {
    let f = learning(&pool).await;
    let (task, note) = correction(&f).await;
    let panel = Panel::new(&f, task, &f.token);
    let initial = panel.view().await;
    let first = panel.post(&initial, draft(note), StatusCode::CREATED).await["id"].clone();
    let test = |version: &Value| json!({"action":"replay","version":version});
    panel
        .post(&panel.view().await, test(&first), StatusCode::OK)
        .await;
    let revision = panel.view().await["revision"].as_i64().unwrap();
    let next = f
        .store
        .correct(
            &f.admin,
            task,
            Correction {
                scope: FeedbackScope::Task,
                revision,
                note: "PRIVATE revision".into(),
            },
        )
        .await
        .unwrap();
    let second = panel
        .post(&panel.view().await, draft(next), StatusCode::CREATED)
        .await["id"]
        .clone();
    panel
        .post(&panel.view().await, test(&second), StatusCode::OK)
        .await;
    let choices = panel.view().await;
    let name = &choices["methods"][0]["name"];
    let pin =
        |version: &Value| json!({"action":"pin","name":name,"expected":null,"version":version});
    panel.post(&choices, pin(&second), StatusCode::OK).await;
    let active = panel.view().await;
    assert_eq!(active["methods"][1]["expected"], second);
    // Bury both tested versions under more untested drafts than either
    // history window can hold. The new drafts rely on the second source.
    let pinned: Uuid = serde_json::from_value(second.clone()).unwrap();
    let prior: Uuid = serde_json::from_value(first.clone()).unwrap();
    sqlx::query(
        "INSERT INTO seat_skill_versions(id,seat_id,task_id,role_digest,name,duty,method,feedback_id,proposed_by)
         SELECT gen_random_uuid(),v.seat_id,v.task_id,v.role_digest,v.name,v.duty,
            'Compare statement ' || i,v.feedback_id,v.proposed_by
         FROM seat_skill_versions v CROSS JOIN generate_series(1,128) i WHERE v.id=$1",
    )
    .bind(pinned)
    .execute(&pool)
    .await
    .unwrap();
    let active = panel.view().await;
    let methods = active["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 40);
    assert!(
        methods
            .iter()
            .any(|m| m["id"] == second && m["active"] == true)
    );
    assert!(
        methods
            .iter()
            .any(|m| m["id"] == first && m["can_pin"] == true)
    );
    let history = f.store.seat_skills(&f.admin, f.seat).await.unwrap();
    assert_eq!(history.len(), 100);
    assert!(history.iter().any(|m| m.id == pinned && m.active));
    assert!(history.iter().any(|m| m.id == prior && m.replayed));
    f.store.revoke_feedback(&f.admin, next).await.unwrap();
    let withdrawn = panel.view().await;
    assert!(!withdrawn.to_string().contains(second.as_str().unwrap()));
    assert!(!withdrawn.to_string().contains(&next.to_string()));
    assert_eq!(withdrawn["methods"].as_array().unwrap().len(), 1);
    assert_eq!(withdrawn["methods"][0]["expected"], Value::Null);
    assert_eq!(withdrawn["methods"][0]["can_pin"], true);
    panel.post(&active, pin(&first), StatusCode::CONFLICT).await;
    panel.post(&withdrawn, pin(&first), StatusCode::OK).await;
    assert_eq!(panel.view().await["methods"][0]["active"], true);
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_full_set_of_pins_still_shows_new_drafts_and_prior_passes(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let (task, note) = correction(&f).await;
    let panel = Panel::new(&f, task, &f.token);
    let version = panel
        .post(&panel.view().await, draft(note), StatusCode::CREATED)
        .await["id"]
        .clone();
    panel
        .post(
            &panel.view().await,
            json!({"action":"replay","version":version}),
            StatusCode::OK,
        )
        .await;
    let source: Uuid = serde_json::from_value(version).unwrap();
    // Seed the maximum eight active methods, with two earlier passes each.
    sqlx::query(
        "WITH saved AS (
            INSERT INTO seat_skill_versions(id,seat_id,task_id,role_digest,name,duty,method,feedback_id,proposed_by,created_at)
            SELECT gen_random_uuid(),seat_id,task_id,role_digest,'check-'||n,duty,method,feedback_id,proposed_by,
                   created_at-make_interval(hours=>age)
            FROM seat_skill_versions CROSS JOIN generate_series(1,8) n CROSS JOIN generate_series(1,3) age
            WHERE id=$1 RETURNING id,seat_id,name,created_at
        ), passed AS (
            INSERT INTO seat_skill_checks(skill_id,model_id,suite_digest,state)
            SELECT s.id,c.model_id,c.suite_digest,c.state FROM saved s JOIN seat_skill_checks c ON c.skill_id=$1
        )
        INSERT INTO seat_skill_heads(seat_id,name,version)
        SELECT DISTINCT ON (name) seat_id,name,id FROM saved ORDER BY name,created_at DESC",
    ).bind(source).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO seat_skill_versions(id,seat_id,task_id,role_digest,name,duty,method,feedback_id,proposed_by)
         SELECT gen_random_uuid(),seat_id,task_id,role_digest,'draft-'||n,duty,method,feedback_id,proposed_by
         FROM seat_skill_versions CROSS JOIN generate_series(1,128) n WHERE id=$1",
    ).bind(source).execute(&pool).await.unwrap();
    let view = panel.view().await;
    let methods = view["methods"].as_array().unwrap();
    assert_eq!(methods.len(), 40);
    assert_eq!(methods.iter().filter(|m| m["active"] == true).count(), 8);
    assert_eq!(methods.iter().filter(|m| m["can_pin"] == true).count(), 16);
    assert_eq!(
        methods.iter().filter(|m| m["replay"] == "untested").count(),
        16
    );
    let history = f.store.seat_skills(&f.admin, f.seat).await.unwrap();
    assert_eq!(history.len(), 100);
    assert_eq!(history.iter().filter(|m| m.active).count(), 8);
    assert_eq!(history.iter().filter(|m| !m.replayed).count(), 76);
    f.server.abort();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn draft_is_bound_to_the_reviewed_task_seat_and_role(pool: sqlx::PgPool) {
    let f = learning(&pool).await;
    let (task, note) = correction(&f).await;
    let panel = Panel::new(&f, task, &f.token);
    let initial = panel.view().await;
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/billing.json")).unwrap();
    role.duties[0].description = "Review a different responsibility.".into();
    let changed = f.store.publish_role(&f.admin, role).await.unwrap();
    f.store
        .pin_role(
            &f.admin,
            f.seat,
            openemployee_store::RolePin {
                expected_digest: initial["role_digest"].as_str().unwrap().into(),
                digest: changed.clone(),
            },
        )
        .await
        .unwrap();
    panel
        .post(&initial, draft(note), StatusCode::CONFLICT)
        .await;
    let updated = panel.view().await;
    assert_eq!(updated["role_digest"], changed);
    assert_eq!(updated["primary"]["can_replay"], false);
    assert_eq!(updated["methods"], json!([]));
    let other = f
        .store
        .deploy(
            &f.admin,
            serde_json::from_value(json!({
                "team_id":f.team,"name":"Relief","role":"billing","digest":changed,
                "mode":"supervised","primary":f.profile,"bindings":[f.binding]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    f.store
        .transfer(&f.admin, task, other, updated["revision"].as_i64().unwrap())
        .await
        .unwrap();
    panel
        .post(&updated, draft(note), StatusCode::CONFLICT)
        .await;
    let moved = panel.view().await;
    assert_eq!(moved["seat_id"], json!(other));
    assert_eq!(moved["evidence"], json!([]));
    panel.post(&moved, draft(note), StatusCode::FORBIDDEN).await;
    assert_eq!(f.writes.load(Ordering::SeqCst), 0);
    f.server.abort();
}
