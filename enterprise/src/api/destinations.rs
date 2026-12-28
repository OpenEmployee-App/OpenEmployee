use super::{Official, admin, error};
use crate::delivery::Delivery;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

pub(super) fn routes() -> Router<Official> {
    Router::new().route("/api/v1/enterprise/audit/destinations", get(inspect))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    destination: Option<Uuid>,
    after: Option<Uuid>,
}

#[derive(FromRow, Serialize)]
struct Label {
    id: Uuid,
    format: String,
    enabled: bool,
}

async fn inspect(
    State(site): State<Official>,
    headers: HeaderMap,
    Query(selection): Query<Selection>,
) -> Result<impl axum::response::IntoResponse, StatusCode> {
    let actor = admin(&site.core, &headers).await?;
    let db = |_: sqlx::Error| StatusCode::SERVICE_UNAVAILABLE;
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    // Only scan history for the one destination the administrator selected.
    let report = if let Some(id) = selection.destination {
        if selection.after.is_some() {
            return Err(StatusCode::BAD_REQUEST);
        }
        let health = Delivery::snapshot(&mut tx, id)
            .await
            .map_err(db)?
            .ok_or(StatusCode::NOT_FOUND)?;
        json!({ "health": health })
    } else {
        let mut items = sqlx::query_as::<_, Label>(
            "SELECT id,format,enabled FROM oe_audit_destinations
             WHERE $1::uuid IS NULL OR id>$1 ORDER BY id LIMIT 21",
        )
        .bind(selection.after)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        let next = (items.len() > 20).then(|| items[19].id);
        items.truncate(20);
        json!({ "items": items, "next_after": next })
    };
    let logged = sqlx::query(
        "INSERT INTO history(actor_id,event,detail)
         SELECT id,'admin.audit_delivery_inspected',$2 FROM principals
         WHERE id=$1 AND enabled AND kind='admin'",
    )
    .bind(actor.id())
    .bind(json!({"destination":selection.destination,"after":selection.after}))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    if logged.rows_affected() != 1 {
        return Err(StatusCode::FORBIDDEN);
    }
    site.licenses.require_in(&mut tx).await.map_err(error)?;
    tx.commit().await.map_err(db)?;
    // A long history scan can outlast the original sign-in.
    admin(&site.core, &headers).await?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(report)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entitlement::tests::{claims, issue, signer},
        licenses::Licenses,
    };
    use chrono::Utc;
    use openemployee_store::Store;
    use serde_json::Value;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn only_an_active_admin_can_inspect_one_receiver_at_a_time(pool: sqlx::PgPool) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let token = core.bootstrap("Test company", "Local owner").await.unwrap();
        let owner = core.authenticate(&token).await.unwrap();
        let person = core.add_employee(&owner, "Teammate").await.unwrap();
        let viewer = core.employee_session(&owner, person.id).await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        Delivery::install(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO oe_audit_destinations(id,endpoint,format,first_seq,secret)
             SELECT gen_random_uuid(),'https://receiver.invalid', 'splunk_hec',1,'private'
             FROM generate_series(1,21)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let app = routes().with_state(Official {
            core,
            licenses: licenses.clone(),
        });
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!(
            "http://{}/api/v1/enterprise/audit/destinations",
            tcp.local_addr().unwrap()
        );
        let server = tokio::spawn(async move { axum::serve(tcp, app).await.unwrap() });
        let client = reqwest::Client::new();
        let read = |caller: &str, query: &str| {
            client
                .get(format!("{address}{query}"))
                .bearer_auth(caller)
                .send()
        };
        assert_eq!(
            read(&token, "").await.unwrap().status(),
            StatusCode::PAYMENT_REQUIRED
        );
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        assert_eq!(
            read(&viewer, "").await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let response = read(&token, "").await.unwrap();
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let list: Value = response.json().await.unwrap();
        let labels = list["items"].as_array().unwrap();
        assert_eq!(labels.len(), 20);
        assert!(
            labels
                .iter()
                .all(|item| item.as_object().unwrap().len() == 3)
        );
        let after = list["next_after"].as_str().unwrap();
        let last: Value = read(&token, &format!("?after={after}"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(last["items"].as_array().unwrap().len(), 1);
        assert!(last["next_after"].is_null());
        let id = last["items"][0]["id"].as_str().unwrap();
        assert!(id > after);
        let target = format!("?destination={id}");
        let report: Value = read(&token, &target).await.unwrap().json().await.unwrap();
        let health = &report["health"];
        assert_eq!(health["id"], id);
        assert_eq!(health["format"], "splunk_hec");
        assert_eq!(health["gaps"], 0);
        assert!(health["backlog"].as_i64().unwrap() > 0);
        for forbidden in ["endpoint", "receiver.invalid", "secret", "private"] {
            assert!(!report.to_string().contains(forbidden));
        }
        assert_eq!(
            read(&viewer, &target).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            read(&token, &format!("{target}&after={after}"))
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            read(&token, &format!("?destination={}", Uuid::new_v4()))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let logged: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE event='admin.audit_delivery_inspected' AND actor_id=$1",
        ).bind(owner.id()).fetch_one(&pool).await.unwrap();
        assert_eq!(logged, 3);
        server.abort();
    }
}
