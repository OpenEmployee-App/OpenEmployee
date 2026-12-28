use super::*;

fn version(revision: i64) -> InterviewRevision {
    InterviewRevision {
        revision,
        request_id: Uuid::new_v4(),
    }
}

fn input(version: InterviewRevision) -> serde_json::Value {
    json!({"version":version,"title":"Clearance coordinator",
      "mission":"Confirm broadcast rights before scheduling.",
      "duties":[{"description":"Check music rights.","check":"Compare all licenses with the schedule.",
         "routine":{"situation":"The license covers the region.","expected":"Prepare the schedule."},
         "exception":{"situation":"Two licenses disagree.","expected":"Ask the producer to decide."}}],
      "gaps":["Confirm who handles weekend escalations."]})
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn a_teacher_can_complete_a_populated_148_interview_without_a_model(pool: sqlx::PgPool) {
    use sqlx::migrate::Migrator;
    let previous = Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 149)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    };
    previous.run(&pool).await.unwrap();
    let store = Store { pool: pool.clone() };
    let admin = store
        .authenticate(&store.bootstrap("Broadcast", "Owner").await.unwrap())
        .await
        .unwrap();
    let team = store.add_team(&admin, "Scheduling").await.unwrap().id;
    let employee = store.add_employee(&admin, "Teacher").await.unwrap().id;
    store
        .add_membership(&admin, employee, team, "owner")
        .await
        .unwrap();
    let editor = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    let mut book = store
        .start_onboarding(&editor, Uuid::new_v4(), setup(team))
        .await
        .unwrap();
    let id = book.id;
    for _ in 0..4 {
        let answers = book
            .state
            .next_topics()
            .into_iter()
            .map(|topic| InterviewAnswer {
                topic,
                answer: format!("Private decision for {topic:?}"),
            })
            .collect();
        book = store
            .answer_onboarding_directly(&editor, id, version(book.revision), answers, vec![])
            .await
            .unwrap();
    }
    let original = json!(book.state);
    assert!(original.get("teacher_draft_revision").is_none());
    crate::MIGRATOR.run(&pool).await.unwrap();
    let store = Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(
        json!(store.onboarding_session(&editor, id).await.unwrap().state),
        original
    );
    let v = version(book.revision);
    let submit = async |actor: &Human, body: serde_json::Value| {
        store
            .save_teacher_draft(actor, id, serde_json::from_value(body).unwrap(), vec![])
            .await
    };
    assert!(submit(&admin, input(v)).await.is_err());
    assert!(
        submit(&editor, input(version(v.revision - 1)))
            .await
            .is_err()
    );
    let lease = version(book.revision);
    store
        .claim_onboarding_round(&editor, id, lease)
        .await
        .unwrap();
    assert!(submit(&editor, input(v)).await.is_err());
    store
        .abandon_onboarding_round(&editor, id, lease)
        .await
        .unwrap();
    let mut duplicate = input(v);
    duplicate["duties"][0]["exception"]["situation"] =
        duplicate["duties"][0]["routine"]["situation"].clone();
    assert!(submit(&editor, duplicate).await.is_err());
    let mut extra = input(v);
    extra["capabilities"] = json!(["tracker.issue.rename"]);
    assert!(serde_json::from_value::<TeacherDraft>(extra).is_err());
    let (a, b) = tokio::join!(submit(&editor, input(v)), submit(&editor, input(v)));
    assert_ne!(a.is_ok(), b.is_ok());
    let result = a.or(b).unwrap();
    assert_eq!(result.revision, v.revision + 1);
    assert_eq!(result.state.teacher_draft_revision, Some(result.revision));
    assert!(
        submit(&editor, input(version(result.revision)))
            .await
            .is_err()
    );
    let draft = result.state.draft.as_ref().unwrap();
    assert_eq!(draft.handbook.len(), 11);
    for entry in &draft.handbook {
        assert_eq!(entry.guidance, book.state.decisions[&entry.topic].answer);
    }
    assert_eq!(draft.gaps, ["Confirm who handles weekend escalations."]);
    assert!(draft.role.capabilities.is_empty());
    assert!(!json!(draft.role).to_string().contains("Private decision"));
    assert_eq!(result.state.readiness()["practice"]["complete"], false);
    let counts:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM onboarding_revisions WHERE change_kind='teacher_draft' AND profile_id IS NULL),
         (SELECT count(*) FROM model_calls),(SELECT count(*) FROM role_versions)")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(counts, (1, 0, 0));
    assert!(
        sqlx::query(
            "UPDATE onboarding_revisions SET change_kind='draft' WHERE change_kind='teacher_draft'"
        )
        .execute(&pool)
        .await
        .is_err()
    );
}
