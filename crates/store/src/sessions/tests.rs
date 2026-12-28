use super::*;

async fn sign_in(store: &Store, admin: &Human, id: Uuid) -> (String, Human) {
    let token = store.employee_session(admin, id).await.unwrap();
    let actor = store.authenticate(&token).await.unwrap();
    (token, actor)
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn company_login_is_distinct_from_personal_consent_and_local_access(pool: sqlx::PgPool) {
    let store = Store { pool };
    let owner = store.bootstrap("Company", "Owner").await.unwrap();
    let admin = store.authenticate(&owner).await.unwrap();
    let id = store.add_employee(&admin, "Employee").await.unwrap().id;
    let (_, local) = sign_in(&store, &admin, id).await;
    let (token, login) = sign_in(&store, &admin, id).await;
    sqlx::query("UPDATE sessions SET proof_kind='saml' WHERE session_id=$1")
        .bind(login.session)
        .execute(&store.pool)
        .await
        .unwrap();
    let employee = store.authenticate(&token).await.unwrap();
    let page = store.own_sessions(&employee, None).await.unwrap();
    assert_eq!(page.current.method, "saml");
    assert!(!page.independently_verified);
    assert!(
        store
            .own_sessions(&local, None)
            .await
            .unwrap()
            .others
            .is_empty()
    );
    let end = EndSignIns::One {
        id: page.current.id,
    };
    assert!(matches!(
        store.end_other_sessions(&local, end).await,
        Err(Error::NotFound)
    ));
    assert!(store.authenticate(&token).await.is_ok());
    assert!(!store.needs_passkey_for_oidc(&token).await.unwrap());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn losing_chat_proof_withdraws_cross_method_management(pool: sqlx::PgPool) {
    let store = Store { pool };
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let id = store.add_employee(&admin, "Employee").await.unwrap().id;
    let (_, employee) = sign_in(&store, &admin, id).await;
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO connections(id,label,provider,endpoint) VALUES($1,'Internal','slack','https://example.invalid')")
        .bind(connection).execute(&store.pool).await.unwrap();
    sqlx::query("INSERT INTO slack_ingress(connection_id,workspace,signing_secret) VALUES($1,'org','fixture')")
        .bind(connection).execute(&store.pool).await.unwrap();
    sqlx::query("INSERT INTO slack_actor_links(connection_id,external_id,employee_id) VALUES($1,'member',$2)")
        .bind(connection).bind(id).execute(&store.pool).await.unwrap();
    let actor = crate::ChatActor {
        connection,
        provider: "slack",
        realm: "org".into(),
        external_actor: "member".into(),
    };
    let mut sign_ins = Vec::new();
    for event in ["first", "second"] {
        let code = store.employee_challenge(&actor, event).await.unwrap();
        let token = store.verify_employee(&employee, &code).await.unwrap();
        sign_ins.push(store.authenticate(&token).await.unwrap());
    }
    let first = &sign_ins[0];
    let second = sign_ins[1].session.unwrap();
    let before = store.own_sessions(first, None).await.unwrap();
    assert!(before.independently_verified);
    assert_eq!(before.total_others, 2);
    assert!(before.others.iter().any(|r| r.id == second));
    sqlx::query("DELETE FROM slack_actor_links WHERE connection_id=$1")
        .bind(connection)
        .execute(&store.pool)
        .await
        .unwrap();
    let after = store.own_sessions(first, None).await.unwrap();
    assert!(!after.independently_verified);
    assert_eq!(after.total_others, 1);
    assert_eq!(after.others[0].id, employee.session.unwrap());
    let bulk = EndSignIns::Others {
        revision: before.revision,
    };
    assert!(matches!(
        store.end_other_sessions(first, bulk).await,
        Err(Error::Conflict(_))
    ));
    let single = EndSignIns::One { id: second };
    assert!(matches!(
        store.end_other_sessions(first, single).await,
        Err(Error::NotFound)
    ));
    assert!(store.own_sessions(&sign_ins[1], None).await.is_ok());
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn own_sign_ins_fence_other_replicas_and_preserve_independent_access(pool: sqlx::PgPool) {
    let store = Store { pool: pool.clone() };
    let second = Store { pool };
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let id = store.add_employee(&admin, "Employee").await.unwrap().id;
    let (one, current) = sign_in(&store, &admin, id).await;
    let (two, other) = sign_in(&second, &admin, id).await;
    let (sso, independent) = sign_in(&store, &admin, id).await;
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE session_id=$1")
        .bind(independent.session)
        .execute(&store.pool)
        .await
        .unwrap();
    let list = store.own_sessions(&current, None).await.unwrap();
    assert!(!list.independently_verified);
    assert_eq!(list.total_others, 1);
    assert_eq!(list.others[0].id, other.session.unwrap());
    assert!(list.current.issued_at.is_some());
    assert_eq!(list.current.method, "local");
    for target in [&current, &independent, &admin] {
        let request = EndSignIns::One {
            id: target.session.unwrap(),
        };
        assert!(matches!(
            store.end_other_sessions(&current, request).await,
            Err(Error::NotFound)
        ));
    }
    assert!(matches!(
        store.own_sessions(&Human::internal(id), None).await,
        Err(Error::Denied)
    ));
    let full = second.own_sessions(&independent, None).await.unwrap();
    assert!(full.independently_verified);
    assert_eq!(full.current.method, "oidc");
    assert_eq!(full.total_others, 2);
    // Each replica tries to end the other sign-in. Exactly one owner
    // reaches its update; neither a deadlock nor two successes is valid.
    let (a, b) = tokio::join!(
        store.end_other_sessions(
            &current,
            EndSignIns::One {
                id: other.session.unwrap()
            }
        ),
        second.end_other_sessions(
            &other,
            EndSignIns::One {
                id: current.session.unwrap()
            }
        )
    );
    let (lost, old_actor, kept) = match (a, b) {
        (Ok(1), Err(Error::Denied)) => (two, other, one),
        (Err(Error::Denied), Ok(1)) => (one, current, two),
        result => panic!("unexpected race outcome: {result:?}"),
    };
    assert!(matches!(
        store.authenticate(&lost).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        second.directory(&old_actor).await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        second.own_sessions(&old_actor, None).await,
        Err(Error::Denied)
    ));
    assert!(store.authenticate(&kept).await.is_ok());
    assert!(second.authenticate(&sso).await.is_ok());
    let request = EndSignIns::Others {
        revision: full.revision,
    };
    assert!(matches!(
        store.end_other_sessions(&independent, request).await,
        Err(Error::Conflict(_))
    ));
    let fresh = store.own_sessions(&independent, None).await.unwrap();
    assert_eq!(fresh.total_others, 1);
    let request = EndSignIns::Others {
        revision: fresh.revision,
    };
    assert_eq!(
        second
            .end_other_sessions(&independent, request)
            .await
            .unwrap(),
        1
    );
    assert!(matches!(
        second.authenticate(&kept).await,
        Err(Error::Denied)
    ));
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(id)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store.own_sessions(&independent, None).await,
        Err(Error::Denied)
    ));
    assert!(store.authenticate(&token).await.is_ok());
    let audit: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT detail FROM history WHERE actor_id=$1 AND event IN
        ('identity.session_ended','identity.other_sessions_ended')",
    )
    .bind(id)
    .fetch_all(&store.pool)
    .await
    .unwrap();
    assert_eq!(audit.len(), 2);
    assert!(
        audit
            .iter()
            .all(|item| item["count"] == 1 && !item.to_string().contains("oe_"))
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn bulk_sign_out_requires_the_exact_visible_set_including_later_pages(pool: sqlx::PgPool) {
    let prior = sqlx::migrate::Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 100)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..sqlx::migrate::Migrator::DEFAULT
    };
    prior.run(&pool).await.unwrap();
    let store = Store { pool };
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    // Seed the prior schema as data, then exercise today's authentication
    // methods only after running the remaining migrations.
    let previous = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO sessions(digest,principal_id,expires_at)
        SELECT $1,id,clock_timestamp()+interval '1 hour' FROM principals WHERE kind='admin'",
    )
    .bind(Sha256::digest(previous.as_bytes()).to_vec())
    .execute(&store.pool)
    .await
    .unwrap();
    crate::MIGRATOR.run(&store.pool).await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let old = store.authenticate(&previous).await.unwrap();
    sqlx::query(
        "INSERT INTO sessions(digest,principal_id,expires_at)
         SELECT uuid_send(gen_random_uuid()),$1,statement_timestamp()+interval '1 hour'
         FROM generate_series(1,20)",
    )
    .bind(owner.id())
    .execute(&store.pool)
    .await
    .unwrap();
    let first = store.own_sessions(&owner, None).await.unwrap();
    assert!(first.current.issued_at.is_none());
    assert!(first.others.iter().all(|entry| entry.issued_at.is_some()));
    assert_eq!(first.others.len(), PAGE_SIZE);
    assert_eq!(first.total_others, PAGE_SIZE + 1);
    let last = store.own_sessions(&owner, first.next_after).await.unwrap();
    assert_eq!(last.next_after, None);
    assert_eq!(last.revision, first.revision);
    assert_eq!(last.others.len(), 1);
    assert_eq!(Some(last.others[0].id), old.session);
    assert!(last.others[0].issued_at.is_none());
    let new = store.recovery_session(owner.id()).await.unwrap();
    let stale = EndSignIns::Others {
        revision: first.revision,
    };
    assert!(matches!(
        store.end_other_sessions(&owner, stale).await,
        Err(Error::Conflict(_))
    ));
    assert!(store.authenticate(&new).await.is_ok());
    sqlx::query("UPDATE sessions SET expires_at=now() WHERE session_id=$1")
        .bind(old.session)
        .execute(&store.pool)
        .await
        .unwrap();
    assert!(matches!(
        store.own_sessions(&old, None).await,
        Err(Error::Denied)
    ));
    let fresh = store.own_sessions(&owner, None).await.unwrap();
    assert_eq!(fresh.total_others, PAGE_SIZE + 1);
    let reviewed = EndSignIns::Others {
        revision: fresh.revision,
    };
    assert_eq!(
        store.end_other_sessions(&owner, reviewed).await.unwrap(),
        (PAGE_SIZE + 1) as u64
    );
    assert!(matches!(store.authenticate(&new).await, Err(Error::Denied)));
    assert_eq!(
        store.own_sessions(&owner, None).await.unwrap().total_others,
        0
    );
}
