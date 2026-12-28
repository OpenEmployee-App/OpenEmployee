use super::*;
use crate::UsageQuery;
use serde_json::Value;

mod task;

fn total(report: &Value) -> &Value {
    report["series"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["dimension"] == "total")
        .unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires a disposable Postgres test cluster"]
async fn overage_uses_original_reservations_and_paginates_within_scope(pool: PgPool) {
    let store = Store { pool: pool.clone() };
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let mut teams = vec![];
    for &seat in &fixture.seats[..2] {
        let task = store
            .submit(
                &admin,
                seat,
                "Internal case",
                payload(),
                &format!("usage-{seat}"),
            )
            .await
            .unwrap();
        let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(&pool)
            .await
            .unwrap();
        teams.push(team);
        // The current profile is more expensive than the historical ceiling.
        // Include a failed but charged request, an exact match, and an unknown price.
        sqlx::query("WITH p AS (
          INSERT INTO model_profiles(id,profile)
          VALUES(gen_random_uuid(),'{\"label\":\"Fixture\",\"model\":\"local\",\"max_call_micros\":500}')
          RETURNING id
        ), r AS (
          INSERT INTO model_reservations(id,task_id,seat_id,profile_id,day,ceiling_micros)
          SELECT gen_random_uuid(),$1,$2,p.id,(now() AT TIME ZONE 'UTC')::date,price FROM p,
            (SELECT generate_series(1,24) AS price) f RETURNING *
        ) INSERT INTO model_calls(id,profile_id,reservation_id,purpose,day,status,finished_at,cost_nanos,cost_source)
          SELECT gen_random_uuid(),profile_id,id,'task',day,CASE WHEN ceiling_micros=1 THEN 'invalid' ELSE 'success' END,now(),
            CASE WHEN ceiling_micros=24 THEN NULL WHEN ceiling_micros=23 THEN 23000 ELSE ceiling_micros*1000+1 END,
            CASE WHEN ceiling_micros=24 THEN NULL WHEN ceiling_micros%2=1 THEN 'reported' ELSE 'estimate' END
          FROM r").bind(task.id).bind(seat).execute(&pool).await.unwrap();
    }
    let owner = store.add_employee(&admin, "Team owner").await.unwrap();
    store
        .add_membership(&admin, owner.id, teams[0], "owner")
        .await
        .unwrap();
    let human = store
        .authenticate(&store.employee_session(&admin, owner.id).await.unwrap())
        .await
        .unwrap();
    let selected = || UsageQuery {
        team: Some(teams[0]),
        over: true,
        ..Default::default()
    };
    let first = store.usage_report(&human, selected()).await.unwrap();
    let stats = total(&first);
    assert_eq!(stats["calls"], 22);
    assert_eq!(stats["excess_nanos"], 22);
    assert_eq!(stats["failed"], 1);
    assert_eq!(
        first["failure_costs"],
        json!({
            "calls":1,"reported_calls":1,"reported_nanos":"1001",
            "estimated_calls":0,"estimated_nanos":null,"free_calls":0,"unpriced":0
        })
    );
    let page = first["recent"].as_array().unwrap();
    let profile: Uuid = serde_json::from_value(page[0]["profile_id"].clone()).unwrap();
    let date = serde_json::from_value::<chrono::NaiveDate>(first["today"].clone()).unwrap();
    let statement = || UsageQuery {
        statement: true,
        team: Some(teams[0]),
        profile: Some(profile),
        from: date.pred_opt(),
        to: Some(date),
        ..Default::default()
    };
    let summary = store.usage_report(&human, statement()).await.unwrap();
    let days = summary["days"].as_array().unwrap();
    assert_eq!(days.len(), 2);
    assert_eq!(days[0]["calls"], 0);
    assert_eq!(days[0]["input_tokens"], "0");
    assert_eq!(
        days[1],
        json!({
            "day":date,"calls":24,"unpriced":1,"pending":0,
            "estimated_calls":11,"reported_calls":12,"free_calls":0,
            "reported_nanos":"144011","estimated_nanos":"132011",
            "input_tokens":null,"cached_tokens":null,"output_tokens":null,"reasoning_tokens":null
        })
    );
    assert_eq!(summary.as_object().unwrap().len(), 5);
    let lines = || UsageQuery {
        lines: true,
        ..statement()
    };
    let ledger = store.usage_report(&human, lines()).await.unwrap();
    assert_eq!(ledger["count"], 24);
    let entries = ledger["lines"].as_array().unwrap();
    assert_eq!(entries.len(), 24);
    assert!(entries.iter().all(|row| row["day"] == json!(date)
        && row.get("seat_id").is_none()
        && row.get("task_id").is_none()));
    assert!(page.iter().all(|row| {
        entries
            .iter()
            .any(|item| row["id"] == item["usage_id"] && row["cost_nanos"] == item["cost_nanos"])
    }));
    assert_eq!(
        entries
            .iter()
            .filter(|row| row["cost_nanos"].is_null())
            .count(),
        1
    );
    for invalid in [
        UsageQuery {
            statement: false,
            ..lines()
        },
        UsageQuery {
            team: None,
            ..lines()
        },
        UsageQuery {
            team: Some(teams[1]),
            ..lines()
        },
        UsageQuery {
            before: Some(Uuid::new_v4()),
            ..lines()
        },
        UsageQuery {
            failed: true,
            ..lines()
        },
    ] {
        assert!(store.usage_report(&human, invalid).await.is_err());
    }
    for invalid in [
        UsageQuery {
            over: true,
            ..statement()
        },
        UsageQuery {
            request: Some(Uuid::new_v4()),
            ..statement()
        },
        UsageQuery {
            seat: Some(fixture.seats[0]),
            ..statement()
        },
        UsageQuery {
            team: None,
            ..statement()
        },
        UsageQuery {
            team: Some(teams[1]),
            ..statement()
        },
        UsageQuery {
            profile: None,
            ..statement()
        },
    ] {
        assert!(store.usage_report(&human, invalid).await.is_err());
    }
    assert_eq!(page.len(), 20);
    assert!(
        page.iter()
            .all(|c| c["excess_nanos"] == 1 && c["seat_id"] == json!(fixture.seats[0]))
    );
    let before = serde_json::from_value(first["next_before"].clone()).unwrap();
    let second = store
        .usage_report(
            &human,
            UsageQuery {
                before,
                ..selected()
            },
        )
        .await
        .unwrap();
    assert_eq!(total(&second), stats);
    assert_eq!(second["failure_costs"], first["failure_costs"]);
    let rows = second["recent"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| !page.contains(row)));
    assert!(second["next_before"].is_null());
    let reported = store
        .usage_report(
            &human,
            UsageQuery {
                cost: Some("reported".into()),
                ..selected()
            },
        )
        .await
        .unwrap();
    assert_eq!(total(&reported)["calls"], 11);
    assert_eq!(total(&reported)["excess_nanos"], 11);
    let unknown = store
        .usage_report(
            &human,
            UsageQuery {
                cost: Some("unknown".into()),
                over: false,
                ..selected()
            },
        )
        .await
        .unwrap();
    assert_eq!(total(&unknown)["calls"], 1);
    assert_eq!(unknown["recent"][0]["reserved_micros"], 24);
    assert!(unknown["recent"][0]["excess_nanos"].is_null());
    assert!(unknown["failure_costs"].is_null());
    let failures = store
        .usage_report(
            &human,
            UsageQuery {
                failed: true,
                ..selected()
            },
        )
        .await
        .unwrap();
    assert_eq!(total(&failures)["calls"], 1);
    assert_eq!(failures["failure_costs"], first["failure_costs"]);
    assert_eq!(failures["recent"].as_array().unwrap().len(), 1);
    assert_eq!(failures["recent"][0]["status"], "invalid");
    assert_eq!(failures["recent"][0]["cost_nanos"], "1001");
    assert!(failures["next_before"].is_null());
    assert!(
        store
            .usage_report(
                &human,
                UsageQuery {
                    team: Some(teams[1]),
                    ..selected()
                }
            )
            .await
            .is_err()
    );
    assert!(
        store
            .usage_report(
                &human,
                UsageQuery {
                    cost: Some("other".into()),
                    ..selected()
                }
            )
            .await
            .is_err()
    );
    let company = store
        .usage_report(
            &admin,
            UsageQuery {
                over: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(total(&company)["excess_nanos"], 44);
    assert_eq!(company["failure_costs"]["reported_nanos"], "2002");
    assert!(
        company["recent"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["seat_id"].is_null() && row["task_id"].is_null())
    );
}
