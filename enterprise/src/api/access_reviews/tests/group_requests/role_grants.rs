use super::*;

const ROLES: &str = "/group-roles";

struct Grant {
    g: Group,
    role: Uuid,
    other: Uuid,
    colleague: Uuid,
}

impl Grant {
    async fn new(pool: PgPool) -> Self {
        let g = Group::new(pool).await;
        let colleague =
            g.f.store
                .add_employee(&g.f.admin, "Other group")
                .await
                .unwrap()
                .id;
        let grant = Self {
            g,
            role: Uuid::new_v4(),
            other: Uuid::new_v4(),
            colleague,
        };
        grant.peer_group(0, false).await;
        grant.change_role(0).await;
        grant
    }

    async fn peer_group(&self, revision: i64, conflict: bool) {
        let f = &self.g.f;
        let mut members = std::collections::BTreeSet::from([self.colleague]);
        if conflict {
            members.insert(f.reviewer);
        }
        f.store
            .set_local_group(
                &f.admin,
                self.other,
                GroupUpdate {
                    label: "Support leads".into(),
                    enabled: true,
                    expected_revision: revision,
                    members,
                    requester_seats: Default::default(),
                },
            )
            .await
            .unwrap();
    }

    async fn change_role(&self, revision: i64) {
        let f = &self.g.f;
        f.store
            .set_local_role(
                &f.admin,
                self.role,
                RoleUpdate {
                    label: "Staff administration".into(),
                    enabled: true,
                    expected_revision: revision,
                    permissions: [Permission::CreateEmployees, Permission::ViewUsage].into(),
                    people: [f.employee.id()].into(),
                    groups: [self.g.id, self.other].into(),
                    expires_at: Some(chrono::Utc::now() + chrono::Duration::hours(2)),
                },
            )
            .await
            .unwrap();
    }

    async fn request(&self, group: Uuid) -> Value {
        let f = &self.g.f;
        let view = f.call(&f.token, "", None, StatusCode::OK).await;
        let target = view["group_roles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["group_id"] == json!(group))
            .unwrap();
        assert_eq!(target["role_id"], json!(self.role));
        assert!(target.get("members").is_none());
        json!({"group_id":group,"group_revision":target["group_revision"],
            "role_id":self.role,"role_revision":target["role_revision"],"audience":target["audience"],
            "reviewer_id":f.reviewer,"review_minutes":240,
            "purpose":"Review seasonal admin access","reference":"PRIVATE-case"})
    }
    async fn open(&self, group: Uuid) -> String {
        let f = &self.g.f;
        f.call(
            &f.token,
            ROLES,
            Some(self.request(group).await),
            StatusCode::CREATED,
        )
        .await["id"]
            .as_str()
            .unwrap()
            .into()
    }
    async fn decide(&self, id: &str, choice: &str, status: StatusCode) {
        let f = &self.g.f;
        f.call(
            &f.reader,
            &format!("{ROLES}/{id}/decision"),
            Some(json!({"decision":choice,"reference":"PRIVATE-vote"})),
            status,
        )
        .await;
    }
    async fn counts(&self) -> Vec<(Uuid, String)> {
        sqlx::query_as("SELECT principal_id,permission FROM effective_local_permissions
               WHERE permission IN ('create_employees','view_usage') ORDER BY principal_id,permission")
            .fetch_all(&self.g.f.pool).await.unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_group_vote_receipt_identifies_its_assignment_even_after_removal(pool: PgPool) {
    let t = Grant::new(pool).await;
    let g = &t.g;
    let f = &g.f;
    let role = t.open(g.id).await;
    t.decide(&role, "remove", SAVED).await;
    let request = g.open(g.seat).await;
    g.decide(&request, "remove", SAVED).await;
    let remaining = t.counts().await;
    for (id, kind, other) in [
        (&role, "group_role", "group_request"),
        (&request, "group_request", "group_role"),
    ] {
        let mut body = json!({"id":id,"kind":other,"reference":"PRIVATE-vote","decision":"remove"});
        f.call(&f.reader, "/mine/receipt", Some(body.clone()), MISSING)
            .await;
        body["kind"] = json!(kind);
        f.call(&f.subject, "/mine/receipt", Some(body.clone()), MISSING)
            .await;
        assert_eq!(
            f.call(&f.reader, "/mine/receipt", Some(body), StatusCode::OK)
                .await,
            json!({"confirmed":true})
        );
    }
    assert_eq!(t.counts().await, remaining);
    assert_eq!(f.mine().await, json!([]));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn removing_one_inherited_grant_keeps_direct_people_other_groups_and_request_routes(
    pool: PgPool,
) {
    let t = Grant::new(pool.clone()).await;
    let g = &t.g;
    let f = &g.f;
    let original = t.counts().await;
    assert_eq!(original.len(), 6);
    let request = t.request(g.id).await;
    let sibling = t.open(t.other).await;
    let id = t.open(g.id).await;
    f.call(&f.token, ROLES, Some(request.clone()), STALE).await;
    let mine = f.mine().await;
    let item = &mine[0];
    assert_eq!(item["id"], id);
    assert_eq!(item["kind"], "group_role");
    assert_eq!(item["member_count"], 2);
    assert_eq!(item["retained_count"], 1);
    assert_eq!(item["deadline"], item["prior_expiry"]);
    assert_eq!(
        item["permissions"],
        json!(["create_employees", "view_usage"])
    );
    assert!(!item.to_string().contains(&g.peer.id().to_string()));
    assert!(item.get("audience").is_none() && item.get("excluded_reviewers").is_none());
    let path = format!("{ROLES}/{id}/decision");
    let vote = Some(json!({"decision":"remove","reference":"PRIVATE-denied"}));
    f.call(&f.subject, &path, vote.clone(), MISSING).await;
    f.call(&f.token, &path, vote, StatusCode::FORBIDDEN).await;
    t.decide(&id, "remove", SAVED).await;
    t.decide(&id, "keep", STALE).await;
    t.decide(&sibling, "remove", STALE).await;
    assert!(f.mine().await.as_array().unwrap().is_empty());
    let expected: Vec<_> = original
        .into_iter()
        .filter(|(who, _)| *who != g.peer.id())
        .collect();
    assert_eq!(t.counts().await, expected);
    assert!(matches!(
        f.store.add_employee(&g.peer, "Cannot create").await,
        Err(openemployee_store::Error::Denied)
    ));
    f.store
        .add_employee(&f.employee, "Can create")
        .await
        .unwrap();
    f.store
        .submit(
            &g.peer,
            g.seat,
            "Existing group request",
            json!({}),
            "still-routed",
        )
        .await
        .unwrap();
    assert_eq!(g.grant(g.seat).await["group_revision"], 1);
    assert!(f.allowed().await);
    let review = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(review["items"][0]["status"], "removed");
    assert_eq!(review["items"][0]["evidence"], "PRIVATE-vote");
    assert_eq!(review["items"][1]["status"], "stale");
    assert_eq!(review["group_roles"].as_array().unwrap().len(), 1);
    assert_eq!(review["group_roles"][0]["role_revision"], 2);
    assert_eq!(review["group_roles"][0]["group_id"], json!(t.other));
    assert_eq!(
        review["group_roles"][0]["prior_expiry"],
        item["prior_expiry"]
    );
    f.call(&f.token, ROLES, Some(request), STALE).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewer_must_be_independent_of_every_recipient_and_their_linked_accounts(pool: PgPool) {
    let t = Grant::new(pool.clone()).await;
    let g = &t.g;
    let f = &g.f;
    let mut wrong = t.request(t.other).await;
    // The employee is a direct holder but outside the group under review.
    wrong["reviewer_id"] = json!(f.employee.id());
    f.call(&f.token, ROLES, Some(wrong), STALE).await;
    let initial = t.open(g.id).await;
    t.peer_group(1, true).await;
    let inventory = f.call(&f.token, "", None, StatusCode::OK).await;
    for item in inventory["group_roles"].as_array().unwrap() {
        assert!(
            item["excluded_reviewers"]
                .as_array()
                .unwrap()
                .contains(&json!(f.reviewer))
        );
    }
    assert_eq!(f.mine().await, json!([]));
    f.call(&f.token, ROLES, Some(t.request(g.id).await), STALE)
        .await;
    t.peer_group(2, false).await;
    t.decide(&initial, "remove", STALE).await;
    let fresh = t.open(g.id).await;
    sqlx::query("INSERT INTO oe_oidc_bindings(issuer,client_id,subject,principal_id)
        VALUES('https://identity.test','v1','same-person',$1),('https://identity.test','v2','same-person',$2)")
        .bind(t.colleague).bind(f.reviewer).execute(&pool).await.unwrap();
    assert_eq!(f.mine().await, json!([]));
    t.decide(&fresh, "keep", STALE).await;
    f.call(&f.token, ROLES, Some(t.request(g.id).await), STALE)
        .await;
    assert_eq!(t.counts().await.len(), 6);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn changed_appointments_and_terms_cannot_resurrect_old_decision_rights(pool: PgPool) {
    let t = Grant::new(pool.clone()).await;
    let g = &t.g;
    let f = &g.f;
    let initial = t.counts().await;
    for change in [
        "role", "roster", "member", "reviewer", "owner", "restore", "term",
    ] {
        let request = t.request(g.id).await;
        let id = t.open(g.id).await;
        match change {
            "role" => t.change_role(1).await,
            "roster" => {
                g.edit(1, true).await;
                g.edit(2, false).await;
            }
            "member" | "owner" => {
                sqlx::query(
                    "UPDATE principals SET identity_revision=gen_random_uuid() WHERE id=$1",
                )
                .bind(if change == "member" {
                    g.peer.id()
                } else {
                    f.admin.id()
                })
                .execute(&pool)
                .await
                .unwrap();
            }
            "reviewer" => {
                sqlx::query(
                    "UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1",
                )
                .bind(f.reviewer)
                .execute(&pool)
                .await
                .unwrap();
            }
            "restore" => {
                sqlx::query("UPDATE oe_audit_retention SET review_required=true,stream_epoch=gen_random_uuid()")
                    .execute(&pool).await.unwrap();
                t.decide(&id, "remove", STALE).await;
                f.call(&f.token, ROLES, Some(request.clone()), STALE).await;
                sqlx::query("UPDATE oe_audit_retention SET review_required=false")
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            _ => {
                let mut term = f.licenses.require().await.unwrap();
                f.lapse().await;
                f.call(&f.token, "", None, StatusCode::PAYMENT_REQUIRED)
                    .await;
                t.decide(&id, "remove", StatusCode::PAYMENT_REQUIRED).await;
                assert_eq!(t.counts().await, initial);
                term.revision += 1;
                let (issuer, _) = signer();
                f.licenses.import(&issue(&issuer, &term)).await.unwrap();
            }
        }
        assert_eq!(f.mine().await, json!([]), "{change}");
        t.decide(&id, "remove", STALE).await;
        if matches!(change, "role" | "roster" | "member") {
            f.call(&f.token, ROLES, Some(request), STALE).await;
        }
        assert_eq!(t.counts().await, initial, "{change}");
    }
    let fresh = t.open(g.id).await;
    t.decide(&fresh, "keep", SAVED).await;
    assert_eq!(t.counts().await, initial);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn populated_roles_and_pending_request_reviews_survive_install_and_share_one_cursor(
    pool: PgPool,
) {
    let t = Grant::new(pool.clone()).await;
    let f = &t.g.f;
    let direct = f.open(1).await;
    let route = t.g.open(t.g.seat).await;
    let prior = f.mine().await;
    let grants = t.counts().await;
    sqlx::raw_sql(
        "DROP VIEW oe_group_role_review_state;
         DROP VIEW oe_group_role_grants; DROP TABLE oe_group_role_reviews;",
    )
    .execute(&pool)
    .await
    .unwrap();
    install(&pool).await.unwrap();
    assert_eq!(f.mine().await, prior);
    let item = t.open(t.g.id).await;
    install(&pool).await.unwrap();
    install(&pool).await.unwrap();
    let current = f.mine().await;
    assert_eq!(current[0]["id"], item);
    assert_eq!(current[1]["id"], route);
    assert_eq!(current[2]["id"], direct);
    let before: i64 = sqlx::query_scalar("SELECT seq FROM oe_group_role_reviews")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        f.call(
            &f.reader,
            &format!("/mine?before={before}"),
            None,
            StatusCode::OK
        )
        .await["items"],
        prior
    );
    for query in [
        "/mine?due_only=true".into(),
        format!("/mine?campaign_id={}", Uuid::new_v4()),
    ] {
        assert_eq!(
            f.call(&f.reader, &query, None, StatusCode::OK).await["items"],
            json!([])
        );
    }
    let after = format!("?after_group_role={}", t.role);
    f.call(&f.token, &after, None, StatusCode::BAD_REQUEST)
        .await;
    let next = f
        .call(
            &f.token,
            &format!("{after}&after_role_group={}", t.g.id.min(t.other)),
            None,
            StatusCode::OK,
        )
        .await;
    assert_eq!(next["group_roles"].as_array().unwrap().len(), 1);
    assert_eq!(
        next["group_roles"][0]["group_id"],
        json!(t.g.id.max(t.other))
    );
    assert_eq!(t.counts().await, grants);
    f.call(&f.token, ROLES, Some(t.request(t.g.id).await), STALE)
        .await;
    t.decide(&item, "keep", SAVED).await;
    t.g.decide(&route, "keep", SAVED).await;
    f.decide(&f.reader, &direct, "keep", SAVED).await;
    assert_eq!(f.mine().await, json!([]));
    assert_eq!(t.counts().await, grants);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn competing_group_role_decisions_have_one_effect_and_private_retryable_receipts(
    pool: PgPool,
) {
    let t = Grant::new(pool.clone()).await;
    let f = &t.g.f;
    let request = t.request(t.g.id).await;
    let open = || f.call(&f.token, ROLES, Some(request.clone()), StatusCode::CREATED);
    let head: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let first = open().await["id"].as_str().unwrap().to_string();
    f.call(&f.token, ROLES, Some(request.clone()), STALE).await;
    for status in [SAVED, STALE] {
        f.call(
            &f.token,
            &format!("{ROLES}/{first}/withdraw"),
            Some(json!({"reference":"PRIVATE-stop"})),
            status,
        )
        .await;
    }
    t.decide(&first, "remove", STALE).await;
    let second = open().await;
    t.decide(second["id"].as_str().unwrap(), "keep", SAVED)
        .await;
    let last = open().await;
    let path = format!(
        "{}{ROLES}/{}/decision",
        f.page,
        last["id"].as_str().unwrap()
    );
    let vote = || {
        f.client
            .post(&path)
            .bearer_auth(&f.reader)
            .json(&json!({"decision":"remove","reference":"PRIVATE-removal"}))
            .send()
    };
    let (a, b) = tokio::join!(vote(), vote());
    let mut status = [a.unwrap().status().as_u16(), b.unwrap().status().as_u16()];
    status.sort();
    assert_eq!(status, [204, 409]);
    let owner = f.admin.id();
    let reviewer = f.reviewer;
    let expected = [
        (owner, "access_review.group_role_opened"),
        (owner, "access_review.group_role_open_denied"),
        (owner, "access_review.group_role_withdrawn"),
        (owner, "access_review.group_role_withdraw_denied"),
        (reviewer, "access_review.group_role_decision_denied"),
        (owner, "access_review.group_role_opened"),
        (reviewer, "access_review.group_role_kept"),
        (owner, "access_review.group_role_opened"),
        (reviewer, "access_review.group_role_removed"),
        (reviewer, "access_review.group_role_decision_denied"),
    ];
    let rows: Vec<(String, Value)> =
        sqlx::query_as("SELECT event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(head)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(rows.len(), expected.len());
    for (event, detail) in rows {
        assert!(!detail.to_string().contains("PRIVATE"));
        assert!(!detail.to_string().contains(&t.g.peer.id().to_string()));
        if event.ends_with("_denied") {
            assert_eq!(detail, json!({}));
        }
    }
    crate::delivery::tests::check_access_receipts(
        &pool,
        head,
        &expected,
        "access_review.group_role_withdraw_denied",
    )
    .await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn audit_failure_or_delay_rolls_back_both_the_role_change_and_decision(pool: PgPool) {
    let t = Grant::new(pool.clone()).await;
    let f = &t.g.f;
    let id = t.open(t.g.id).await;
    let old = t.counts().await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT no_group_removal
        CHECK(event<>'access_review.group_role_removed') NOT VALID",
    )
    .execute(&pool)
    .await
    .unwrap();
    t.decide(&id, "remove", StatusCode::SERVICE_UNAVAILABLE)
        .await;
    assert_eq!(f.mine().await[0]["id"], id);
    assert_eq!(t.counts().await, old);
    sqlx::raw_sql(
        "ALTER TABLE oe_audit_evidence DROP CONSTRAINT no_group_removal;
         CREATE FUNCTION delay_role_removal() RETURNS trigger LANGUAGE plpgsql AS $$
         DECLARE cutoff timestamptz;
         BEGIN
            SELECT deadline INTO STRICT cutoff FROM oe_group_role_reviews WHERE outcome='removed';
            IF cutoff<=clock_timestamp() THEN RAISE EXCEPTION 'expired before projection'; END IF;
            PERFORM pg_sleep(extract(epoch FROM cutoff-clock_timestamp())+0.01);
            RETURN NEW;
         END $$;
         CREATE TRIGGER delay_role_removal BEFORE INSERT ON oe_audit_evidence
            FOR EACH ROW WHEN (NEW.event='access_review.group_role_removed')
            EXECUTE FUNCTION delay_role_removal();
         UPDATE oe_group_role_reviews SET deadline=clock_timestamp()+interval '3 seconds'",
    )
    .execute(&pool)
    .await
    .unwrap();
    t.decide(&id, "remove", STALE).await;
    let page = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(page["items"][0]["status"], "expired");
    assert_eq!(page["items"][0]["evidence"], Value::Null);
    assert_eq!(page["group_roles"][0]["role_revision"], 1);
    assert_eq!(t.counts().await, old);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS(SELECT FROM history WHERE event='access_review.group_role_removed')
       AND NOT EXISTS(SELECT FROM oe_audit_evidence WHERE event='access_review.group_role_removed')
       AND (SELECT count(*) FROM history WHERE event='access_review.group_role_decision_denied')=1"
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    );
}
