use super::*;
use crate::local_access::{GroupUpdate, RoleUpdate};
use uuid::Uuid;

fn row<'a>(report: &'a Value, permission: &str) -> &'a Value {
    report["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["permission"] == permission)
        .unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn explains_each_live_grant_and_removes_withdrawn_paths(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let id = store.add_employee(&admin, "Analyst").await.unwrap().id;
    let other = store
        .add_employee(&admin, "Private colleague")
        .await
        .unwrap()
        .id;
    let token = store.employee_session(&admin, id).await.unwrap();
    let user = store.authenticate(&token).await.unwrap();
    let role = Uuid::new_v4();
    let group = Uuid::new_v4();
    let membership = |expected_revision, enabled| GroupUpdate {
        expected_revision,
        enabled,
        label: "Coordinators".into(),
        members: [id, other].into(),
        requester_seats: Default::default(),
    };
    store
        .set_local_group(&admin, group, membership(0, true))
        .await
        .unwrap();
    let grant = |label: &str, person, via_group| RoleUpdate {
        expected_revision: 0,
        enabled: true,
        label: label.into(),
        permissions: [Permission::CreateTeams, Permission::ViewUsage].into(),
        people: [person].into(),
        groups: if via_group {
            [group].into()
        } else {
            Default::default()
        },
        expires_at: Some(Utc::now() + chrono::Duration::days(2)),
    };
    store
        .set_local_role(&admin, role, grant("Operations", id, true))
        .await
        .unwrap();
    store
        .set_local_role(&admin, Uuid::new_v4(), grant("Hidden role", other, false))
        .await
        .unwrap();
    let report = store.personal_access(&user).await.unwrap();
    let teams = row(&report, "create_teams");
    assert_eq!(teams["granted"], true);
    assert_eq!(teams["source_count"], 2);
    assert_eq!(teams["sources"][0]["role"], "Operations");
    assert!(teams["sources"][0]["group"].is_null());
    assert_eq!(teams["sources"][1]["group"], "Coordinators");
    assert!(teams["sources"][1]["expires_at"].is_string());
    assert_eq!(row(&report, "create_employees")["granted"], false);
    let wire = report.to_string();
    for field in [
        "Hidden role",
        "Private colleague",
        &other.to_string(),
        &role.to_string(),
        &token,
    ] {
        assert!(!wire.contains(field));
    }
    store
        .set_local_group(&admin, group, membership(1, false))
        .await
        .unwrap();
    let report = store.personal_access(&user).await.unwrap();
    assert_eq!(row(&report, "create_teams")["source_count"], 1);
    assert!(!report.to_string().contains("Coordinators"));
    store.add_team(&user, "Still permitted").await.unwrap();
    sqlx::query("UPDATE local_roles SET expires_at=now() WHERE id=$1")
        .bind(role)
        .execute(store.postgres())
        .await
        .unwrap();
    let report = store.personal_access(&user).await.unwrap();
    assert_eq!(row(&report, "create_teams")["granted"], false);
    assert!(!report.to_string().contains("Operations"));
    assert!(matches!(
        store.add_team(&user, "Denied").await,
        Err(Error::Denied)
    ));
    assert!(matches!(
        store.personal_access(&Human::internal(id)).await,
        Err(Error::Denied)
    ));
    sqlx::query("UPDATE sessions SET revoked_at=now() WHERE principal_id=$1")
        .bind(id)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(matches!(
        store.personal_access(&user).await,
        Err(Error::Denied)
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn separates_policy_restrictions_and_independent_proof_from_local_permissions(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Company", "Owner").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let id = store.add_employee(&admin, "Private name").await.unwrap().id;
    let token = store.employee_session(&admin, id).await.unwrap();
    let user = store.authenticate(&token).await.unwrap();
    for i in 0..7 {
        let grant = RoleUpdate {
            expected_revision: 0,
            enabled: true,
            label: format!("Role {i}"),
            permissions: [Permission::ExportQueries, Permission::ReadQueryContent].into(),
            people: [id].into(),
            groups: Default::default(),
            expires_at: None,
        };
        store
            .set_local_role(&admin, Uuid::new_v4(), grant)
            .await
            .unwrap();
    }
    let report = store.personal_access(&user).await.unwrap();
    let export = row(&report, "export_queries");
    assert_eq!(export["granted"], true);
    assert_eq!(
        export["blocked_by"],
        json!(["requires_query_history", "export_disabled"])
    );
    assert_eq!(export["sources"].as_array().unwrap().len(), 5);
    assert_eq!(export["source_count"], 7);
    assert_eq!(report["independently_verified"], false);
    let owner = store.personal_access(&admin).await.unwrap();
    assert_eq!(owner["admin"], true);
    assert_eq!(owner["independently_verified"], false);
    assert!(!owner.to_string().contains("Private name"));
    assert_eq!(
        row(&owner, "read_query_content")["blocked_by"],
        json!(["operator_content_disabled"])
    );
    assert_eq!(
        row(&owner, "export_queries")["blocked_by"],
        json!(["export_disabled"])
    );
    let mut policy = store.history_policy(&admin).await.unwrap();
    policy.allow_export = true;
    store.set_history_policy(&admin, policy).await.unwrap();
    let updated = store.personal_access(&user).await.unwrap();
    assert_eq!(
        row(&updated, "export_queries")["blocked_by"],
        json!(["requires_query_history"])
    );
    assert!(matches!(
        store
            .query_history_report(&user, Default::default(), true)
            .await,
        Err(Error::Denied)
    ));
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(id)
        .execute(store.postgres())
        .await
        .unwrap();
    let verified = store.personal_access(&user).await.unwrap();
    assert_eq!(verified["independently_verified"], true);
    assert_eq!(verified["permissions"], updated["permissions"]);
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(id)
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(matches!(
        store.personal_access(&user).await,
        Err(Error::Denied)
    ));
}
