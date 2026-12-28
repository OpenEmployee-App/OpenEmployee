use super::*;

impl Group {
    fn service(&self) -> Official {
        Official {
            core: self.f.store.clone(),
            licenses: self.f.licenses.clone(),
        }
    }

    async fn recurring(&self) -> Value {
        let mut input = self.batch().await;
        input["repeat"] = json!({"every_days":7,"cycles":3});
        input
    }

    async fn windows(&self, series: &str) -> Value {
        self.f
            .call(
                &self.f.token,
                &format!("?campaign_id={series}"),
                None,
                StatusCode::OK,
            )
            .await["schedule"]
            .clone()
    }

    async fn due(&self, id: &str, n: i32, late: bool) {
        sqlx::query(
            "UPDATE oe_group_review_cycles SET
             scheduled_for=now()-CASE WHEN $3 THEN interval '40 minutes' ELSE interval '5 minutes' END,
             deadline=now()+CASE WHEN $3 THEN interval '-10 minutes' ELSE interval '25 minutes' END
             WHERE series_id=$1 AND cycle_no=$2"
        ).bind(Uuid::parse_str(id).unwrap()).bind(n).bind(late).execute(&self.f.pool).await.unwrap();
    }

    async fn keep_cycle(&self) {
        let items = self.f.mine().await;
        let items = items.as_array().unwrap();
        assert_eq!(items.len(), 2);
        for row in items {
            self.decide(row["id"].as_str().unwrap(), "keep", SAVED)
                .await;
        }
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn replicas_open_one_repeat_with_original_windows_and_independent_reminders(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let record = g.launch(g.recurring().await, CREATED).await;
    let id = record["id"].as_str().unwrap();
    let site = g.service();
    assert!(!cycles::advance(&site).await.unwrap());
    let plan = g.windows(id).await;
    assert_eq!(plan.as_array().unwrap().len(), 3);
    assert_eq!(plan[0]["id"], id);
    assert_eq!(plan[1]["state"], "scheduled");
    g.keep_cycle().await;
    g.due(id, 2, false).await;
    install(&pool).await.unwrap();
    let (a, b) = tokio::join!(cycles::advance(&site), cycles::advance(&site));
    assert_ne!(a.unwrap(), b.unwrap());
    let current = g.windows(id).await;
    let second = current[1]["id"].as_str().unwrap();
    assert_eq!(g.windows(second).await, current);
    assert_eq!(current[1]["state"], "opened");
    let mine = f.call(&f.reader, "/mine", None, StatusCode::OK).await;
    assert!(mine.get("schedule").is_none());
    assert_eq!(mine["items"].as_array().unwrap().len(), 2);
    let first = item(&mine["items"], g.seat);
    let last = item(&mine["items"], g.second);
    assert_eq!(first["deadline"], current[1]["deadline"]);
    assert_eq!(first["reminder_due"], true);
    assert_eq!(last["reminder_due"], false);
    assert_eq!(first["campaign_id"], second);
    assert!(first["evidence"].is_null());
    let difference: i64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM max(deadline)-min(deadline))::bigint
        FROM oe_group_request_reviews WHERE campaign_id=$1",
    )
    .bind(Uuid::parse_str(second).unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(difference, 3600);
    for _ in 0..2 {
        let page = f
            .call(&f.reader, "/mine?due_only=true", None, StatusCode::OK)
            .await;
        assert_eq!(page["items"], json!([first]));
        assert!(!cycles::advance(&site).await.unwrap());
    }
    g.keep_cycle().await;
    assert_eq!(f.mine().await, json!([]));
    g.due(id, 3, true).await;
    assert!(cycles::advance(&site).await.unwrap());
    assert_eq!(g.windows(id).await[2]["state"], "missed");
    assert_eq!(f.mine().await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn overlapping_or_out_of_term_windows_never_reserve_even_one_grant(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let input = g.recurring().await;
    for (days, cycles, status) in [
        (0, 2, INVALID),
        (7, 1, INVALID),
        (7, 13, INVALID),
        (90, 12, INVALID),
        (30, 2, STALE),
    ] {
        let mut bad = input.clone();
        bad["repeat"] = json!({"every_days":days,"cycles":cycles});
        g.launch(bad, status).await;
    }
    let mut overlap = input.clone();
    overlap["repeat"]["every_days"] = json!(1);
    overlap["grants"][1]["review_minutes"] = json!(1441);
    g.launch(overlap, INVALID).await;
    assert_eq!(g.f.mine().await, json!([]));
    let orphan:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM oe_group_review_cycles)
        OR EXISTS(SELECT FROM oe_group_request_reviews) OR EXISTS(SELECT FROM oe_group_review_policies)")
        .fetch_one(&pool).await.unwrap();
    assert!(!orphan);
    let initial = g.launch(g.batch().await, CREATED).await;
    assert_eq!(g.windows(initial["id"].as_str().unwrap()).await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn stop_is_owner_only_and_removing_a_route_cannot_resurrect_it_on_repeat(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    let input = g.recurring().await;
    let outsider:Uuid=sqlx::query_scalar(
        "INSERT INTO principals(id,kind,name) VALUES(gen_random_uuid(),'admin','Other admin') RETURNING id"
    ).fetch_one(&pool).await.unwrap();
    let other = f.store.recovery_session(outsider).await.unwrap();
    let before = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let opened = g.launch(input.clone(), CREATED).await;
    let id = opened["id"].as_str().unwrap();
    let path = format!("{BATCH}/{id}/stop-repeats");
    let note = json!({"reference":"PRIVATE-STOP"});
    f.call(&f.reader, &path, Some(note.clone()), StatusCode::FORBIDDEN)
        .await;
    f.call(&other, &path, Some(note.clone()), STALE).await;
    f.call(&f.token, &path, Some(note.clone()), SAVED).await;
    f.call(&f.token, &path, Some(note), STALE).await;
    let owner = f.admin.id();
    crate::delivery::tests::check_access_receipts(
        &pool,
        before,
        &[
            (owner, "access_review.group_campaign_opened"),
            (outsider, "access_review.group_stop_repeats_denied"),
            (owner, "access_review.group_repeats_stopped"),
            (owner, "access_review.group_stop_repeats_denied"),
        ],
        "access_review.group_stop_repeats_denied",
    )
    .await;
    let windows = g.windows(id).await;
    assert_eq!(windows[1]["state"], "stopped");
    assert_eq!(windows[2]["evidence"], "PRIVATE-STOP");
    g.keep_cycle().await;
    let second = g.launch(input, CREATED).await;
    let series = second["id"].as_str().unwrap();
    g.decide(
        item(&second["items"], g.seat)["id"].as_str().unwrap(),
        "remove",
        SAVED,
    )
    .await;
    let pending = f.mine().await;
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["seat_id"], json!(g.second));
    g.decide(pending[0]["id"].as_str().unwrap(), "keep", SAVED)
        .await;
    let saved = g.windows(series).await;
    for n in [1, 2] {
        assert_eq!(saved[n]["state"], "blocked");
        assert_eq!(saved[n]["reason"], "route_removed");
    }
    g.edit(2, false).await;
    g.due(series, 2, false).await;
    assert!(!cycles::advance(&g.service()).await.unwrap());
    assert_eq!(f.mine().await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawing_one_route_or_all_pending_routes_stops_the_rest_of_the_series(pool: PgPool) {
    let g = Group::new(pool).await;
    for all in [true, false] {
        let launched = g.launch(g.recurring().await, CREATED).await;
        let id = launched["id"].as_str().unwrap();
        if all {
            g.stop(id, SAVED).await;
        } else {
            let first = launched["items"][0]["id"].as_str().unwrap();
            g.f.call(
                &g.f.token,
                &format!("{PATH}/{first}/withdraw"),
                Some(json!({"reference":"PRIVATE-release"})),
                SAVED,
            )
            .await;
            let pending = g.f.mine().await;
            assert_eq!(pending.as_array().unwrap().len(), 1);
            g.decide(pending[0]["id"].as_str().unwrap(), "keep", SAVED)
                .await;
        }
        let plan = g.windows(id).await;
        assert_eq!(plan[1]["state"], "stopped");
        assert_eq!(plan[2]["evidence"], "PRIVATE-release");
        assert_eq!(g.f.mine().await, json!([]));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn every_repeat_checks_the_original_authority_even_after_prior_keeps(pool: PgPool) {
    let g = Group::new(pool.clone()).await;
    let f = &g.f;
    for (edit, reason) in [
        ("owner", "owner_changed"),
        ("passkey", "reviewer_changed"),
        ("restore", "recovery_changed"),
        ("seat", "policy_changed"),
        ("company", "policy_changed"),
        ("worker", "policy_changed"),
        ("identity", "route_changed"),
        ("roster", "route_changed"),
        ("renew", "term_changed"),
        ("linked", "reviewer_changed"),
    ] {
        let initial = g.launch(g.recurring().await, CREATED).await;
        let id = initial["id"].as_str().unwrap();
        g.keep_cycle().await;
        match edit {
            "owner" | "identity" => {
                sqlx::query(
                    "UPDATE principals SET identity_revision=gen_random_uuid() WHERE id=$1",
                )
                .bind(if edit == "owner" {
                    f.admin.id()
                } else {
                    g.peer.id()
                })
                .execute(&pool)
                .await
                .unwrap();
            }
            "passkey" => {
                sqlx::query(
                    "UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1",
                )
                .bind(f.reviewer)
                .execute(&pool)
                .await
                .unwrap();
            }
            "worker" => {
                sqlx::query("UPDATE principals SET identity_revision=gen_random_uuid() WHERE id=(SELECT principal_id FROM seats WHERE id=$1)")
                .bind(g.seat).execute(&pool).await.unwrap();
            }
            "seat" => {
                sqlx::query("UPDATE seats SET policy_revision=policy_revision+1 WHERE id=$1")
                    .bind(g.seat)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "company" => {
                sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES(1,'{}',$1)")
                .bind(f.admin.id()).execute(&pool).await.unwrap();
            }
            "roster" => {
                g.edit(1, true).await;
                g.edit(2, false).await;
            }
            "restore" => {
                sqlx::query("UPDATE oe_audit_retention SET stream_epoch=gen_random_uuid()")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            "renew" => {
                let mut term = f.licenses.require().await.unwrap();
                term.revision += 1;
                let (issuer, _) = signer();
                f.licenses.import(&issue(&issuer, &term)).await.unwrap();
            }
            "linked" => {
                sqlx::query("INSERT INTO oe_oidc_bindings(issuer,client_id,subject,principal_id)
                VALUES('https://identity.test','one','same',$1),('https://identity.test','two','same',$2)")
                .bind(g.peer.id()).bind(f.reviewer).execute(&pool).await.unwrap();
            }
            _ => unreachable!(),
        }
        g.due(id, 2, false).await;
        assert!(cycles::advance(&g.service()).await.unwrap(), "{edit}");
        let plan = g.windows(id).await;
        for n in [1, 2] {
            assert_eq!(plan[n]["state"], "blocked", "{edit}: {plan}");
            assert_eq!(plan[n]["reason"], reason, "{edit}");
        }
        assert!(
            g.series(id)
                .await
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["status"] == "kept")
        );
        assert_eq!(f.mine().await, json!([]));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_competing_review_stops_the_complete_group_repeat_but_keeps_the_existing_reservation(
    pool: PgPool,
) {
    let g = Group::new(pool).await;
    let initial = g.launch(g.recurring().await, CREATED).await;
    let id = initial["id"].as_str().unwrap();
    g.keep_cycle().await;
    let other = g.open(g.seat).await;
    g.due(id, 2, false).await;
    assert!(cycles::advance(&g.service()).await.unwrap());
    let plan = g.windows(id).await;
    assert_eq!(plan[1]["reason"], "review_conflict");
    assert_eq!(plan[2]["state"], "blocked");
    let mine = g.f.mine().await;
    assert_eq!(mine.as_array().unwrap().len(), 1);
    assert_eq!(mine[0]["id"], other);
}
