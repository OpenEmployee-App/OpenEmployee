use super::*;
use crate::artifacts::Artifacts;
use openemployee_store::{
    ChatActor, Keyring, KnowledgeDocument, KnowledgeRecord, KnowledgeUse, RegisterModel,
};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

mod ordering;

fn keyring() -> Arc<Keyring> {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    key
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn verified_interactive_turns_and_explicit_handoffs_use_separate_authority(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Writer").await.unwrap().id;
    let local = store.employee_session(&admin, employee).await.unwrap();
    let person = store.authenticate(&local).await.unwrap();
    let connection = Uuid::new_v4();
    sqlx::query("INSERT INTO connections(id,label,provider,endpoint) VALUES($1,'Office','slack','https://example.invalid')")
        .bind(connection).execute(store.postgres()).await.unwrap();
    sqlx::query("INSERT INTO slack_ingress(connection_id,workspace,signing_secret) VALUES($1,'office','fixture')")
        .bind(connection).execute(store.postgres()).await.unwrap();
    sqlx::query("INSERT INTO slack_actor_links(connection_id,external_id,employee_id) VALUES($1,'writer',$2)")
        .bind(connection).bind(employee).execute(store.postgres()).await.unwrap();
    let actor = ChatActor {
        connection,
        provider: "slack",
        realm: "office".into(),
        external_actor: "writer".into(),
    };
    let challenge = store
        .employee_challenge(&actor, "verified transport fixture")
        .await
        .unwrap();
    let collection = store
        .create_collection(&person, Uuid::new_v4(), "Private")
        .await
        .unwrap();
    store
        .publish_knowledge(
            &person,
            collection,
            0,
            KnowledgeDocument {
                external_id: "policy".into(),
                source_revision: "first".into(),
                title: "Travel".into(),
                url: None,
                authority: KnowledgeUse::Procedure,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Clause".into(),
                    text: "Rail tickets require approval".into(),
                }],
            },
        )
        .await
        .unwrap();
    let key = keyring();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let profile=store.register_model(&admin,RegisterModel{
        profile:serde_json::from_value(json!({"label":"Local","model":"test",
            "endpoint":format!("{host}/model"),"data":{"scope":"all_authorized"},"max_call_micros":5})).unwrap(),
        credential:None
    },None).await.unwrap().id;
    store.company_budget(&admin, 500).await.unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let db = store.clone();
    let app=crate::api::router(store.clone(),Some(key),Artifacts(None))
        .route("/model",post(move|Json(body):Json<Value>|{
            let read=seen.clone();
            let db=db.clone();
            async move{
                read.fetch_add(1,Ordering::SeqCst);
                assert!(body.get("tools").is_none());
                let context:Value=serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap();
                assert_eq!(context["allowed_tools"],json!([]));
                let answer=match context["request"].as_str().unwrap(){
                    "Travel"=>json!({"kind":"answer","text":"Ask before booking.","citations":[{
                        "citation":context["observations"][0]["citation"],"quote":"Rail tickets require approval"
                    }]}),
                    "Who decides?"=>{
                        assert_eq!(context["conversation"][0]["reply"]["text"],"Ask before booking.");
                        json!({"kind":"escalate","text":"Ask a reviewer. No decision owner is identified."})
                    },
                    "Attempt action"=>json!({"kind":"propose","effect":{"capability":"mail.send"}}),
                    "End access"=>{
                        sqlx::query("DELETE FROM slack_actor_links WHERE connection_id=$1").bind(connection).execute(db.postgres()).await.unwrap();
                        json!({"kind":"draft","text":"Must not be returned"})
                    },
                    _=>panic!("unrecognized request"),
                };
                Json(json!({"choices":[{"message":{"content":answer.to_string()}}],"usage":{"prompt_tokens":80,"completion_tokens":10}}))
            }
        }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let identity: Value = http
        .post(format!("{host}/api/v1/knowledge/identity"))
        .bearer_auth(&local)
        .json(&json!({"code":challenge}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let verified = identity["token"].as_str().unwrap();
    let base = format!("{host}/api/v1/assistant");
    let id = Uuid::new_v4();
    let thread = format!("{base}/{id}");
    let start = json!({"id":id,"profile":profile,"collection":collection,"consent":true});
    assert_eq!(
        http.post(&base)
            .bearer_auth(&local)
            .json(&start)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let created = http
        .post(&base)
        .bearer_auth(verified)
        .json(&start)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    assert_eq!(
        created.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let ask = |revision, msg: &str| {
        http.post(format!("{thread}/messages"))
            .bearer_auth(verified)
            .json(&json!({"expected_revision":revision,"request_id":Uuid::new_v4(),"message":msg}))
            .send()
    };
    let first: Value = ask(0, "Travel").await.unwrap().json().await.unwrap();
    assert_eq!(
        first["turns"][0]["reply"]["text"], "Ask before booking.",
        "{first}"
    );
    assert_eq!(
        ask(0, "Travel").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let second: Value = ask(1, "Who decides?").await.unwrap().json().await.unwrap();
    assert_eq!(second["turns"][1]["reply"]["kind"], "escalate");
    assert_eq!(
        ask(2, "Attempt action").await.unwrap().status(),
        StatusCode::CONFLICT
    );
    assert!(store.list_tasks(&admin, None, 10).await.unwrap().is_empty());
    let handoff = json!({"seat":fixture.seats[0],"expected_revision":2,"request_id":Uuid::new_v4(),
        "share":true,"destination":"human_review","title":"Review the travel request."});
    let share = || {
        http.post(format!("{thread}/handoffs"))
            .bearer_auth(verified)
            .json(&handoff)
            .send()
    };
    assert_eq!(share().await.unwrap().status(), StatusCode::FORBIDDEN);
    store
        .set_requester(&admin, fixture.seats[0], employee, true)
        .await
        .unwrap();
    let task: Value = share().await.unwrap().json().await.unwrap();
    assert_eq!(task["state"], "waiting");
    let revoked = ask(2, "End access").await.unwrap();
    assert_eq!(revoked.status(), StatusCode::FORBIDDEN);
    assert!(
        !revoked
            .text()
            .await
            .unwrap()
            .contains("Must not be returned")
    );
    assert_eq!(
        http.get(&thread)
            .bearer_auth(verified)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    server.abort();
}
