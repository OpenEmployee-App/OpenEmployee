use super::super::tests::Temp;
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
    os::unix::fs::PermissionsExt,
    sync::{Arc, Mutex},
};

const TENANT: Uuid = Uuid::from_u128(40);
const OPERATOR: Uuid = Uuid::from_u128(41);
const MANIFEST: Uuid = Uuid::from_u128(42);
const OBJECT: Uuid = Uuid::from_u128(43);
const BOT: Uuid = Uuid::from_u128(44);
const NAME: &str = "Team's desk";

struct State {
    tenant: Uuid,
    operator: Value,
    record: Value,
    visible: bool,
    replicate: bool,
    split: bool,
    paged: bool,
    status: StatusCode,
    returned_id: Uuid,
    posts: usize,
}

struct Site {
    dir: Temp,
    graph: String,
    state: Arc<Mutex<State>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Site {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Site {
    async fn new() -> Self {
        let dir = Temp::new();
        fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o700)).unwrap();
        let token = dir.0.join("fixture.token");
        fs::write(&token, "fixture-only\n").unwrap();
        fs::set_permissions(&token, fs::Permissions::from_mode(0o600)).unwrap();
        let marker = dir.0.join(format!(
            "teams-{TENANT}-{MANIFEST}.registration.attempt.json"
        ));
        let state = Arc::new(Mutex::new(State {
            tenant: TENANT,
            operator: json!({"id":OPERATOR,"accountEnabled":true,"userType":"Member"}),
            record: json!({
                "id":OBJECT,"appId":BOT,"displayName":NAME,"signInAudience":"AzureADMyOrg",
                "description":format!("OpenEmployee Teams personal bot {MANIFEST}"),
                "identifierUris":[],"keyCredentials":[],"passwordCredentials":[],
                "requiredResourceAccess":[],"appRoles":[],"web":{"redirectUris":[]},
                "spa":{"redirectUris":[]},"publicClient":{"redirectUris":[]},
                "api":{"oauth2PermissionScopes":[],"preAuthorizedApplications":[]},
                "isFallbackPublicClient":null
            }),
            visible: false,
            replicate: true,
            split: false,
            paged: false,
            status: StatusCode::CREATED,
            returned_id: BOT,
            posts: 0,
        }));
        let shared = state.clone();
        let router = Router::new().fallback(move |method:Method,uri:Uri,headers:HeaderMap,
            Query(query):Query<HashMap<String,String>>,bytes:Bytes| {
            let shared=shared.clone();
            let marker=marker.clone();
            async move {
                assert_eq!(headers[AUTHORIZATION],"Bearer fixture-only");
                let mut s=shared.lock().unwrap();
                if method==Method::POST {
                    assert_eq!(uri.path(),"/v1.0/applications");
                    let review=fs::read_to_string(&marker).unwrap();
                    assert!(!review.contains("fixture-only"));
                    let body:Value=serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(body,json!({"displayName":NAME,"signInAudience":"AzureADMyOrg",
                        "description":s.record["description"],"requiredResourceAccess":[]}));
                    assert_eq!(serde_json::from_str::<Value>(&review).unwrap()["plan"]["body"],body);
                    s.posts+=1;
                    s.visible=s.replicate;
                    return (s.status,Json(json!({"id":OBJECT,"appId":s.returned_id}))).into_response();
                }
                assert_eq!(method,Method::GET);
                let value=match uri.path(){
                    "/v1.0/organization"=>json!({"value":[{"id":s.tenant}]}),
                    "/v1.0/me"=>s.operator.clone(),
                    "/v1.0/applications"=>{
                        let by_name=query["$filter"]=="displayName eq 'Team''s desk'";
                        assert!(by_name || query["$filter"]==format!("description eq 'OpenEmployee Teams personal bot {MANIFEST}'"));
                        let mut response=if s.visible && (by_name || !s.split) {
                            json!({"value":[{"id":OBJECT}]})
                        } else { json!({"value":[]}) };
                        if !by_name {
                            assert_eq!(headers["consistencylevel"], "eventual");
                            assert_eq!(query["$count"],"true");
                            response["@odata.count"]=json!(response["value"].as_array().unwrap().len());
                        } else {
                            assert!(!headers.contains_key("consistencylevel"));
                        }
                        if s.paged { response["@odata.nextLink"]=json!("unread"); }
                        response
                    }
                    path if path==format!("/v1.0/applications/{OBJECT}")=>s.record.clone(),
                    _ => return StatusCode::NOT_FOUND.into_response()
                };
                Json(value).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let graph = format!("http://{}/v1.0", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        Self {
            dir,
            graph,
            state,
            server,
        }
    }

    fn args(&self, confirm: Option<&str>) -> RegisterBot {
        RegisterBot {
            tenant_id: TENANT,
            operator_id: OPERATOR,
            app_id: MANIFEST,
            display_name: NAME.into(),
            token_file: self.dir.0.join("fixture.token"),
            journal_dir: self.dir.0.clone(),
            confirm_create_sha256: confirm.map(str::to_owned),
        }
    }

    async fn run(&self, confirm: Option<&str>) -> Result<Value> {
        register(self.args(confirm), &publish::client().build()?, &self.graph).await
    }
    async fn review(&self) -> String {
        let preview = self.run(None).await.unwrap();
        assert_eq!(preview["status"], "review_required");
        assert_eq!(self.state.lock().unwrap().posts, 0);
        assert!(!preview.to_string().contains("fixture-only"));
        preview["create_sha256"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn reviewed_registration_checks_the_operator_and_stable_identity() {
    let site = Site::new().await;
    let digest = site.review().await;
    let mut changed = site.args(Some(&digest));
    changed.display_name = "New name".into();
    assert!(
        register(changed, &publish::client().build().unwrap(), &site.graph)
            .await
            .is_err()
    );
    let result = site.run(Some(&digest)).await.unwrap();
    assert_eq!(result["status"], "created_verified");
    assert_eq!(result["object_id"], json!(OBJECT));
    assert_eq!(result["bot_id"], json!(BOT));
    assert_eq!(
        site.run(Some(&digest)).await.unwrap()["status"],
        "observed_existing"
    );
    site.state.lock().unwrap().record["appId"] = json!(Uuid::new_v4());
    assert!(site.run(None).await.is_err());
    assert_eq!(site.state.lock().unwrap().posts, 1);
}

#[tokio::test]
async fn registration_fences_unknown_writes_and_recovers_by_reads_only() {
    for immediate in [false, true] {
        let site = Site::new().await;
        let digest = site.review().await;
        {
            let mut s = site.state.lock().unwrap();
            s.replicate = immediate;
            s.status = StatusCode::BAD_GATEWAY;
        }
        let outcome = site.run(Some(&digest)).await;
        if immediate {
            assert_eq!(
                outcome.unwrap()["status"],
                "observed_after_unconfirmed_post"
            );
        } else {
            assert!(outcome.is_err());
            assert!(site.run(Some(&digest)).await.is_err());
            site.state.lock().unwrap().visible = true;
        }
        assert_eq!(site.run(None).await.unwrap()["bot_id"], json!(BOT));
        assert_eq!(site.state.lock().unwrap().posts, 1);
    }
}

#[tokio::test]
async fn preflight_denies_wrong_directory_member_and_collisions() {
    let site = Site::new().await;
    let digest = site.review().await;
    site.state.lock().unwrap().tenant = Uuid::new_v4();
    assert!(site.run(Some(&digest)).await.is_err());
    site.state.lock().unwrap().tenant = TENANT;
    for (field, wrong, correct) in [
        ("userType", json!("Guest"), json!("Member")),
        ("accountEnabled", json!(false), json!(true)),
        ("id", json!(Uuid::new_v4()), json!(OPERATOR)),
    ] {
        site.state.lock().unwrap().operator[field] = wrong;
        assert!(site.run(Some(&digest)).await.is_err());
        site.state.lock().unwrap().operator[field] = correct;
    }
    site.state.lock().unwrap().paged = true;
    assert!(site.run(Some(&digest)).await.is_err());
    site.state.lock().unwrap().paged = false;
    site.state.lock().unwrap().visible = true;
    assert!(site.run(Some(&digest)).await.is_err());
    site.state.lock().unwrap().split = true;
    assert!(site.run(Some(&digest)).await.is_err());
    assert_eq!(site.state.lock().unwrap().posts, 0);
}

#[tokio::test]
async fn receipt_mismatch_or_unexpected_configuration_never_passes() {
    for (path, value) in [
        ("/signInAudience", json!("AzureADMultipleOrgs")),
        ("/requiredResourceAccess", json!([{}])),
        ("/keyCredentials", json!([{}])),
        ("/passwordCredentials", json!(null)),
        ("/spa/redirectUris", json!(["https://example.org"])),
        ("/api/preAuthorizedApplications", json!([{}])),
        ("/appId", json!(Uuid::new_v4())),
    ] {
        let site = Site::new().await;
        let digest = site.review().await;
        *site.state.lock().unwrap().record.pointer_mut(path).unwrap() = value;
        assert!(site.run(Some(&digest)).await.is_err(), "{path}");
        assert!(site.run(None).await.is_err(), "{path}");
        assert_eq!(site.state.lock().unwrap().posts, 1);
    }
}
