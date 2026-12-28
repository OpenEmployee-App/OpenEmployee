use super::*;
use crate::{
    delivery::Delivery,
    entitlement::tests::{claims, issue, signer},
};
use reqwest::{Client, RequestBuilder};

struct DirectoryDesk {
    http: Client,
    endpoint: String,
    token: String,
    actor: Uuid,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for DirectoryDesk {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl DirectoryDesk {
    async fn open(pool: &PgPool) -> Self {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        core.bootstrap("Directory", "Recovery").await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        Delivery::install(pool).await.unwrap();
        let directory = Directory::open(pool.clone(), licenses).await.unwrap();
        let token = directory.rotate().await.unwrap();
        let actor = sqlx::query_scalar("SELECT actor_id FROM oe_scim_client WHERE singleton")
            .fetch_one(pool)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/api/v1/scim/v2", listener.local_addr().unwrap());
        let server =
            tokio::spawn(async move { axum::serve(listener, directory.routes()).await.unwrap() });
        Self {
            http: Client::builder().no_proxy().build().unwrap(),
            endpoint,
            token,
            actor,
            server,
        }
    }

    async fn create(&self, kind: &str, body: Value) -> (String, String) {
        let url = format!("{}/{kind}", self.endpoint);
        let result = self
            .http
            .post(&url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::CREATED);
        let record: Value = result.json().await.unwrap();
        (
            format!("{url}/{}", record["id"].as_str().unwrap()),
            record["meta"]["version"].as_str().unwrap().into(),
        )
    }

    async fn person(&self) -> (String, String) {
        self.create(
            "Users",
            json!({"schemas":[USER],"externalId":"private-user",
            "userName":"private-user@example.test","displayName":"Private Employee"}),
        )
        .await
    }

    fn edit(&self, url: &str, change: Value) -> RequestBuilder {
        self.http
            .patch(url)
            .bearer_auth(&self.token)
            .json(&json!({"schemas":[PATCH],"Operations":[change]}))
    }

    async fn read(&self, url: &str) -> Value {
        self.http
            .get(url)
            .bearer_auth(&self.token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }
}

async fn status(request: RequestBuilder, code: StatusCode) {
    let response = request.send().await.unwrap();
    assert_eq!(response.status(), code);
    if code.is_client_error() {
        let error: Value = response.json().await.unwrap();
        assert_eq!(error["status"], code.as_u16().to_string());
        assert!(!error.to_string().contains("private"));
    }
}

fn activation(enabled: bool) -> Value {
    json!({"op":"replace","path":"active","value":enabled})
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn conditional_directory_decisions_reach_both_receivers(pool: PgPool) {
    let f = DirectoryDesk::open(&pool).await;
    let before: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (user, first) = f.person().await;
    status(f.edit(&user, activation(false)), StatusCode::OK).await;
    let disabled = f.read(&user).await;
    assert_eq!(disabled["active"], false);
    status(
        f.edit(&user, activation(true)).header("If-Match", first),
        StatusCode::PRECONDITION_FAILED,
    )
    .await;
    status(
        f.edit(&user, activation(true)),
        StatusCode::PRECONDITION_REQUIRED,
    )
    .await;
    assert_eq!(f.read(&user).await, disabled);
    status(
        f.edit(&user, activation(true))
            .header("If-Match", disabled["meta"]["version"].as_str().unwrap()),
        StatusCode::OK,
    )
    .await;

    let (group, initial) = f
        .create(
            "Groups",
            json!({
                "schemas":["urn:ietf:params:scim:schemas:core:2.0:Group"],
                "externalId":"private-team","displayName":"Private group","members":[]
            }),
        )
        .await;
    let add = || {
        f.edit(
            &group,
            json!({"op":"add","path":"members","value":[{"value":disabled["id"]}]}),
        )
    };
    status(add(), StatusCode::PRECONDITION_REQUIRED).await;
    status(add().header("If-Match", &initial), StatusCode::OK).await;
    let populated = f.read(&group).await;
    assert_eq!(populated["members"][0]["value"], disabled["id"]);
    status(
        add().header("If-Match", &initial),
        StatusCode::PRECONDITION_FAILED,
    )
    .await;
    let delete = || f.http.delete(&group).bearer_auth(&f.token);
    status(
        delete().header("If-Match", &initial),
        StatusCode::PRECONDITION_FAILED,
    )
    .await;
    assert_eq!(f.read(&group).await, populated);
    status(
        delete().header("If-Match", populated["meta"]["version"].as_str().unwrap()),
        StatusCode::NO_CONTENT,
    )
    .await;

    let decisions = [
        "scim.employee_provisioned",
        "scim.employee_activation_changed",
        "scim.employee_version_rejected",
        "scim.employee_version_required",
        "scim.employee_activation_changed",
        "scim.group_created",
        "scim.group_version_required",
        "scim.group_changed",
        "scim.group_version_rejected",
        "scim.group_delete_version_rejected",
        "scim.group_deleted",
    ]
    .map(|event| (f.actor, event));
    let history: Vec<(Uuid, String, Value)> =
        sqlx::query_as("SELECT actor_id,event,detail FROM history WHERE seq>$1 ORDER BY seq")
            .bind(before)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(history.len(), decisions.len());
    for ((actor, event, detail), decision) in history.iter().zip(decisions) {
        assert_eq!((*actor, event.as_str()), decision);
        if event.contains("_version_") {
            assert_eq!(detail, &json!({}));
        }
    }
    crate::delivery::tests::check_directory_receipts(&pool, before, &decisions).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn directory_projection_failure_keeps_the_prior_state_and_decision_count(pool: PgPool) {
    let f = DirectoryDesk::open(&pool).await;
    let (user, current) = f.person().await;
    let initial = f.read(&user).await;
    let previous: i64 = sqlx::query_scalar("SELECT max(seq) FROM history")
        .fetch_one(&pool)
        .await
        .unwrap();
    let stale = || {
        f.edit(&user, activation(false))
            .header("If-Match", "\"private-stale\"")
    };
    status(
        f.http
            .patch(&user)
            .json(&json!({"schemas":[PATCH],"Operations":[activation(true)]})),
        StatusCode::UNAUTHORIZED,
    )
    .await;
    status(
        f.edit(&user, json!({"op":"remove","path":"active","value":true})),
        StatusCode::BAD_REQUEST,
    )
    .await;
    status(
        f.edit(
            &format!("{}/Users/{}", f.endpoint, Uuid::new_v4()),
            activation(true),
        ),
        StatusCode::NOT_FOUND,
    )
    .await;
    sqlx::query(
        "ALTER TABLE oe_audit_evidence ADD CONSTRAINT fail_directory_projection
         CHECK(event NOT IN ('scim.employee_version_rejected','scim.employee_activation_changed')) NOT VALID"
    ).execute(&pool).await.unwrap();
    status(stale(), StatusCode::SERVICE_UNAVAILABLE).await;
    status(
        f.edit(&user, activation(false))
            .header("If-Match", &current),
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    assert_eq!(f.read(&user).await, initial);
    assert!(sqlx::query_scalar::<_,bool>(
        "SELECT NOT EXISTS(SELECT FROM history WHERE seq>$1) AND NOT EXISTS(SELECT FROM oe_audit_evidence WHERE seq>$1)"
    ).bind(previous).fetch_one(&pool).await.unwrap());
    sqlx::query("ALTER TABLE oe_audit_evidence DROP CONSTRAINT fail_directory_projection")
        .execute(&pool)
        .await
        .unwrap();
    status(stale(), StatusCode::PRECONDITION_FAILED).await;
    status(
        f.edit(&user, activation(false)).header("If-Match", current),
        StatusCode::OK,
    )
    .await;
    assert_eq!(f.read(&user).await["active"], false);
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT h.event FROM history h JOIN oe_audit_evidence e USING(seq,actor_id,event,at)
         WHERE h.seq>$1 AND e.class='identity' ORDER BY h.seq",
    )
    .bind(previous)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [
            "scim.employee_version_rejected",
            "scim.employee_activation_changed"
        ]
    );
}
