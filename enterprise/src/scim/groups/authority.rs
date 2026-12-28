use super::*;
use crate::{
    entitlement::tests::{claims, issue, signer},
    licenses::Licenses,
};
use axum::{http::header, response::IntoResponse};
use sqlx::PgPool;

async fn fixture(pool: &PgPool) -> (Directory, HeaderMap, Uuid) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    core.bootstrap("Directory fixture", "Recovery")
        .await
        .unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&issuer, &claims(org, Utc::now())))
        .await
        .unwrap();
    let site = Directory::open(pool.clone(), licenses).await.unwrap();
    let headers = auth(site.rotate().await.unwrap());
    let id = sqlx::query_scalar(
        "INSERT INTO oe_scim_groups(id,external_id,display_name)
         VALUES(gen_random_uuid(),'shipping','Shipping') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (site, headers, id)
}

fn auth(token: String) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );
    headers
}

async fn patch(site: &Directory, headers: &HeaderMap, id: Uuid) -> Result<Response, ScimError> {
    change(
        State(site.clone()),
        Path(id),
        headers.clone(),
        Json(Patch {
            schemas: vec![PATCH.into()],
            operations: vec![Change {
                op: "replace".into(),
                path: "displayName".into(),
                value: Some(json!("Dispatch")),
            }],
        }),
    )
    .await
}

async fn refused(site: &Directory, headers: &HeaderMap, id: Uuid) {
    let list = list(State(site.clone()), headers.clone(), Query(Page::default())).await;
    assert_eq!(list.unwrap_err().0, StatusCode::UNAUTHORIZED);
    for target in [id, Uuid::new_v4()] {
        let read = get_one(State(site.clone()), Path(target), headers.clone()).await;
        assert_eq!(read.unwrap_err().0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            patch(site, headers, target).await.unwrap_err().0,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_directory_requires_its_current_provisioning_actor(pool: PgPool) {
    let (site, headers, id) = fixture(&pool).await;
    let actor: Uuid = sqlx::query_scalar("SELECT actor_id FROM oe_scim_client WHERE singleton")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE oe_scim_client SET actor_id=(SELECT id FROM principals WHERE kind='admin' LIMIT 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    refused(&site, &headers, id).await;
    assert!(site.rotate().await.is_err());
    sqlx::query("UPDATE oe_scim_client SET actor_id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    refused(&site, &headers, id).await;
    assert!(site.rotate().await.is_err());
    sqlx::query("UPDATE principals SET enabled=true WHERE id=$1")
        .bind(actor)
        .execute(&pool)
        .await
        .unwrap();
    let view = get_one(State(site.clone()), Path(id), headers.clone())
        .await
        .unwrap_or_else(IntoResponse::into_response);
    assert_eq!(view.status(), StatusCode::OK);
    let original = view.headers()[header::ETAG].clone();
    sqlx::query("DELETE FROM oe_scim_client")
        .execute(&pool)
        .await
        .unwrap();
    refused(&site, &headers, id).await;
    let current = auth(site.rotate().await.unwrap());
    refused(&site, &headers, id).await;
    let restored = get_one(State(site.clone()), Path(id), current.clone())
        .await
        .unwrap_or_else(IntoResponse::into_response);
    assert_eq!(restored.status(), StatusCode::OK);
    assert_ne!(restored.headers()[header::ETAG], original);
    let mut stale = current.clone();
    stale.insert(header::IF_MATCH, original);
    assert_eq!(
        patch(&site, &stale, id).await.unwrap_err().0,
        StatusCode::PRECONDITION_FAILED
    );
    let name: String = sqlx::query_scalar("SELECT display_name FROM oe_scim_groups WHERE id=$1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Shipping");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn roster_reads_keep_their_authority_until_the_snapshot_is_complete(pool: PgPool) {
    let (site, headers, id) = fixture(&pool).await;
    let mut gate = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE oe_scim_groups IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *gate)
        .await
        .unwrap();
    let release = async {
        // Observe both handlers after authentication but before they read
        // the group. A rotation cannot finish in the middle of either read.
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let waiting: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM pg_locks WHERE NOT granted
                     AND relation='oe_scim_groups'::regclass AND pg_backend_pid()=ANY(pg_blocking_pids(pid))",
                ).fetch_one(&mut *gate).await.unwrap();
                if waiting == 2 { break; }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        }).await.expect("both roster reads must reach the table gate");
        for query in [
            "SELECT actor_id FROM oe_scim_client WHERE singleton FOR UPDATE NOWAIT",
            "SELECT id FROM principals WHERE id=(SELECT actor_id FROM oe_scim_client) FOR UPDATE NOWAIT",
        ] {
            let mut probe = pool.begin().await.unwrap();
            let err = sqlx::query(query).execute(&mut *probe).await.unwrap_err();
            assert_eq!(
                err.as_database_error().unwrap().code().as_deref(),
                Some("55P03")
            );
            probe.rollback().await.unwrap();
        }
        gate.commit().await.unwrap();
    };
    let (detail, listing, ()) = tokio::join!(
        get_one(State(site.clone()), Path(id), headers.clone()),
        list(State(site.clone()), headers.clone(), Query(Page::default())),
        release
    );
    let detail = detail.unwrap_or_else(IntoResponse::into_response);
    let listing = listing.unwrap_or_else(IntoResponse::into_response);
    assert_eq!(
        (detail.status(), listing.status()),
        (StatusCode::OK, StatusCode::OK)
    );
    let tag = detail.headers()[header::ETAG].clone();
    let content = axum::body::to_bytes(listing.into_body(), 8192)
        .await
        .unwrap();
    let view: Value = serde_json::from_slice(&content).unwrap();
    assert_eq!(
        view["Resources"][0]["meta"]["version"],
        tag.to_str().unwrap()
    );
    let mut replacement = auth(site.rotate().await.unwrap());
    refused(&site, &headers, id).await;
    replacement.insert(header::IF_MATCH, tag);
    assert_eq!(
        patch(&site, &replacement, id)
            .await
            .unwrap_or_else(IntoResponse::into_response)
            .status(),
        StatusCode::OK
    );
}
