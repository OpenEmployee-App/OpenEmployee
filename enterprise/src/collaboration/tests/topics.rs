use super::*;

const OK: StatusCode = StatusCode::OK;
const DENIED: StatusCode = StatusCode::FORBIDDEN;
const INVALID: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

impl Interview {
    fn subject_invitation(&self, topics: Value) -> Value {
        json!({"kind":"invite","permission":"subject_expert","participant":self.member_id,
               "minutes":60,"topics":topics})
    }

    async fn as_expert(&self) -> Value {
        self.get(&self.member)
            .await
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn open_expert(&self) -> Value {
        let input = self.subject_invitation(json!(["outputs"]));
        assert_eq!(self.send(&self.admin, 1, input).await.status(), OK);
        self.as_expert().await
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn expert_completes_only_assigned_questions_without_accepting_other_proposals(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool).await;
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    let mut book = f
        .store
        .onboarding_session(&admin, f.session)
        .await
        .unwrap()
        .state
        .0;
    let all = recommend(&mut book);
    let others: Vec<_> = book
        .pending
        .iter()
        .filter(|offer| offer.topic != Topic::Outputs)
        .collect();
    let expected = json!(others);
    f.save_fixture(1, book).await;
    for topics in [
        json!([]),
        json!(["budget"]),
        json!(["outputs", "authority"]),
        json!(["qualification"]),
        json!(["outputs", "outputs"]),
        json!(["unsupported"]),
        Value::Null,
    ] {
        assert_eq!(
            f.send(&f.admin, 1, f.subject_invitation(topics))
                .await
                .status(),
            INVALID
        );
    }
    let mut broad = f.subject_invitation(json!(["outputs"]));
    broad["permission"] = json!("coauthor");
    assert_eq!(f.send(&f.admin, 1, broad).await.status(), INVALID);
    let opened = f.open_expert().await;
    assert_eq!(opened["topics"], json!(["outputs"]));
    assert_eq!(opened["permission"], "subject_expert");
    assert_eq!(opened["invitations"], json!([]));
    assert_eq!(opened["can_publish"], false);
    assert_eq!(
        f.send_from(&f.member, 1, &opened, all.clone())
            .await
            .status(),
        DENIED
    );
    let selected = json!({"kind":"answer","answers":[{"topic":"outputs","answer":"Use the current register."}]});
    assert_eq!(
        f.send_from(&f.member, 1, &opened, selected).await.status(),
        OK
    );
    let view = f.as_expert().await;
    assert_eq!(view["revision"], 2);
    assert_eq!(view["workbook"]["pending"], expected);
    assert_eq!(
        view["workbook"]["decisions"]["outputs"]["evidence"],
        json!(["input:1"])
    );
    assert_eq!(view["workbook"]["decisions"].as_object().unwrap().len(), 1);
    let correction = json!({"kind":"answer","correct":true,"answers":[{"topic":"outputs","answer":"Keep a receipt."}]});
    assert_eq!(
        f.send_from(&f.member, 2, &view, correction.clone())
            .await
            .status(),
        DENIED
    );
    let mut rest = all;
    rest["answers"]
        .as_array_mut()
        .unwrap()
        .retain(|a| a["topic"] != "outputs");
    assert_eq!(f.send(&f.admin, 2, rest).await.status(), OK);
    let current = f.as_expert().await;
    assert_eq!(current["correctable_topics"], json!(["outputs"]));
    let unchanged = json!({"kind":"answer","correct":true,"answers":[
        {"topic":"outputs","answer":"  Use the current register. "}]});
    assert_eq!(
        f.send_from(&f.member, 3, &current, unchanged)
            .await
            .status(),
        INVALID
    );
    assert_eq!(
        f.send_from(&f.member, 3, &current, correction)
            .await
            .status(),
        OK
    );
    let saved = f.as_expert().await;
    assert_eq!(saved["workbook"]["decisions"].as_object().unwrap().len(), 3);
    assert_eq!(
        saved["workbook"]["decisions"]["outputs"]["answer"],
        "Keep a receipt."
    );
    let mut book = f
        .store
        .onboarding_session(&admin, f.session)
        .await
        .unwrap()
        .state
        .0;
    let next = recommend(&mut book);
    f.save_fixture(4, book).await;
    assert_eq!(f.send(&f.admin, 4, next).await.status(), OK);
    let later = f.as_expert().await;
    assert_eq!(later["correctable_topics"], json!([]));
    let destructive = json!({"kind":"answer","correct":true,"answers":[
        {"topic":"outputs","answer":"Change proof after the team already planned delivery."}]});
    assert_eq!(
        f.send_from(&f.member, 5, &later, destructive)
            .await
            .status(),
        DENIED
    );
    assert_eq!(f.as_expert().await["workbook"], later["workbook"]);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn scoped_handbook_edits_use_the_stored_topic_and_keep_publication_independent(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool).await;
    let (digest, book) = prepared_draft(&f).await;
    let entries = &book.draft.as_ref().unwrap().handbook;
    let selected = entries
        .iter()
        .position(|e| e.topic == Topic::Outputs)
        .unwrap();
    let other = entries
        .iter()
        .position(|e| e.topic == Topic::Responsibilities)
        .unwrap();
    f.save_fixture(1, book).await;
    let guest = f.open_expert().await;
    let change =
        |index| json!({"kind":"revise","entry":index,"guidance":"File a signed loan receipt."});
    for blocked in [
        change(other),
        change(999),
        json!({"kind":"answer","correct":true,"answers":[{"topic":"outputs","answer":"Remove later responses."}]}),
        json!({"kind":"review","digest":digest,"approve":true,"note":"ok"}),
        json!({"kind":"publish","digest":digest}),
    ] {
        assert_eq!(
            f.send_from(&f.member, 1, &guest, blocked).await.status(),
            DENIED
        );
    }
    assert_eq!(
        f.send_from(&f.member, 1, &guest, change(selected))
            .await
            .status(),
        OK
    );
    let saved = f.as_expert().await;
    assert_eq!(saved["revision"], 2);
    assert_eq!(
        saved["workbook"]["draft"]["handbook"][other],
        guest["workbook"]["draft"]["handbook"][other]
    );
    assert_eq!(
        saved["workbook"]["draft"]["handbook"][selected]["guidance"],
        "File a signed loan receipt."
    );
    let withdraw = json!({"kind":"revoke","invitation":saved["invitation_id"]});
    assert_eq!(f.send(&f.admin, 2, withdraw).await.status(), OK);
    let review =
        json!({"kind":"invite","permission":"reviewer","participant":f.member_id,"minutes":10});
    assert_eq!(f.send(&f.admin, 2, review).await.status(), OK);
    assert_eq!(f.as_expert().await["can_review"], false);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn replacement_and_reactivation_do_not_adopt_an_experts_unsaved_change(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let stale = f.open_expert().await;
    let withdraw = json!({"kind":"revoke","invitation":stale["invitation_id"]});
    assert_eq!(f.send(&f.admin, 1, withdraw).await.status(), OK);
    let next = f.subject_invitation(json!(["communication"]));
    assert_eq!(f.send(&f.admin, 1, next.clone()).await.status(), OK);
    let correction = json!({"kind":"answer","correct":true,"answers":[{"topic":"outputs","answer":"Old receipt."}]});
    assert_eq!(
        f.send_from(&f.member, 1, &stale, correction.clone())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.send(&f.member, 1, correction.clone()).await.status(),
        DENIED
    );
    for kind in ["employee", "admin"] {
        let current = f.as_expert().await;
        let index = f.index(&f.admin).await;
        assert_eq!(
            index["items"][0]["revocable"][0]["topics"],
            json!(["communication"])
        );
        sqlx::query("UPDATE principals SET identity_revision=gen_random_uuid() WHERE kind=$1")
            .bind(kind)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(f.index(&f.member).await["items"], json!([]));
        assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            f.send_from(&f.member, 1, &current, correction.clone())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        let revoke = json!({"kind":"revoke","invitation":current["invitation_id"]});
        assert_eq!(f.send(&f.admin, 1, revoke).await.status(), OK);
        assert_eq!(f.send(&f.admin, 1, next.clone()).await.status(), OK);
    }
}
