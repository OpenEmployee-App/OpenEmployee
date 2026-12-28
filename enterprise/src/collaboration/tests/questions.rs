use super::*;
use std::collections::BTreeSet;

impl Interview {
    async fn selected_questions(&self) -> Value {
        let input = json!({"kind":"invite","permission":"question_expert","topics":["outputs"],
            "participant":self.member_id,"minutes":60});
        let res = self.send(&self.admin, 1, input).await;
        assert_eq!(res.status(), StatusCode::OK);
        let guest = self.get(&self.member).await.error_for_status().unwrap();
        assert_eq!(guest.headers()[header::CACHE_CONTROL], "private, no-store");
        let view: Value = guest.json().await.unwrap();
        assert_eq!(view["visibility"], "selected_questions");
        assert_eq!(view["topics"], json!(["outputs"]));
        assert_eq!(
            view.as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            [
                "id",
                "revision",
                "permission",
                "visibility",
                "questions",
                "topics",
                "invitation_id",
                "expires_at",
                "access_until",
                "checked_at"
            ]
            .into()
        );
        view
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn question_only_does_not_load_recommendations_or_unselected_evidence(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    let mut book = f
        .store
        .onboarding_session(&admin, f.session)
        .await
        .unwrap()
        .state
        .0;
    let full_answers = recommend(&mut book);
    for offer in &mut book.pending {
        offer.question = Some("Confidential cross-topic model question".into());
        offer.recommendation = "Confidential cross-topic model suggestion".into();
    }
    f.save_fixture(1, book).await;
    let view = f.selected_questions().await;
    assert_eq!(
        view["questions"],
        json!([{"topic":"outputs","question":Topic::Outputs.editor_question(),
        "answer":null,"pending":true,"correctable":false}])
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM oe_interview_invitations WHERE session_id=$1"
        )
        .bind(f.session)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );
    let second =
        json!({"kind":"invite","permission":"coauthor","participant":f.member_id,"minutes":15});
    assert_eq!(
        f.send(&f.admin, 1, second).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.send_from(&f.member, 1, &view, full_answers)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let answer =
        json!({"kind":"answer","answers":[{"topic":"outputs","answer":"File the return record."}]});
    let response = f.send_from(&f.member, 1, &view, answer).await;
    assert_eq!(response.status(), StatusCode::OK);
    let saved: Value = response.json().await.unwrap();
    assert_eq!(saved["invitation"], view["invitation_id"]);
    let guest = f.get(&f.member).await.json::<Value>().await.unwrap();
    assert_eq!(guest["questions"][0]["answer"], "File the return record.");
    let index = f.index(&f.member).await;
    assert_eq!(index["items"][0]["visibility"], "selected_questions");
    for value in [&view, &guest, &index, &saved] {
        let raw = value.to_string();
        for hidden in [
            "Confidential",
            "Museum loans",
            "responsibilities",
            "recurrence",
            "input:1",
            "Coordinate return dates",
        ] {
            assert!(!raw.contains(hidden));
        }
    }
    let linked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oe_interview_history
         WHERE session_id=$1 AND question_grant_id=$2 AND invitation_id IS NULL",
    )
    .bind(f.session)
    .bind(Uuid::parse_str(view["invitation_id"].as_str().unwrap()).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(linked, 2);
    let owner = f.get(&f.admin).await.json::<Value>().await.unwrap();
    assert_eq!(owner["workbook"]["pending"].as_array().unwrap().len(), 2);
    assert!(owner.to_string().contains("Confidential"));
    assert_eq!(owner["invitations"][0]["permission"], "question_expert");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn the_same_topic_in_a_draft_does_not_grant_handbook_or_publication_access(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool.clone()).await;
    let (digest, mut book) = prepared_draft(&f).await;
    let line = book
        .draft
        .as_ref()
        .unwrap()
        .handbook
        .iter()
        .position(|v| v.topic == Topic::Outputs)
        .unwrap();
    book.decisions.get_mut(&Topic::Outputs).unwrap().answer = "The approved receipt".into();
    book.draft.as_mut().unwrap().handbook[line].guidance = "Internal handbook wording".into();
    f.save_fixture(1, book).await;
    let guest = f.selected_questions().await;
    assert_eq!(
        guest["questions"],
        json!([{"topic":"outputs","question":Topic::Outputs.editor_question(),
        "answer":"The approved receipt","pending":false,"correctable":false}])
    );
    assert!(!guest.to_string().contains("Internal handbook wording"));
    for action in [
        json!({"kind":"revise","entry":line,"guidance":"Change this entry."}),
        json!({"kind":"answer","correct":true,"answers":[{"topic":"outputs","answer":"Replace and drop the role."}]}),
        json!({"kind":"review","digest":digest,"approve":true,"note":"accept"}),
        json!({"kind":"publish","digest":digest}),
    ] {
        assert_eq!(
            f.send_from(&f.member, 1, &guest, action).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    let owner = f.index(&f.admin).await;
    let id = &owner["items"][0]["revocable"][0]["id"];
    assert_eq!(*id, guest["invitation_id"]);
    assert_eq!(
        f.send(&f.admin, 1, json!({"kind":"revoke","invitation":id}))
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
    f.invite("coauthor").await;
    let full = f.get(&f.member).await.json::<Value>().await.unwrap();
    assert_eq!(full["visibility"], "whole_interview");
    assert_eq!(
        full["workbook"]["draft"]["handbook"][line]["guidance"],
        "Internal handbook wording"
    );
    let blocked = f
        .send_from(
            &f.member,
            1,
            &guest,
            json!({"kind":"revise","entry":line,"guidance":"Stale."}),
        )
        .await;
    assert_eq!(blocked.status(), StatusCode::CONFLICT);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn limited_access_fences_expiry_identity_changes_and_reused_reviewer_assignments(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool.clone()).await;
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    let mut book = f
        .store
        .onboarding_session(&admin, f.session)
        .await
        .unwrap()
        .state
        .0;
    recommend(&mut book);
    f.save_fixture(1, book).await;
    let answer = json!({"kind":"answer","answers":[{"topic":"outputs","answer":"Check the signed voucher."}]});
    let expired = f.selected_questions().await;
    sqlx::query("UPDATE oe_interview_question_grants SET expires_at=clock_timestamp()")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.index(&f.member).await["items"], json!([]));
    assert_eq!(
        f.send_from(&f.member, 1, &expired, answer.clone())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    for kind in ["admin", "employee"] {
        let removed = f.selected_questions().await;
        assert_ne!(expired["invitation_id"], removed["invitation_id"]);
        assert_eq!(
            f.send_from(&f.member, 1, &expired, answer.clone())
                .await
                .status(),
            StatusCode::CONFLICT
        );
        sqlx::query("UPDATE principals SET identity_revision=gen_random_uuid() WHERE kind=$1")
            .bind(kind)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(f.index(&f.member).await["items"], json!([]));
        assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            f.send_from(&f.member, 1, &removed, answer.clone())
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        let remove = json!({"kind":"revoke","invitation":removed["invitation_id"]});
        assert_eq!(f.send(&f.admin, 1, remove).await.status(), StatusCode::OK);
    }
    let current = f.selected_questions().await;
    assert_eq!(
        f.send_from(&f.member, 1, &current, answer).await.status(),
        StatusCode::OK
    );
    let withdraw = json!({"kind":"revoke","invitation":current["invitation_id"]});
    assert_eq!(f.send(&f.admin, 2, withdraw).await.status(), StatusCode::OK);
    let rest = json!({"kind":"answer","answers":[
        {"topic":"responsibilities","answer":"Coordinate loan returns."},
        {"topic":"recurrence","answer":"Every business day."}]});
    assert_eq!(f.send(&f.admin, 2, rest).await.status(), StatusCode::OK);
    let (digest, book) = prepared_draft(&f).await;
    f.save_fixture(3, book).await;
    let review =
        json!({"kind":"invite","participant":f.member_id,"permission":"reviewer","minutes":10});
    assert_eq!(f.send(&f.admin, 3, review).await.status(), StatusCode::OK);
    let approve = json!({"kind":"review","digest":digest,"approve":true,"note":"Done"});
    assert_eq!(
        f.send(&f.member, 3, approve).await.status(),
        StatusCode::FORBIDDEN
    );
}
