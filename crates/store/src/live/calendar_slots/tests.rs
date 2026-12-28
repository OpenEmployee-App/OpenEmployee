use super::*;
use sqlx::{PgPool, migrate::Migrator};

fn event(start: &str, end: &str) -> Effect {
    serde_json::from_value(json!({
        "capability":calendar::CREATE,
        "target":{"connection":Uuid::new_v4(),"resource":"new@example.org"},
        "arguments":{"title":"Other","time_zone":"UTC","start":start,"end":end,
            "attendees":["guest@example.org"]}
    }))
    .unwrap()
}

#[test]
fn calendar_slots_only_accept_canonical_participants() {
    for provider in [calendar::GOOGLE, calendar::GRAPH] {
        let mut meeting = event("2045-01-17T14:00:00Z", "2045-01-17T14:30:00Z");
        assert!(calendar::Event::parse(&meeting, provider).is_some());
        meeting.target.resource = "New@example.org".into();
        assert!(calendar::Event::parse(&meeting, provider).is_none());
        meeting.target.resource = "new@example.org".into();
        meeting
            .arguments
            .insert("attendees".into(), json!(["Guest@example.org"]));
        assert!(calendar::Event::parse(&meeting, provider).is_none());
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn booking_waits_for_an_uncommitted_competitor_and_recovers_after_rollback(pool: PgPool) {
    let mut first = pool.begin().await.unwrap();
    let mut second = pool.begin().await.unwrap();
    let waiting_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *second)
        .await
        .unwrap();
    let earlier = event("2045-01-17T14:00:00Z", "2045-01-17T14:30:00Z");
    let earlier = calendar::Event::parse(&earlier, calendar::GOOGLE).unwrap();
    assert!(reserve(&mut first, Uuid::new_v4(), &earlier).await.unwrap());
    let mut later = event("2045-01-17T14:29:00Z", "2045-01-17T15:00:00Z");
    later.target.resource = "second@example.org".into();
    let later = calendar::Event::parse(&later, calendar::GRAPH).unwrap();
    let id = Uuid::new_v4();
    let abandon = async {
        // Observe the actual exclusion wait, not a guessed scheduling delay.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT pg_backend_pid() = ANY(pg_blocking_pids($1))",
            )
            .bind(waiting_pid)
            .fetch_one(&mut *first)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        first.rollback().await.unwrap();
    };
    let (saved, ()) = tokio::join!(reserve(&mut second, id, &later), abandon);
    assert!(saved.unwrap());
    let state: (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE attempt_id=$1) FROM calendar_participant_slots",
    )
    .bind(id)
    .fetch_one(&mut *second)
    .await
    .unwrap();
    assert_eq!(state, (2, 2));
    second.rollback().await.unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn calendar_upgrade_keeps_each_existing_claim_in_a_double_booked_slot(pool: PgPool) {
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 131)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let owner = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let mut older = Vec::new();
    for key in ["verified", "uncertain", "rejected", "cancelled"] {
        let outcome = if key == "cancelled" { "verified" } else { key };
        let task = crate::tests::prior_task(&pool, &owner, seat, "Prior event").await;
        let attempt = Uuid::new_v4();
        let mut calendar = event("2045-01-17T14:00:00Z", "2045-01-17T14:30:00Z");
        calendar.target.resource = format!("{key}@example.org");
        sqlx::query(
            "WITH p AS (
                INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
                VALUES (gen_random_uuid(),$1,1,1,'legacy',$2,$3) RETURNING id
             ), a AS (
                INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource)
                SELECT $4,p.id,$5,1,$3,$6,$7 FROM p RETURNING id
             )
             INSERT INTO commitments(id,seat_id,created_by,outcome,due_at,state)
             SELECT a.id,$5,$8,'Prior invitation','2045-01-17T14:00:00Z',
                    CASE $3 WHEN 'verified' THEN 'communicated' WHEN 'rejected' THEN 'withdrawn' ELSE 'planned' END
             FROM a"
        ).bind(task.id).bind(Json(&calendar)).bind(outcome).bind(attempt)
          .bind(seat).bind(calendar.target.connection).bind(&calendar.target.resource)
          .bind(owner.id()).execute(&pool).await.unwrap();
        if outcome == "verified" {
            let order = if key == "cancelled" {
                ["scheduled", "cancelled"]
            } else {
                ["cancelled", "scheduled"]
            };
            for status in order {
                let read = Uuid::new_v4();
                sqlx::query(
                    "WITH p AS (
                        INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
                        VALUES (gen_random_uuid(),$1,1,1,$2,$3,'verified') RETURNING id
                     ), a AS (
                        INSERT INTO attempts(id,proposal_id,seat_id,generation,outcome,connection,resource)
                        SELECT $4,p.id,$5,1,'verified',$6,$7 FROM p RETURNING id
                     )
                     INSERT INTO receipts(attempt_id,verified,evidence) SELECT a.id,true,$8 FROM a"
                ).bind(task.id).bind(status)
                    .bind(json!({"capability":calendar::CANCELLATION_STATUS,"arguments":{"previous":{"attempt":attempt}}}))
                    .bind(read).bind(seat).bind(calendar.target.connection).bind(&calendar.target.resource)
                    .bind(json!({"attempt":read,"invitation_attempt":attempt,"status":status}))
                    .execute(&pool).await.unwrap();
            }
        }
        older.push(attempt);
    }
    Store::from_pool(pool.clone()).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM calendar_participant_slots WHERE inherited"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap(),
        4
    );
    let overlap = event("2045-01-17T14:29:00Z", "2045-01-17T15:00:00Z");
    let overlap = calendar::Event::parse(&overlap, calendar::GOOGLE).unwrap();
    for previous in &older[..2] {
        assert!(!reserve(&mut tx, Uuid::new_v4(), &overlap).await.unwrap());
        release(&mut tx, *previous).await.unwrap();
    }
    assert!(reserve(&mut tx, Uuid::new_v4(), &overlap).await.unwrap());
    let next = event("2045-01-17T15:00:00Z", "2045-01-17T15:30:00Z");
    let next = calendar::Event::parse(&next, calendar::GOOGLE).unwrap();
    assert!(reserve(&mut tx, Uuid::new_v4(), &next).await.unwrap());
    tx.rollback().await.unwrap();
}
