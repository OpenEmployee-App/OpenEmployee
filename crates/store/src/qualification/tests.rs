use super::*;
use crate::Step;

fn period() -> StartQualification {
    StartQualification {
        minimum_days: 7,
        maximum_intervention_minutes: 10,
        other_material_work: vec![],
    }
}

fn evidence(item: &str, receipt: Uuid) -> DutyEvidence {
    DutyEvidence {
        item: item.into(),
        receipt: Some(receipt),
        quality_met: true,
        on_time: true,
        intervention_minutes: 3,
        normal_dependency_minutes: 12,
        note: "Matched to the remittance.".into(),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn independent_coverage_needs_time_for_corrections_beyond_the_selected_receipts(
    pool: sqlx::PgPool,
) {
    use crate::{Correction, FeedbackScope};
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let seat = seeded.seats[0];
    let model = Uuid::new_v4();
    sqlx::query("INSERT INTO model_profiles(id,profile) VALUES($1,'{}')")
        .bind(model)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE seats SET mode='supervised',primary_model=$1 WHERE id=$2")
        .bind(model)
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    // Synthetic reviewed outcomes let the positive gate run without provider
    // credentials. Only the accounting differs between these observations.
    let mut reports = vec![];
    for _ in 0..7 {
        reports.push(
            store
                .start_qualification(&admin, seat, period())
                .await
                .unwrap(),
        );
    }
    sqlx::query("UPDATE qualification_reports SET started_at=clock_timestamp()-interval '8 days' WHERE seat_id=$1")
        .bind(seat).execute(&pool).await.unwrap();
    let mut samples = vec![];
    for key in ["match", "exception", "alternate"] {
        let task = store
            .submit(&admin, seat, "Private assignment", json!({}), key)
            .await
            .unwrap();
        let receipt = Uuid::new_v4();
        sqlx::query("WITH p AS (
            INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
            VALUES(gen_random_uuid(),$1,1,1,'proof','{\"capability\":\"payment.intent.read\"}','verified') RETURNING id
        ), a AS (
            INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource,run_scope,model_id)
            SELECT $2,p.id,$3,1,'verified',gen_random_uuid(),'opaque',$4,$5 FROM p RETURNING id
        ) INSERT INTO receipts(attempt_id,verified,evidence) SELECT id,true,'{}' FROM a")
            .bind(task.id).bind(receipt).bind(seat).bind(&reports[0].scope).bind(model).execute(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO task_outcomes(task_id,revision,report,evidence,proposed_by,reviewed_by)
            SELECT $1,1,'Accepted',ARRAY[$2::uuid],principal_id,$3 FROM seats WHERE id=$4",
        )
        .bind(task.id)
        .bind(receipt)
        .bind(admin.id())
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("UPDATE tasks SET state='done' WHERE id=$1")
            .bind(task.id)
            .execute(&pool)
            .await
            .unwrap();
        samples.push((task.id, receipt));
    }
    let checks = |index: usize, minutes| {
        let mut first = evidence("match", samples[index].1);
        first.intervention_minutes = minutes;
        let mut second = evidence("exception", samples[1].1);
        second.intervention_minutes = 0;
        vec![first, second]
    };
    let close = |index: usize, proof| store.finish_qualification(&admin, reports[index].id, proof);
    let note = |scope| Correction {
        revision: 1,
        scope,
        note: "Private correction note".into(),
    };
    store
        .correct(&admin, samples[0].0, note(FeedbackScope::Personal))
        .await
        .unwrap();
    let baseline = close(0, checks(0, 0)).await.unwrap().result.unwrap();
    assert_eq!(baseline["coverage_complete"], true);
    assert_eq!(baseline["normal_dependency_minutes"], 24);
    assert_eq!(baseline["observation"]["corrections"], 0);
    let feedback = store
        .correct(&admin, samples[0].0, note(FeedbackScope::Task))
        .await
        .unwrap();
    store.revoke_feedback(&admin, feedback).await.unwrap();
    let manual = store
        .submit(&admin, seat, "Duplicate invoice", json!({}), "duplicate")
        .await
        .unwrap();
    store
        .close_manually(&admin, manual.id, manual.revision, "Private closure reason")
        .await
        .unwrap();
    let corrected = close(1, checks(0, 5)).await.unwrap().result.unwrap();
    assert_eq!(corrected["gaps"], json!(["match"]));
    assert_eq!(corrected["coverage_complete"], false);
    assert_eq!(corrected["time_complete"], true);
    assert_eq!(corrected["checks"][0]["corrected"], true);
    assert_eq!(corrected["observation"]["manual_closures"], 1);
    let omitted = close(2, checks(2, 0)).await.unwrap().result.unwrap();
    assert_eq!(omitted["gaps"], json!([]));
    assert_eq!(omitted["coverage_complete"], false);
    assert_eq!(omitted["missing_correction_time"], true);
    assert_eq!(omitted["time_complete"], false);
    assert_eq!(omitted["observation"]["corrected_tasks"], 1);
    assert!(!omitted.to_string().contains("Private"));
    assert!(!omitted.to_string().contains(&samples[0].0.to_string()));
    let corrected_time = close(3, checks(2, 5)).await.unwrap().result.unwrap();
    assert_eq!(corrected_time["coverage_complete"], true);
    // A reviewer rescuing the report is material even though the receipt
    // was verified without help, and the final report was accepted.
    sqlx::query(
        "INSERT INTO outcome_report_retries
         (task_id,revision,seat_id,model_id,reviewer_id,receipt_id,run_scope)
         VALUES ($1,2,$2,$3,$4,$5,$6),($1,3,$2,$3,$4,$5,$6)",
    )
    .bind(samples[2].0)
    .bind(seat)
    .bind(model)
    .bind(admin.id())
    .bind(samples[2].1)
    .bind(&reports[0].scope)
    .execute(&pool)
    .await
    .unwrap();
    let recovered = close(5, checks(2, 5)).await.unwrap().result.unwrap();
    assert_eq!(recovered["gaps"], json!(["match"]));
    assert_eq!(recovered["coverage_complete"], false);
    assert_eq!(recovered["observation"]["corrections"], 3);
    assert_eq!(recovered["observation"]["corrected_tasks"], 2);
    let missing = close(6, checks(2, 0)).await.unwrap().result.unwrap();
    assert_eq!(missing["missing_correction_time"], true);
    assert_eq!(missing["time_complete"], false);
    // A pending, unpaid call cannot become a zero-dollar success.
    sqlx::query(
        "WITH hold AS (
        INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros)
        VALUES(gen_random_uuid(),$1,$2,$3,current_date,5) RETURNING id)
        INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day)
        SELECT gen_random_uuid(),$3,id,'task',current_date FROM hold",
    )
    .bind(samples[1].0)
    .bind(seat)
    .bind(model)
    .execute(&pool)
    .await
    .unwrap();
    let pending = close(4, checks(2, 5)).await.unwrap().result.unwrap();
    assert_eq!(pending["coverage_complete"], false);
    assert_eq!(pending["observation"]["assigned"]["pending"], 1);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn observation_distinguishes_reserved_reported_estimated_and_unknown_usage(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let seat = seeded.seats[0];
    let report = store
        .start_qualification(&admin, seat, period())
        .await
        .unwrap();
    let at: DateTime<Utc> = sqlx::query_scalar(
        "UPDATE qualification_reports SET started_at=clock_timestamp()-interval '1 hour'
        WHERE id=$1 RETURNING started_at",
    )
    .bind(report.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let task = store
        .submit(&admin, seat, "Unpublished draft", json!({}), "work")
        .await
        .unwrap();
    let profile = Uuid::new_v4();
    sqlx::query("INSERT INTO model_profiles(id,profile) VALUES ($1,'{}')")
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    // One pre-period reservation dispatched at the boundary, an older
    // dispatch, an unused budget hold and a pending call. Include a paid
    // failure and a zero-cost call that must not be treated as unpriced.
    sqlx::query(
        "WITH samples AS MATERIALIZED (
        SELECT gen_random_uuid() AS id,v.* FROM (VALUES
            (-5,0,'success','reported',3100),(-8,-7,'success','reported',900000),
            (1,2,'invalid','estimate',6100),(3,4,'success','free',0),
            (5,6,'unavailable',NULL,NULL),(7,8,'pending',NULL,NULL),(9,NULL,NULL,NULL,NULL)
        ) v(reserved,called,status,source,price)
    ), held AS (
        INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros,reserved_at)
        SELECT id,$1,$2,$3,current_date,5,$4::timestamptz+make_interval(secs=>reserved)
        FROM samples RETURNING id
    ) INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,started_at,finished_at,
            status,cost_source,cost_nanos,latency_ms,input_tokens,output_tokens)
        SELECT gen_random_uuid(),$3,s.id,'task',current_date,$4+make_interval(secs=>called),
               CASE WHEN status<>'pending' THEN $4+make_interval(secs=>called+1) END,
               status,source,price,CASE WHEN status<>'pending' THEN 1000 END,
               CASE WHEN price IS NOT NULL THEN 20 END,CASE WHEN price IS NOT NULL THEN 4 END
        FROM samples s JOIN held USING(id) WHERE called IS NOT NULL",
    )
    .bind(task.id)
    .bind(seat)
    .bind(profile)
    .bind(at)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("WITH held AS (
        INSERT INTO processing_reservations(id,profile_id,operator_id,team_id,seat_id,request_id,purpose,sources,day,ceiling_micros)
        SELECT gen_random_uuid(),$1,principal_id,team_id,id,gen_random_uuid(),'study','{}',current_date,17
        FROM seats WHERE id IN ($2,$3) RETURNING id
    ) INSERT INTO model_calls(id,profile_id,processing_id,purpose,day,status,finished_at,cost_nanos,cost_source)
        SELECT gen_random_uuid(),$1,id,'study',current_date,'success',clock_timestamp(),8500,'reported' FROM held")
        .bind(profile).bind(seat).bind(seeded.seats[1]).execute(&pool).await.unwrap();
    let page = store
        .qualification_outcomes(&admin, report.id, None)
        .await
        .unwrap();
    let measured = &page["observation"];
    assert_eq!(measured["assigned_cost_complete"], false);
    assert_eq!(
        measured["assigned"],
        json!({
            "reservations":5,"unused":1,"reserved_micros":25,"calls":5,"pending":1,"failed":2,"free":1,
            "reported":1,"reported_nanos":"3100","estimated":1,"estimated_nanos":"6100",
            "unpriced":1,"over_ceiling":1,"timed":4,"latency_ms":4000,"metered":3,"input_tokens":60,"output_tokens":12
        })
    );
    assert_eq!(measured["study"]["reserved_micros"], 17);
    assert_eq!(measured["study"]["reported_nanos"], "8500");
    assert_eq!(measured["study"]["calls"], 1);
    assert!(measured["study"]["input_tokens"].is_null());
    assert!(measured["elapsed_seconds"].as_i64().unwrap() >= 3600);
    assert!(!measured.to_string().contains(&task.id.to_string()));
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let reviewer = Human::internal(store.add_employee(&admin, "Reviewer").await.unwrap().id);
    store
        .add_membership(&admin, reviewer.id(), team, "reviewer")
        .await
        .unwrap();
    let restricted = store
        .qualification_outcomes(&reviewer, report.id, None)
        .await
        .unwrap();
    assert!(restricted["observation"].get("assigned").is_none());
    assert_eq!(restricted["observation"]["assigned_cost_complete"], false);
    let closed = store
        .finish_qualification(&reviewer, report.id, vec![])
        .await
        .unwrap()
        .result
        .unwrap();
    assert!(closed.get("reserved_model_micros").is_none());
    assert!(closed["observation"].get("study").is_none());
    sqlx::query("UPDATE model_calls SET status='success', finished_at=clock_timestamp(), cost_source='reported',
        cost_nanos=5000 WHERE status='pending'").execute(&pool).await.unwrap();
    store
        .add_membership(&admin, reviewer.id(), team, "owner")
        .await
        .unwrap();
    let saved = store.qualification(&reviewer, report.id).await.unwrap();
    let result = saved.result.unwrap();
    assert_eq!(result["observation"]["as_of"], json!(saved.ended_at));
    assert_eq!(result["observation"]["assigned"], measured["assigned"]);
    assert_eq!(result["reserved_model_micros"], 25);
    store
        .add_membership(&admin, reviewer.id(), team, "reviewer")
        .await
        .unwrap();
    let read = store
        .qualification(&reviewer, report.id)
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(read, closed);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn outcome_selection_rechecks_access_and_rejects_reused_work(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let seat = seeded.seats[0];
    let reviewer = Human::internal(store.add_employee(&admin, "Reviewer").await.unwrap().id);
    let team = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    store
        .add_membership(&admin, reviewer.id(), team, "reviewer")
        .await
        .unwrap();
    let report = store
        .start_qualification(&admin, seat, period())
        .await
        .unwrap();
    let other = store
        .start_qualification(&admin, seeded.seats[1], period())
        .await
        .unwrap();
    let history = store
        .qualification_history(&reviewer, seat, None)
        .await
        .unwrap();
    assert_eq!(history["items"][0]["id"], json!(report.id));
    assert_eq!(
        report.outcome_checks["match"],
        history["duties"][0]["evidence"]
    );
    assert!(matches!(
        store
            .qualification_outcomes(&reviewer, other.id, None)
            .await,
        Err(Error::NotFound)
    ));
    let task = store.submit(&admin,seat,"Remittance review",json!({
        "resource":"demo/billing/payment-21","field":"status","value":"matched","expected_revision":0
    }),"proof-21").await.unwrap();
    let partial = store
        .start_qualification(&admin, seat, period())
        .await
        .unwrap();
    assert_eq!(
        store.fixture_step().await.unwrap(),
        Step::AwaitingApproval { task_id: task.id }
    );
    let review = store.detail(&admin, task.id).await.unwrap().review.unwrap();
    store
        .approve(&admin, review.id, &review.digest)
        .await
        .unwrap();
    let Step::Verified { attempt_id, .. } = store.fixture_step().await.unwrap() else {
        panic!()
    };
    let candidates = store
        .qualification_outcomes(&reviewer, report.id, None)
        .await
        .unwrap();
    assert_eq!(candidates["items"][0]["receipt"], json!(attempt_id));
    assert_eq!(candidates["items"][0]["task_id"], json!(task.id));
    assert!(candidates["items"][0].get("evidence").is_none());
    // This period saw the approval and receipt, but missed assignment.
    assert_eq!(
        store
            .qualification_outcomes(&reviewer, partial.id, None)
            .await
            .unwrap()["items"],
        json!([])
    );
    assert!(matches!(
        store
            .finish_qualification(&reviewer, partial.id, vec![evidence("match", attempt_id)])
            .await,
        Err(Error::Conflict(_))
    ));
    let later = store
        .start_qualification(&admin, seat, period())
        .await
        .unwrap();
    assert_eq!(
        store
            .qualification_outcomes(&admin, later.id, None)
            .await
            .unwrap()["items"],
        json!([])
    );
    let also = store
        .start_qualification(&admin, seat, period())
        .await
        .unwrap();
    sqlx::query("UPDATE qualification_reports SET started_at=$2 WHERE id=$1")
        .bind(also.id)
        .bind(report.started_at)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        store
            .finish_qualification(
                &reviewer,
                report.id,
                vec![
                    evidence("match", attempt_id),
                    evidence("exception", attempt_id)
                ]
            )
            .await,
        Err(Error::Conflict(_))
    ));
    assert!(
        store
            .qualification(&admin, report.id)
            .await
            .unwrap()
            .ended_at
            .is_none()
    );
    let closed = store
        .finish_qualification(&reviewer, report.id, vec![evidence("match", attempt_id)])
        .await
        .unwrap();
    let result = closed.result.unwrap();
    assert_eq!(result["normal_dependency_minutes"], 12);
    assert_eq!(result["intervention_minutes"], 3);
    assert_eq!(result["checks"][0]["task_id"], json!(task.id));
    // Simulate a dependency whose upstream record has since been withdrawn.
    sqlx::query(
        "INSERT INTO task_knowledge_dependencies
        (task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation)
        SELECT $1,$2,principal_id,$3,1,'withdrawn',$4,1 FROM seats WHERE id=$5",
    )
    .bind(task.id)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(seat)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        store
            .qualification_outcomes(&admin, also.id, None)
            .await
            .unwrap()["items"],
        json!([])
    );
    assert!(matches!(
        store
            .finish_qualification(&admin, also.id, vec![evidence("match", attempt_id)])
            .await,
        Err(Error::Conflict(_))
    ));
    let historical = store
        .qualification(&admin, report.id)
        .await
        .unwrap()
        .result
        .unwrap();
    let check = &historical["checks"][0];
    assert_eq!(check["withheld"], true);
    assert!(check["receipt"].is_null() && check["task_id"].is_null() && check["note"].is_null());
    store
        .add_membership(&admin, reviewer.id(), team, "member")
        .await
        .unwrap();
    assert!(matches!(
        store.qualification_history(&reviewer, seat, None).await,
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.qualification(&reviewer, report.id).await,
        Err(Error::NotFound)
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn handbook_editions_change_qualification_even_when_the_role_is_unchanged(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let seeded = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&seeded.admin_token).await.unwrap();
    let seat = seeded.seats[0];
    sqlx::query("UPDATE seats SET mode='shadow' WHERE id=$1")
        .bind(seat)
        .execute(&pool)
        .await
        .unwrap();
    let initial = store
        .qualification_history(&admin, seat, None)
        .await
        .unwrap();
    let scope = initial["scope"].as_str().unwrap();
    let report = store
        .start_qualification_for_scope(&admin, seat, period(), Some(scope))
        .await
        .unwrap();
    let change = serde_json::from_value(json!({"expected_revision":0,"confirm_responsibilities":true,
       "change":{"kind":"edit","entries":[{"section":"procedure","title":"Review","guidance":"Review unmatched receipts first."}]}})).unwrap();
    store.update_handbook(&admin, seat, change).await.unwrap();
    assert!(store.qualification(&admin, report.id).await.unwrap().stale);
    assert!(matches!(
        store
            .start_qualification_for_scope(&admin, seat, period(), Some(scope))
            .await,
        Err(Error::Conflict(_))
    ));
    let next = store
        .start_qualification(&admin, seat, period())
        .await
        .unwrap();
    assert_eq!(next.configuration["handbook_revision"], 1);
    assert!(next.configuration["handbook_id"].is_string());
    assert!(!store.qualification(&admin, next.id).await.unwrap().stale);
}
