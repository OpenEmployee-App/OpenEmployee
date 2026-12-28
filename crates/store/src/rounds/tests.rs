use super::*;
use crate::Step;
use chrono::Duration;
use sqlx::PgPool;

async fn linked(store: &Store, who: &Human, task: Uuid) -> Vec<RoundLink> {
    store
        .commitment_board(
            who,
            crate::CommitmentBoardQuery {
                task: Some(task),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .round_links
}

struct Team {
    store: Store,
    admin: Human,
    task: Uuid,
    plan: Plan,
    team: Uuid,
    outsider: Uuid,
}

async fn setup(pool: PgPool) -> Team {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let root = fixture.seats[0];
    let team = sqlx::query_scalar::<_, Uuid>("SELECT team_id FROM seats WHERE id=$1")
        .bind(root)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut reports = Vec::new();
    for i in 0..5 {
        let principal = Uuid::new_v4();
        let seat = Uuid::new_v4();
        sqlx::query("INSERT INTO principals(id,name,kind) VALUES($1,'Specialist','agent')")
            .bind(principal)
            .execute(&pool)
            .await
            .unwrap();
        // Two identical display names must never merge distinct seats.
        sqlx::query(
            "INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode)
            SELECT $1,team_id,$2,$3,role,role_digest,mode FROM seats WHERE id=$4",
        )
        .bind(seat)
        .bind(principal)
        .bind(format!("Analyst {}", i / 2))
        .bind(root)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO grants(id,seat_id,grant_spec) SELECT $1,$2,grant_spec FROM grants WHERE seat_id=$3")
            .bind(Uuid::new_v4()).bind(seat).bind(root).execute(&pool).await.unwrap();
        reports.push(Report {
            seat_id: seat,
            question: format!("Verify dispatch lane {i}"),
            evidence: "Carrier read-back and scan time".into(),
        });
    }
    let task = store
        .submit(
            &admin,
            root,
            "Dispatch review",
            json!({"private":"Manager only"}),
            "dispatch-review",
        )
        .await
        .unwrap()
        .id;
    sqlx::query("UPDATE tasks SET state='waiting' WHERE id=$1")
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
    let plan = Plan {
        revision: 1,
        project: "fulfillment".into(),
        duty: "exception".into(),
        period: "2026-12-11".into(),
        work_item: "Friday".into(),
        zone: "America/New_York".into(),
        outcome: "Check five dispatch lanes".into(),
        check_at: Utc::now() + Duration::hours(1),
        due_at: Utc::now() + Duration::hours(2),
        reports,
    };
    Team {
        store,
        admin,
        task,
        plan,
        team,
        outsider: fixture.seats[1],
    }
}

async fn complete(store: &Store, admin: &Human, id: Uuid) {
    let review = store.detail(admin, id).await.unwrap().review.unwrap();
    store
        .approve(admin, review.id, &review.digest)
        .await
        .unwrap();
    assert!(
        matches!(store.fixture_step().await.unwrap(),Step::Verified{task_id,..} if task_id==id)
    );
}
#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn named_round_survives_a_missed_check_and_concurrent_duplicate_requests(pool: PgPool) {
    let Team {
        store,
        admin,
        task,
        plan,
        ..
    } = setup(pool.clone()).await;
    let mut other = plan.clone();
    other.reports.reverse();
    let (one, two) = tokio::join!(
        store.plan_round(&admin, task, plan.clone(), "submission"),
        store.plan_round(&admin, task, other, "independent-trigger")
    );
    let (saved, created) = one.unwrap();
    let (again, second) = two.unwrap();
    assert_ne!(created, second);
    assert_eq!(saved, again);
    assert_eq!(saved["expected"], 5);
    assert_eq!(saved["verified"], 0);
    assert_eq!(saved["attention"], false);
    assert!(
        store
            .decisions(&admin, Default::default())
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    assert!(!saved.to_string().contains("Manager only"));
    let round = serde_json::from_value(saved["id"].clone()).unwrap();
    let mut different = plan.clone();
    different.reports[1].evidence.push_str(" and amount");
    assert!(matches!(
        store.plan_round(&admin, task, different, "edited").await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(store.commitments(&admin).await.unwrap().len(), 1);
    let mut pending = Vec::new();
    for _ in 0..5 {
        let Step::AwaitingApproval { task_id } = store.fixture_step().await.unwrap() else {
            panic!("expected a review")
        };
        pending.push(task_id);
    }
    assert_eq!(store.fixture_step().await.unwrap(), Step::Idle);
    let last = pending.pop().unwrap();
    for id in pending {
        complete(&store, &admin, id).await;
    }
    let at_four = store.team_round(&admin, round).await.unwrap();
    for (item, assignment) in [(task, false), (last, true)] {
        let links = linked(&store, &admin, item).await;
        assert_eq!(links.len(), 1);
        let progress = &links[0];
        assert_eq!(progress.round_id, round);
        assert_eq!(json!(progress.commitment_id), saved["commitment_id"]);
        assert_eq!(progress.assignment, assignment);
        assert_eq!(
            (progress.verified, progress.expected, progress.attention),
            (4, 5, 1)
        );
        assert!(!progress.missed);
    }
    assert!(
        store
            .commitment_board(&admin, Default::default())
            .await
            .unwrap()
            .round_links
            .is_empty()
    );
    assert_eq!(at_four["verified"], 4);
    assert_eq!(at_four["attention"], true);
    assert_eq!(at_four["missed"], false);
    assert!(
        at_four["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["claimed_at"].is_string())
    );
    // Advance past cutoff without a monitoring process. Use persisted event
    // times so no test relies on the host's scheduling speed.
    sqlx::query("UPDATE commitments SET due_at=clock_timestamp()-interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE team_rounds SET check_at=clock_timestamp()-interval '5 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE team_round_assignments SET completed_at=clock_timestamp()-interval '2 minutes'
         WHERE completed_at IS NOT NULL",
    )
    .execute(&pool)
    .await
    .unwrap();
    let reopened = Store::from_pool(pool.clone()).await.unwrap();
    let late = reopened.team_rounds(&admin, None).await.unwrap();
    let rows = late["items"][0]["assignments"].as_array().unwrap();
    let waiting = rows
        .iter()
        .filter(|item| item["attention"] == true)
        .collect::<Vec<_>>();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0]["missed"], true);
    assert_eq!(waiting[0]["task_id"], json!(last));
    let page = reopened
        .decisions(&admin, Default::default())
        .await
        .unwrap();
    let checks = json!(page.round_checks);
    assert_eq!(checks.as_array().unwrap().len(), 1);
    assert_eq!(checks[0]["round_id"], json!(round));
    assert_eq!(checks[0]["attention"], 1);
    assert_eq!(checks[0]["outcome"], saved["outcome"]);
    assert_eq!(checks[0].as_object().unwrap().len(), 4);
    assert!(!checks.to_string().contains(&last.to_string()));
    assert!(
        reopened
            .decisions(
                &admin,
                crate::decisions::Query {
                    kind: Some(crate::decisions::Kind::Approve),
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    complete(&reopened, &admin, last).await;
    let finished = reopened.team_round(&admin, round).await.unwrap();
    assert_eq!(finished["verified"], 5);
    assert_eq!(finished["missed"], true);
    assert_eq!(finished["attention"], false);
    let links = linked(&reopened, &admin, task).await;
    assert_eq!(
        (links[0].verified, links[0].attention, links[0].missed),
        (5, 0, true)
    );
    assert!(
        reopened
            .decisions(&admin, Default::default())
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    assert_eq!(
        reopened
            .plan_round(&admin, task, plan, "submission")
            .await
            .unwrap(),
        (finished, false)
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks WHERE parent_id=$1")
            .bind(task)
            .fetch_one(&pool)
            .await
            .unwrap(),
        5
    );
    let promise = reopened.commitments(&admin).await.unwrap().remove(0);
    assert!(
        reopened
            .fulfill_commitment(&admin, promise.id, promise.revision)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn the_task_page_only_links_a_rounds_real_manager_or_named_assignment(pool: PgPool) {
    let Team {
        store,
        admin,
        task,
        plan,
        ..
    } = setup(pool.clone()).await;
    let (first, _) = store
        .plan_round(&admin, task, plan.clone(), "dispatch")
        .await
        .unwrap();
    let mut next = plan;
    next.work_item = "second".into();
    next.due_at += Duration::hours(1);
    let (second, _) = store
        .plan_round(&admin, task, next, "second")
        .await
        .unwrap();
    let child = serde_json::from_value(first["assignments"][0]["task_id"].clone()).unwrap();
    let unrelated: Uuid = serde_json::from_value(second["commitment_id"].clone()).unwrap();
    // A linked promise is still visible. Only one round actually named this child.
    sqlx::query("INSERT INTO commitment_tasks VALUES($1,$2)")
        .bind(unrelated)
        .bind(child)
        .execute(&pool)
        .await
        .unwrap();
    let child_links = linked(&store, &admin, child).await;
    assert_eq!(child_links.len(), 1);
    assert_eq!(json!(child_links[0].round_id), first["id"]);
    let parent_page = |after| {
        store.commitment_board(
            &admin,
            crate::CommitmentBoardQuery {
                task: Some(task),
                limit: Some(1),
                after,
                ..Default::default()
            },
        )
    };
    let page = parent_page(None).await.unwrap();
    assert_eq!(page.round_links.len(), 1);
    assert_eq!(json!(page.round_links[0].round_id), first["id"]);
    let page = parent_page(Some(page.next_after.unwrap())).await.unwrap();
    assert_eq!(page.round_links.len(), 1);
    assert_eq!(json!(page.round_links[0].round_id), second["id"]);
    assert!(page.next_after.is_none());
    let inspection: Value = sqlx::query_scalar(
        "SELECT detail FROM history
        WHERE event='admin.commitments_inspected' ORDER BY seq DESC LIMIT 1",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(inspection["round_ids"], json!([second["id"]]));
    // A single withdrawn source makes its entire roster summary private.
    // The parent task and the two original promises remain independently visible.
    sqlx::query(
        "INSERT INTO task_knowledge_dependencies
         (task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation)
         SELECT task_id,gen_random_uuid(),principal_id,gen_random_uuid(),1,'withdrawn',gen_random_uuid(),1
         FROM team_round_assignments WHERE task_id=$1",
    )
    .bind(child)
    .execute(&pool)
    .await
    .unwrap();
    let page = parent_page(None).await.unwrap();
    assert_eq!(page.counts.open, 2);
    assert_eq!(json!(page.items[0].id), first["commitment_id"]);
    assert!(json!(page).get("round_links").is_none());
    let still_visible = linked(&store, &admin, task).await;
    assert_eq!(still_visible.len(), 1);
    assert_eq!(json!(still_visible[0].round_id), second["id"]);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires disposable PostgreSQL"]
async fn round_roles_are_not_request_grants_and_a_departure_preserves_the_denominator(
    pool: PgPool,
) {
    let Team {
        store,
        admin,
        task,
        plan,
        team,
        outsider,
    } = setup(pool.clone()).await;
    let employee = store.add_employee(&admin, "Coordinator").await.unwrap().id;
    let who = store
        .authenticate(&store.employee_session(&admin, employee).await.unwrap())
        .await
        .unwrap();
    let mut foreign = plan.clone();
    foreign.reports[3].seat_id = outsider;
    assert!(matches!(
        store.plan_round(&admin, task, foreign, "submission").await,
        Err(Error::Denied)
    ));
    let mut duplicate = plan.clone();
    duplicate.reports[3].seat_id = duplicate.reports[0].seat_id;
    assert!(matches!(
        store
            .plan_round(&admin, task, duplicate, "submission")
            .await,
        Err(Error::Invalid(_))
    ));
    assert!(matches!(
        store.round_options(&who, task).await,
        Err(Error::NotFound)
    ));
    store
        .add_membership(&admin, employee, team, "reviewer")
        .await
        .unwrap();
    for report in &plan.reports[..4] {
        store
            .set_requester(&admin, report.seat_id, employee, true)
            .await
            .unwrap();
    }
    let missing = plan.reports[4].seat_id;
    let options = store.round_options(&who, task).await.unwrap();
    assert_eq!(options["seats"].as_array().unwrap().len(), 4);
    assert!(!options.to_string().contains(&missing.to_string()));
    assert!(matches!(
        store
            .plan_round(&who, task, plan.clone(), "submission")
            .await,
        Err(Error::Denied)
    ));
    store
        .set_requester(&admin, missing, employee, true)
        .await
        .unwrap();
    store.pause_seat(&admin, missing, true).await.unwrap();
    assert!(matches!(
        store
            .plan_round(&who, task, plan.clone(), "submission")
            .await,
        Err(Error::Denied)
    ));
    assert!(store.commitments(&admin).await.unwrap().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap(),
        1
    );
    store.pause_seat(&admin, missing, false).await.unwrap();
    let (round, _) = store
        .plan_round(&who, task, plan.clone(), "submission")
        .await
        .unwrap();
    let id = serde_json::from_value(round["id"].clone()).unwrap();
    let children = round["assignments"].as_array().unwrap();
    let first = serde_json::from_value(children[0]["task_id"].clone()).unwrap();
    assert!(matches!(
        store.plan_round(&who, first, plan, "submission").await,
        Err(Error::NotFound)
    ));
    store
        .close_manually(&who, first, 1, "Unverified")
        .await
        .unwrap();
    let second: Uuid = serde_json::from_value(children[1]["seat_id"].clone()).unwrap();
    sqlx::query(
        "UPDATE principals SET enabled=false WHERE id=(SELECT principal_id FROM seats WHERE id=$1)",
    )
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    let third = serde_json::from_value(children[2]["task_id"].clone()).unwrap();
    let alternate = serde_json::from_value(children[3]["seat_id"].clone()).unwrap();
    store.transfer(&who, third, alternate, 1).await.unwrap();
    let current = store.team_round(&who, id).await.unwrap();
    assert_eq!(current["expected"], 5);
    assert_eq!(current["verified"], 0);
    let links = linked(&store, &who, first).await;
    assert_eq!(
        (links[0].verified, links[0].expected, links[0].attention),
        (0, 5, 3)
    );
    let checks = store
        .decisions(&who, Default::default())
        .await
        .unwrap()
        .round_checks;
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].round_id, id);
    assert_eq!(checks[0].attention, 3);
    // An administrator may inspect the round, but is not the addressee.
    assert!(
        store
            .decisions(&admin, Default::default())
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    for (n, state) in ["closed", "disabled", "reassigned"].into_iter().enumerate() {
        assert_eq!(current["assignments"][n]["execution"], state);
        assert_eq!(current["assignments"][n]["attention"], true);
    }
    sqlx::query("UPDATE memberships SET role='member' WHERE principal_id=$1")
        .bind(employee)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store.team_round(&who, id).await,
        Err(Error::NotFound)
    ));
    assert_eq!(
        store.team_rounds(&who, None).await.unwrap()["items"],
        json!([])
    );
    let owner_view = store.team_round(&admin, id).await.unwrap();
    assert!(matches!(
        store
            .commitment_board(
                &who,
                crate::CommitmentBoardQuery {
                    task: Some(first),
                    ..Default::default()
                }
            )
            .await,
        Err(Error::NotFound)
    ));
    assert!(
        store
            .decisions(&who, Default::default())
            .await
            .unwrap()
            .round_checks
            .is_empty()
    );
    assert_eq!(owner_view["owner_active"], false);
    assert_eq!(owner_view["expected"], 5);
    assert!(sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM history WHERE event='admin.rounds_inspected' AND actor_id=$1)")
        .bind(admin.id).fetch_one(&pool).await.unwrap());
}
