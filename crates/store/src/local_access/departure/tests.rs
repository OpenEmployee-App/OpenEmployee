use super::*;

async fn login(store: &Store, admin: &Human, id: Uuid) -> Human {
    store
        .authenticate(&store.employee_session(admin, id).await.unwrap())
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn administrator_expiry_during_departure_rolls_back_the_closure(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let person = store.add_employee(&admin, "Morgan").await.unwrap().id;
    let token = store.employee_session(&admin, person).await.unwrap();
    let revision =
        sqlx::query_scalar("SELECT revision FROM local_employee_accounts WHERE principal_id=$1")
            .bind(person)
            .fetch_one(&pool)
            .await
            .unwrap();
    let input = EmployeeDeparture {
        expected_revision: revision,
        confirm_name: "Morgan".into(),
    };
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM principals WHERE id=$1 FOR SHARE")
        .bind(person)
        .execute(&mut *gate)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE sessions SET expires_at=clock_timestamp()+interval '2 seconds' WHERE session_id=$1",
    )
    .bind(admin.session)
    .execute(&pool)
    .await
    .unwrap();
    let release = async {
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE NOT granted
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        sqlx::query("SELECT pg_sleep_until(expires_at) FROM sessions WHERE session_id=$1")
            .bind(admin.session)
            .execute(&mut *gate)
            .await
            .unwrap();
        gate.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(store.close_local_employee(&admin, person, input), release);
    assert!(matches!(result, Err(Error::Denied)));
    assert_eq!(store.authenticate(&token).await.unwrap().id(), person);
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT closed_at IS NULL AND revision=$2
        AND NOT EXISTS(SELECT FROM history WHERE event='employee.closed')
        FROM local_employee_accounts WHERE principal_id=$1"
        )
        .bind(person)
        .bind(revision)
        .fetch_one(&pool)
        .await
        .unwrap()
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn returning_employee_needs_fresh_appointments_and_group_access(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let team: Uuid = sqlx::query_scalar("SELECT team_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(&pool)
        .await
        .unwrap();
    let person = store.add_employee(&admin, "Casey").await.unwrap().id;
    let peer = store.add_employee(&admin, "Taylor").await.unwrap().id;
    let original = login(&store, &admin, person).await;
    let colleague = login(&store, &admin, peer).await;
    let group = Uuid::new_v4();
    let role = Uuid::new_v4();
    let membership = |expected_revision| GroupUpdate {
        expected_revision,
        label: "Finance".into(),
        enabled: true,
        members: [person, peer].into(),
        requester_seats: [seat].into(),
    };
    let privilege = |expected_revision| RoleUpdate {
        expected_revision,
        label: "Team setup".into(),
        enabled: true,
        people: [person, peer].into(),
        groups: Default::default(),
        permissions: [Permission::CreateTeams].into(),
        expires_at: None,
    };
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    store
        .set_local_group(&admin, group, membership(0))
        .await
        .unwrap();
    store
        .set_local_role(&admin, role, privilege(0))
        .await
        .unwrap();
    store.add_team(&original, "Opening shift").await.unwrap();
    store
        .set_directory_visibility(&original, seat, false)
        .await
        .unwrap();
    let task = store
        .submit(&original, seat, "Confirm an invoice", json!({}), "initial")
        .await
        .unwrap();
    let commitment = store
        .create_commitment(
            &admin,
            task.id,
            "Confirm the reference",
            Utc::now() + chrono::Duration::hours(4),
        )
        .await
        .unwrap();

    for enabled in [false, true] {
        sqlx::query("UPDATE principals SET enabled=$2 WHERE id=$1")
            .bind(person)
            .bind(enabled)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert!(store.local_access(&original).await.is_err());
    let fresh = login(&store, &admin, person).await;
    assert!(matches!(
        store.add_team(&fresh, "Unexpected team").await,
        Err(Error::Denied)
    ));
    assert!(
        store
            .set_directory_visibility(&fresh, seat, true)
            .await
            .is_err()
    );
    assert!(
        store
            .submit(&fresh, seat, "Old group", json!({}), "old")
            .await
            .is_err()
    );
    assert!(matches!(
        store.set_local_group(&admin, group, membership(1)).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.set_local_role(&admin, role, privilege(1)).await,
        Err(Error::Conflict(_))
    ));
    store.add_team(&colleague, "Other shift").await.unwrap();
    store
        .submit(&colleague, seat, "Other request", json!({}), "other")
        .await
        .unwrap();
    let replacement = store.add_employee(&admin, "Casey").await.unwrap().id;
    let same_name = login(&store, &admin, replacement).await;
    assert!(store.detail(&same_name, task.id).await.is_err());
    let requester: Uuid = sqlx::query_scalar("SELECT requester_id FROM tasks WHERE id=$1")
        .bind(task.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(requester, person);
    assert_eq!(
        store.commitments(&admin).await.unwrap()[0].id,
        commitment.id
    );
    assert_eq!(
        store
            .set_local_group(&admin, group, membership(2))
            .await
            .unwrap(),
        3
    );
    store
        .submit(&fresh, seat, "Authorized again", json!({}), "new")
        .await
        .unwrap();
    assert!(
        store
            .add_team(&fresh, "Needs a separate role")
            .await
            .is_err()
    );
    assert_eq!(
        store
            .set_local_role(&admin, role, privilege(2))
            .await
            .unwrap(),
        3
    );
    store.add_team(&fresh, "New shift").await.unwrap();
    store
        .add_membership(&admin, person, team, "owner")
        .await
        .unwrap();
    store
        .set_directory_visibility(&fresh, seat, true)
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn schema_139_keeps_only_appointments_confirmed_after_the_recorded_departure(
    pool: sqlx::PgPool,
) {
    use sqlx::migrate::Migrator;
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .filter(|m| m.version < 140)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(&pool)
    .await
    .unwrap();
    let store = Store { pool: pool.clone() };
    let token = store
        .bootstrap("Operations", "Recovery admin")
        .await
        .unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let legacy = store.add_employee(&admin, "Former owner").await.unwrap().id;
    let renewed = store
        .add_employee(&admin, "Reappointed owner")
        .await
        .unwrap()
        .id;
    let closed = store
        .add_employee(&admin, "Inactive owner")
        .await
        .unwrap()
        .id;
    let team = store.add_team(&admin, "Purchasing").await.unwrap().id;
    let old_group = Uuid::new_v4();
    let new_group = Uuid::new_v4();
    let group = |members| GroupUpdate {
        expected_revision: 0,
        label: "Purchasing".into(),
        enabled: true,
        members,
        requester_seats: Default::default(),
    };
    store
        .set_local_group(&admin, old_group, group([legacy, renewed, closed].into()))
        .await
        .unwrap();
    for id in [legacy, renewed, closed] {
        store
            .add_membership(&admin, id, team, "owner")
            .await
            .unwrap();
        sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        if id != closed {
            sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'scim.employee_activation_changed',$2)")
                .bind(admin.id()).bind(json!({"id":id, "active":false})).execute(&pool).await.unwrap();
            sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
        }
    }
    store
        .add_membership(&admin, renewed, team, "reviewer")
        .await
        .unwrap();
    store
        .set_local_group(&admin, new_group, group([renewed].into()))
        .await
        .unwrap();
    crate::MIGRATOR.run(&pool).await.unwrap();
    let rows: Vec<(Uuid, String)> = sqlx::query_as("SELECT principal_id,role FROM memberships")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(rows, [(renewed, "reviewer".to_string())]);
    let groups: Vec<(Uuid, Uuid)> =
        sqlx::query_as("SELECT group_id,principal_id FROM local_group_members")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(groups, [(new_group, renewed)]);
    assert!(store.employee_session(&admin, closed).await.is_err());
    assert!(store.add_team(&admin, "Restored operations").await.is_ok());
}
