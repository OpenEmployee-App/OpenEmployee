//! Generate the same personal bot package as the CLI, entirely in memory.
use super::{digest, messaging_endpoint, package};
use crate::api::ApiError;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::chat_setup) struct Request {
    pub connection: Uuid,
    origin: String,
    app_id: Uuid,
    app_version: String,
    developer_name: String,
    website_url: String,
    privacy_url: String,
    terms_url: String,
}

impl Request {
    pub(in crate::chat_setup) fn build(self, tenant: Uuid, bot: Uuid) -> Result<Value, ApiError> {
        let endpoint = messaging_endpoint(&self.origin, self.connection).map_err(|_| {
            ApiError::BadInput("Use the public HTTPS API origin without a path, query or fragment.")
        })?;
        let app = package::App {
            id: self.app_id,
            bot_id: bot,
            version: self.app_version,
            developer: package::Developer {
                name: self.developer_name,
                website_url: self.website_url,
                privacy_url: self.privacy_url,
                terms_of_use_url: self.terms_url,
            },
        };
        let (manifest, bytes) = app.bundle().map_err(|_| {
            ApiError::BadInput(
                "Check the Teams app ID, numeric version, publisher name and public HTTPS links.",
            )
        })?;
        Ok(json!({
            "connection": self.connection, "tenant_id": tenant, "bot_id": bot,
            "app_id": app.id, "version": app.version, "messaging_endpoint": endpoint.as_str(),
            "manifest": manifest, "sha256": digest(&bytes), "zip_base64": STANDARD.encode(bytes)
        }))
    }
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;
    use crate::chat_setup::{api::routes_with_client, teams};
    use openemployee_store::Store;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn admin_download_matches_cli_and_requires_an_active_teams_binding(pool: sqlx::PgPool) {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store.bootstrap("Company", "Admin").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let employee = store.add_employee(&admin, "Employee").await.unwrap();
        let employee = store.employee_session(&admin, employee.id).await.unwrap();
        let dir = teams::tests::Temp::new();
        let args = teams::tests::sample(&dir.0);
        let (connection, bot, tenant) = (args.connection, args.bot_id, Uuid::new_v4());
        let path = args.output.clone();
        let request = json!({
            "connection":connection, "origin":args.origin, "app_id":args.app_id,
            "app_version":args.app_version, "developer_name":args.developer.name,
            "website_url":args.developer.website_url, "privacy_url":args.developer.privacy_url,
            "terms_url":args.developer.terms_of_use_url
        });
        let cli = teams::generate(args).unwrap();
        let router = routes_with_client(None).with_state(store);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!(
            "http://{}/api/v1/chat-setup/teams",
            listener.local_addr().unwrap()
        );
        let url = format!("{base}/package");
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let post = |who: &str, body: &Value| http.post(&url).bearer_auth(who).json(body).send();
        assert_eq!(post(&token, &request).await.unwrap().status(), 404);
        let spec = json!({"id":connection, "label":"People", "tenant_id":tenant, "bot_id":bot,
            "service_url":"https://smba.trafficmanager.net/amer/", "team_id":null});
        let preview = |who: &str| {
            http.post(format!("{base}/preview"))
                .bearer_auth(who)
                .json(&spec)
                .send()
        };
        assert_eq!(preview(&employee).await.unwrap().status(), 403);
        let review: Value = preview(&token).await.unwrap().json().await.unwrap();
        assert_eq!(review["review"]["plan"], spec);
        let save = |who: &str, body: &Value| http.post(&base).bearer_auth(who).json(body).send();
        let confirmed = json!({"plan":spec,"digest":review["digest"]});
        let status = |who: &str| {
            http.get(format!("{base}/{connection}"))
                .bearer_auth(who)
                .send()
        };
        assert_eq!(status(&token).await.unwrap().status(), 404);
        let mut stale = confirmed.clone();
        stale["plan"]["tenant_id"] = json!(Uuid::new_v4());
        assert_eq!(save(&token, &stale).await.unwrap().status(), 409);
        assert_eq!(save(&employee, &confirmed).await.unwrap().status(), 403);
        assert_eq!(post(&token, &request).await.unwrap().status(), 404);
        let saved: Value = save(&token, &confirmed)
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(saved, json!({"connection":connection}));
        assert_eq!(status(&employee).await.unwrap().status(), 403);
        let receipt = status(&token).await.unwrap();
        assert_eq!(receipt.headers()["cache-control"], "private, no-store");
        assert_eq!(
            receipt.json::<Value>().await.unwrap(),
            json!({"connection": connection, "digest": review["digest"]})
        );
        assert_eq!(post(&employee, &request).await.unwrap().status(), 403);
        let mut changed = request.clone();
        changed["bot_id"] = json!(Uuid::new_v4());
        assert_eq!(post(&token, &changed).await.unwrap().status(), 422);
        let mut invalid = request.clone();
        invalid["origin"] = json!("https://example.org/unexpected");
        assert_eq!(post(&token, &invalid).await.unwrap().status(), 400);
        let response = post(&token, &request).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        let result: Value = response.json().await.unwrap();
        for key in [
            "app_id",
            "bot_id",
            "version",
            "sha256",
            "messaging_endpoint",
        ] {
            assert_eq!(result[key], cli[key]);
        }
        assert_eq!(result["tenant_id"], tenant.to_string());
        let bytes = STANDARD
            .decode(result["zip_base64"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, std::fs::read(path).unwrap());
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let actual: Value =
            serde_json::from_reader(archive.by_name("manifest.json").unwrap()).unwrap();
        assert_eq!(result["manifest"], actual);
        sqlx::query("UPDATE teams_ingress SET service_url='https://smba.trafficmanager.net/emea/' WHERE connection_id=$1")
            .bind(connection).execute(&pool).await.unwrap();
        let changed = status(&token).await.unwrap().json::<Value>().await.unwrap();
        assert_ne!(changed["digest"], review["digest"]);
        assert_eq!(save(&token, &confirmed).await.unwrap().status(), 409);
        let registrations: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM history WHERE event='teams.receiver_registered'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(registrations, 1);
        sqlx::query("UPDATE connections SET enabled=false WHERE id=$1")
            .bind(connection)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(post(&token, &request).await.unwrap().status(), 404);
        assert_eq!(status(&token).await.unwrap().status(), 404);
        server.abort();
    }
}
