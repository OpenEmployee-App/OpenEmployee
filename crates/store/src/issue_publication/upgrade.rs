use super::*;
use sqlx::migrate::Migrator;

async fn migrate_before(pool: &sqlx::PgPool, publication: &str) {
    let boundary = crate::MIGRATOR
        .iter()
        .find(|m| m.description == publication)
        .expect("missing issue publication migration");
    Migrator {
        migrations: crate::MIGRATOR
            .iter()
            .take_while(|m| m.version < boundary.version)
            .cloned()
            .collect::<Vec<_>>()
            .into(),
        ..Migrator::DEFAULT
    }
    .run(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn jira_upgrades_preserve_rows_and_keep_providers_separate(pool: sqlx::PgPool) {
    migrate_before(&pool, "jira cloud issue publication").await;
    let store = Store { pool: pool.clone() };
    let f = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&f.admin_token).await.unwrap();
    let seat = f.seats[0];
    let connection = async |provider: &str| {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO connections(id,label,provider,endpoint)
            VALUES(gen_random_uuid(),'Fixture',$1,'https://example.invalid') RETURNING id",
        )
        .bind(provider)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    for (provider, number, id) in [
        ("github.issues", "7", "1144".into()),
        ("linear", "OPS-77", Uuid::new_v4().to_string()),
    ] {
        let task = crate::tests::prior_task(&pool, &admin, seat, provider)
            .await
            .id;
        let proposal = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
            VALUES($1,$2,1,1,'reviewed','{}','verified')",
        )
        .bind(proposal)
        .bind(task)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO issue_publications(proposal_id,task_id,seat_id,requested_by,connection_id,provider,issue_number,issue_id)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8)").bind(proposal).bind(task).bind(seat).bind(admin.id())
            .bind(connection(provider).await).bind(provider).bind(number).bind(id).execute(&pool).await.unwrap();
    }
    let snapshot = async || {
        sqlx::query_scalar::<_, Value>(
            "SELECT jsonb_agg(to_jsonb(p) ORDER BY provider) FROM issue_publications p",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = snapshot().await;
    assert_eq!(before.as_array().unwrap().len(), 2);
    migrate_before(&pool, "jira dc issue publication").await;
    assert_eq!(snapshot().await, before);
    let cloud = connection("jira.cloud").await;
    let dc = connection("jira.data_center").await;
    let set = async |provider: &str, connection: Uuid, number: &str, id: &str| {
        sqlx::query("UPDATE issue_publications SET provider=$1,connection_id=$2,issue_number=$3,issue_id=$4 WHERE provider='linear'")
            .bind(provider).bind(connection).bind(number).bind(id).execute(&pool).await
    };
    assert!(set("jira.data_center", dc, "OPS-77", "123").await.is_err());
    assert!(set("jira.cloud", dc, "OPS-77", "123").await.is_err());
    for (key, id) in [
        ("OPS-07", "123"),
        ("OPS-77", "0123"),
        ("OPS-77", "abc"),
        ("77", "123"),
    ] {
        assert!(set("jira.cloud", cloud, key, id).await.is_err());
    }
    assert_eq!(
        set("jira.cloud", cloud, "OPS-77", "123")
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    let before_dc = snapshot().await;
    Store::from_pool(pool.clone()).await.unwrap();
    assert_eq!(snapshot().await, before_dc);
    let rebind = async |connection: Uuid, key: &str, id: &str| {
        sqlx::query("UPDATE issue_publications SET provider='jira.data_center',connection_id=$1,issue_number=$2,issue_id=$3 WHERE provider='jira.cloud'")
            .bind(connection).bind(key).bind(id).execute(&pool).await
    };
    assert!(rebind(cloud, "OPS-77", "123").await.is_err());
    assert!(rebind(dc, "OPS-77", "0123").await.is_err());
    assert!(rebind(dc, "11", "123").await.is_err());
    assert_eq!(
        rebind(dc, "OPS-77", "123").await.unwrap().rows_affected(),
        1
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "requires disposable PostgreSQL"]
async fn linear_upgrade_preserves_old_github_rows_and_checks_each_provider(pool: sqlx::PgPool) {
    migrate_before(&pool, "linear issue publication").await;
    let store = Store { pool: pool.clone() };
    let f = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&f.admin_token).await.unwrap();
    let seat = f.seats[0];
    let task = crate::tests::prior_task(&pool, &admin, seat, "Legacy publication")
        .await
        .id;
    let connection = async |provider: &str| {
        sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO connections(id,label,provider,endpoint)
         VALUES(gen_random_uuid(),'Fixture',$1,'https://example.invalid') RETURNING id",
        )
        .bind(provider)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let github = connection("github.issues").await;
    let linear = connection("linear").await;
    let proposal = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO proposals(id,task_id,revision,policy_revision,digest,effect,state)
        VALUES($1,$2,1,1,'reviewed','{}','verified')",
    )
    .bind(proposal)
    .bind(task)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO issue_publications(proposal_id,task_id,seat_id,requested_by,connection_id,issue_number,issue_id)
        VALUES($1,$2,$3,$4,$5,'7','1144')").bind(proposal).bind(task).bind(seat).bind(admin.id())
        .bind(github).execute(&pool).await.unwrap();
    let previous: Value = sqlx::query_scalar("SELECT to_jsonb(p) FROM issue_publications p")
        .fetch_one(&pool)
        .await
        .unwrap();
    Store::from_pool(pool.clone()).await.unwrap();
    let row: Value = sqlx::query_scalar("SELECT to_jsonb(p) FROM issue_publications p")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row["provider"], "github.issues");
    let mut original = row;
    original.as_object_mut().unwrap().remove("provider");
    assert_eq!(original, previous);
    let set = async |provider: &str, connection: Uuid, number: &str, id: &str| {
        sqlx::query("UPDATE issue_publications SET provider=$1,connection_id=$2,issue_number=$3,issue_id=$4")
            .bind(provider).bind(connection).bind(number).bind(id).execute(&pool).await
    };
    let id = Uuid::new_v4().to_string();
    assert!(set("github.issues", github, "OPS-7", &id).await.is_err());
    assert!(set("linear", github, "OPS-7", &id).await.is_err());
    assert!(set("linear", linear, "7", "1144").await.is_err());
    assert!(set("linear", linear, "OPS-07", &id).await.is_err());
    set("linear", linear, "OPS-7", &id).await.unwrap();
}
