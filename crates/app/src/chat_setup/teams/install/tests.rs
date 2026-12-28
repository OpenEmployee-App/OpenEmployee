use super::super::{
    generate,
    tests::{Temp, sample},
};
use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    extract::Query,
    http::{HeaderMap, Method, Uri},
    response::IntoResponse,
};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
};

const TENANT: Uuid = Uuid::from_u128(4);
const CATALOG: Uuid = Uuid::from_u128(5);
const USER: Uuid = Uuid::from_u128(6);
const MANIFEST: Uuid = Uuid::from_u128(2);
const BOT: Uuid = Uuid::from_u128(3);

struct State {
    tenant: Uuid,
    member: Value,
    catalog: Value,
    before: Value,
    after: Value,
    reply: StatusCode,
    posts: usize,
    gets: usize,
    marker: PathBuf,
}

impl State {
    fn new(marker: PathBuf) -> Self {
        let metadata =
            json!({"id":CATALOG,"externalId":MANIFEST,"distributionMethod":"organization"});
        let mut entry = metadata.clone();
        entry["appDefinitions"] = json!([{
            "id":"deployment-1==","teamsAppId":CATALOG,"version":"1.0.0","publishingState":"published",
            "bot":{"id":BOT},
            "authorization":{"clientAppId":null,"requiredPermissionSet":{"resourceSpecificPermissions":[]}}
        }]);
        Self {
            tenant: TENANT,
            member: json!({"id":USER,"userType":"Member","accountEnabled":true}),
            catalog: json!({"@odata.count":1,"value":[entry]}),
            before: json!({"value":[]}),
            after: json!({"value":[{
                "id":"installation-880==","teamsApp":metadata,
                "teamsAppDefinition":{"id":"deployment-1==","teamsAppId":CATALOG,"version":"1.0.0","publishingState":"published"}
            }]}),
            reply: StatusCode::CREATED,
            posts: 0,
            gets: 0,
            marker,
        }
    }
}

struct Site {
    dir: Temp,
    graph: String,
    hash: String,
    state: Arc<Mutex<State>>,
    server: tokio::task::JoinHandle<()>,
}

impl Site {
    async fn new() -> Self {
        let dir = Temp::new();
        let hash = generate(sample(&dir.0)).unwrap()["sha256"]
            .as_str()
            .unwrap()
            .to_owned();
        let token = dir.0.join("fixture.token");
        fs::write(&token, "fixture-only\n").unwrap();
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        let marker = dir.0.join(format!(
            "teams-{TENANT}-{MANIFEST}-{USER}.install.attempt.json"
        ));
        let state = Arc::new(Mutex::new(State::new(marker)));
        let cloned = state.clone();
        let handler = move |method: Method,
                            uri: Uri,
                            Query(query): Query<HashMap<String, String>>,
                            headers: HeaderMap,
                            body: Bytes| {
            let cloned = cloned.clone();
            async move {
                let mut s = cloned.lock().unwrap();
                assert_eq!(headers[AUTHORIZATION], "Bearer fixture-only");
                let target = format!("/v1.0/users/{}", s.member["id"].as_str().unwrap());
                let installation = format!("{target}/teamwork/installedApps");
                if method == Method::POST {
                    assert_eq!(uri.path(), installation);
                    assert!(query.is_empty());
                    assert_eq!(
                        serde_json::from_slice::<Value>(&body).unwrap(),
                        json!({
                            "teamsApp@odata.bind":format!("{GRAPH}/appCatalogs/teamsApps/{CATALOG}")
                        })
                    );
                    let marker = fs::read_to_string(&s.marker).unwrap();
                    assert!(!marker.contains("fixture-only"));
                    let saved: Value = serde_json::from_str(&marker).unwrap();
                    assert_eq!(saved["plan"]["user_id"], USER.to_string());
                    assert_eq!(saved["plan"]["tenant_id"], TENANT.to_string());
                    s.posts += 1;
                    if s.reply == StatusCode::CREATED {
                        return s.reply.into_response();
                    }
                    return (s.reply, [("location", "/never-follow")], "private response")
                        .into_response();
                }
                assert_eq!(method, Method::GET);
                s.gets += 1;
                match uri.path() {
                    "/v1.0/organization" => {
                        Json(json!({"value":[{"id":s.tenant}]})).into_response()
                    }
                    "/v1.0/appCatalogs/teamsApps" => {
                        assert_eq!(query["$filter"], format!("externalId eq '{MANIFEST}'"));
                        assert_eq!(query["$expand"], "appDefinitions($expand=bot)");
                        Json(s.catalog.clone()).into_response()
                    }
                    p if p == target || p == format!("/v1.0/users/{USER}") => {
                        assert_eq!(query["$select"], "id,accountEnabled,userType");
                        Json(s.member.clone()).into_response()
                    }
                    p if p == installation => {
                        assert_eq!(
                            query["$filter"],
                            format!("teamsApp/externalId eq '{MANIFEST}'")
                        );
                        assert_eq!(query["$expand"], "teamsApp,teamsAppDefinition");
                        Json(if s.posts > 0 {
                            s.after.clone()
                        } else {
                            s.before.clone()
                        })
                        .into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        };
        // For the timeout case the fake provider commits the installation,
        // then withholds the entire HTTP response, including its headers.
        let router = Router::new()
            .fallback(handler)
            .layer(axum::middleware::map_response(
                |response: axum::response::Response| async move {
                    if response.status() == StatusCode::GATEWAY_TIMEOUT {
                        std::future::pending::<()>().await;
                    }
                    response
                },
            ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let graph = format!("http://{}/v1.0", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            dir,
            graph,
            hash,
            state,
            server,
        }
    }

    fn args(&self, confirm: Option<&str>) -> InstallUser {
        InstallUser {
            tenant_id: TENANT,
            catalog_id: CATALOG,
            user_id: USER,
            package: self.dir.0.join("company.zip"),
            approve_sha256: self.hash.clone(),
            token_file: self.dir.0.join("fixture.token"),
            confirm_install_sha256: confirm.map(String::from),
        }
    }

    async fn run(&self, confirmed: Option<&str>) -> Result<Value> {
        install(
            self.args(confirmed),
            &publish::client().build()?,
            &self.graph,
        )
        .await
    }

    async fn preview(&self) -> String {
        let review = self.run(None).await.unwrap();
        assert_eq!(review["status"], "review_required");
        assert!(!review.to_string().contains("fixture-only"));
        let state = self.state.lock().unwrap();
        assert_eq!(state.posts, 0);
        assert!(!state.marker.exists());
        review["install_sha256"].as_str().unwrap().to_owned()
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort()
    }
}

#[tokio::test]
async fn one_scoped_install_is_verified_after_an_empty_201_and_never_repeated() {
    let site = Site::new().await;
    let confirmation = site.preview().await;
    let report = site.run(Some(&confirmation)).await.unwrap();
    assert_eq!(report["status"], "installed_verified");
    assert_eq!(report["installation_id"], "installation-880==");
    assert_eq!(
        site.run(Some(&confirmation)).await.unwrap()["status"],
        "already_installed"
    );
    let state = site.state.lock().unwrap();
    assert_eq!(state.posts, 1);
    assert_eq!(state.gets, 13);
    assert_eq!(
        fs::metadata(&state.marker).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn approval_cannot_move_to_another_member_or_drifted_catalog_entry() {
    let site = Site::new().await;
    let confirm = site.preview().await;
    let mut other = site.args(Some(&confirm));
    other.user_id = Uuid::from_u128(7);
    site.state.lock().unwrap().member["id"] = json!(other.user_id);
    let client = publish::client().build().unwrap();
    assert!(
        install(other, &client, &site.graph)
            .await
            .unwrap_err()
            .to_string()
            .contains("confirmation")
    );
    {
        let mut state = site.state.lock().unwrap();
        state.member["id"] = json!(USER);
        state.catalog["value"][0]["appDefinitions"][0]["id"] = json!("replacement-definition");
    }
    assert!(
        site.run(Some(&confirm))
            .await
            .unwrap_err()
            .to_string()
            .contains("confirmation")
    );
    let state = site.state.lock().unwrap();
    assert!(!state.marker.exists());
    assert_eq!(state.posts, 0);
}

#[tokio::test]
async fn tenant_member_publication_version_bot_grants_and_complete_results_are_required() {
    let site = Site::new().await;
    let confirm = site.preview().await;
    type Change = (&'static str, fn(&mut State));
    let changes: &[Change] = &[
        ("tenant", |s| s.tenant = Uuid::from_u128(44)),
        ("target", |s| s.member["id"] = json!(Uuid::from_u128(66))),
        ("guest", |s| s.member["userType"] = json!("Guest")),
        ("disabled", |s| s.member["accountEnabled"] = json!(false)),
        ("sideload", |s| {
            s.catalog["value"][0]["distributionMethod"] = json!("sideloaded")
        }),
        ("catalog", |s| {
            s.catalog["value"][0]["id"] = json!(Uuid::from_u128(55))
        }),
        ("manifest", |s| {
            s.catalog["value"][0]["externalId"] = json!(BOT)
        }),
        ("version", |s| {
            s.catalog["value"][0]["appDefinitions"][0]["version"] = json!("2.0.0")
        }),
        ("pending", |s| {
            s.catalog["value"][0]["appDefinitions"][0]["publishingState"] = json!("submitted")
        }),
        ("bot", |s| {
            s.catalog["value"][0]["appDefinitions"][0]["bot"]["id"] = json!(MANIFEST)
        }),
        ("extra grant", |s| {
            let set = &mut s.catalog["value"][0]["appDefinitions"][0]["authorization"]["requiredPermissionSet"];
            set["resourceSpecificPermissions"] = json!([{"permissionValue":"unreviewed"}]);
        }),
        ("incomplete grants", |s| {
            let set = &mut s.catalog["value"][0]["appDefinitions"][0]["authorization"]["requiredPermissionSet"];
            set["resourceSpecificPermissions@odata.count"] = json!(1);
        }),
        ("unknown grants", |s| {
            s.catalog["value"][0]["appDefinitions"][0]["authorization"] = Value::Null
        }),
        ("missing definition page", |s| {
            s.catalog["value"][0]["appDefinitions@odata.nextLink"] = json!("unread")
        }),
        ("missing catalog row", |s| {
            s.catalog["@odata.count"] = json!(2)
        }),
        ("missing user page", |s| {
            s.before["@odata.nextLink"] = json!("unread")
        }),
        ("missing proof", |s| {
            s.before = json!({"value":[{"id":"installation-without-proof"}]})
        }),
        ("other version installed", |s| {
            s.before = s.after.clone();
            s.before["value"][0]["teamsAppDefinition"]["id"] = json!("old-definition");
        }),
        ("ambiguous published version", |s| {
            let second = s.catalog["value"][0]["appDefinitions"][0].clone();
            s.catalog["value"][0]["appDefinitions"]
                .as_array_mut()
                .unwrap()
                .push(second);
        }),
    ];
    for (case, change) in changes {
        {
            let mut state = site.state.lock().unwrap();
            *state = State::new(state.marker.clone());
            change(&mut state);
        }
        assert!(site.run(Some(&confirm)).await.is_err(), "{case}");
        let state = site.state.lock().unwrap();
        assert!(!state.marker.exists());
        assert_eq!(state.posts, 0);
    }
}

#[tokio::test]
async fn a_missing_acknowledgement_can_be_reconciled_but_a_failed_read_never_reposts() {
    let site = Site::new().await;
    let confirm = site.preview().await;
    site.state.lock().unwrap().reply = StatusCode::BAD_GATEWAY;
    assert_eq!(
        site.run(Some(&confirm)).await.unwrap()["status"],
        "observed_after_unconfirmed_post"
    );
    assert_eq!(site.state.lock().unwrap().posts, 1);
    let site = Site::new().await;
    let confirm = site.preview().await;
    {
        let mut state = site.state.lock().unwrap();
        state.reply = StatusCode::TEMPORARY_REDIRECT;
        state.after = json!({"value":[]});
    }
    let error = site.run(Some(&confirm)).await.unwrap_err().to_string();
    assert!(
        error.contains("unconfirmed")
            && !error.contains("private response")
            && !error.contains("fixture-only")
    );
    assert!(
        site.run(Some(&confirm))
            .await
            .unwrap_err()
            .to_string()
            .contains("prior Teams installation")
    );
    {
        let mut state = site.state.lock().unwrap();
        assert_eq!(state.posts, 1);
        state.after = State::new(state.marker.clone()).after;
    }
    assert_eq!(site.run(None).await.unwrap()["status"], "already_installed");
    assert_eq!(site.state.lock().unwrap().posts, 1);
}

#[tokio::test]
async fn concurrent_confirms_and_wrong_version_readback_keep_the_single_attempt_fenced() {
    let site = Site::new().await;
    let confirm = site.preview().await;
    site.state.lock().unwrap().after["value"][0]["teamsAppDefinition"]["version"] = json!("1.0.1");
    let (a, b) = tokio::join!(site.run(Some(&confirm)), site.run(Some(&confirm)));
    assert!(a.is_err() && b.is_err());
    let state = site.state.lock().unwrap();
    assert_eq!(state.posts, 1);
    assert!(state.marker.exists());
}

#[tokio::test]
async fn lost_wire_response_is_reconciled_by_readback_only() {
    let site = Site::new().await;
    let confirm = site.preview().await;
    site.state.lock().unwrap().reply = StatusCode::GATEWAY_TIMEOUT;
    let client = publish::client()
        .timeout(std::time::Duration::from_secs(1))
        .build()
        .unwrap();
    let report = install(site.args(Some(&confirm)), &client, &site.graph)
        .await
        .unwrap();
    assert_eq!(report["status"], "observed_after_unconfirmed_post");
    assert_eq!(report["installation_id"], "installation-880==");
    assert_eq!(site.run(None).await.unwrap()["status"], "already_installed");
    assert_eq!(site.state.lock().unwrap().posts, 1);
}
