use super::*;
use axum::{body::Bytes, response::IntoResponse};
use chrono::Utc;
use openemployee_store::{Deploy, RegisterModel};
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{Arc, Mutex},
};

#[derive(Default)]
struct Receiver {
    sender: Vec<u8>,
    visits: usize,
    events: Vec<Vec<u8>>,
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn receiver_must_verify_activation_and_each_delivery_and_access_loss_stops_egress(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let token = fixture.admin_token;
    let admin = store.authenticate(&token).await.unwrap();
    let team = store.add_team(&admin, "Support").await.unwrap().id;
    let owner = store.add_employee(&admin, "Team owner").await.unwrap().id;
    let owner_token = store.employee_session(&admin, owner).await.unwrap();
    let role = store.directory(&admin).await.unwrap().remove(0);
    let model = store
        .register_model(
            &admin,
            RegisterModel {
                profile: serde_json::from_value(json!({
                    "label":"Model","model":"fixture","endpoint":"http://127.0.0.1:5111/",
                    "data":{"scope":"all_authorized"},"max_call_micros":1
                }))
                .unwrap(),
                credential: None,
            },
            None,
        )
        .await
        .unwrap()
        .id;
    let seat = store
        .deploy(
            &admin,
            Deploy {
                team_id: team,
                role: role.role,
                digest: role.role_digest,
                name: "Coordinator".into(),
                mode: openemployee_domain::Mode::Supervised,
                primary: model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Arc::new(Keyring::load(&path).unwrap());
    std::fs::remove_file(path).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/v1/hooks", listener.local_addr().unwrap());
    let api = crate::api::router(
        store.clone(),
        Some(key.clone()),
        crate::artifacts::Artifacts(None),
    );
    let server = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });

    let sink = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/inbox", sink.local_addr().unwrap());
    let id = Uuid::new_v4();
    let receiver = Arc::new(Ed25519KeyPair::from_seed_unchecked(&[21; 32]).unwrap());
    let recipient = receiver.clone();
    let record = Arc::new(Mutex::new(Receiver::default()));
    let seen = record.clone();
    let app = Router::new().route(
        "/inbox",
        post(move |headers: HeaderMap, raw: Bytes| {
            let seen = seen.clone();
            let signer = recipient.clone();
            async move {
                assert!(!headers.contains_key(header::AUTHORIZATION));
                assert!(!headers.contains_key(header::COOKIE));
                let mut state = seen.lock().unwrap();
                state.visits += 1;
                let at = headers["x-openemployee-time"].to_str().unwrap();
                let attempt = headers["x-openemployee-attempt"].to_str().unwrap();
                let sig = hex::decode(&headers["x-openemployee-signature"]).unwrap();
                let hash = openemployee_domain::sha256(&raw);
                let message =
                    |kind: &str| format!("openemployee:{kind}:v1\n{at}\n{attempt}\n{hash}");
                UnparsedPublicKey::new(&ED25519, &state.sender)
                    .verify(message("hook").as_bytes(), &sig)
                    .unwrap();
                let body: Value = serde_json::from_slice(&raw).unwrap();
                assert_eq!(body["hook_id"], json!(id));
                assert_eq!(
                    body["delivery_id"],
                    headers["idempotency-key"].to_str().unwrap()
                );
                match body["kind"].as_str().unwrap() {
                    "challenge" => {
                        assert_eq!(body.as_object().unwrap().len(), 4);
                        if state.visits == 1 {
                            return StatusCode::NO_CONTENT.into_response();
                        }
                    }
                    "event" => {
                        assert_eq!(body["event"], "task.assigned");
                        assert_eq!(body["seat_id"], json!(seat));
                        assert_eq!(body.as_object().unwrap().len(), 10);
                        assert!(!body.to_string().contains("private"));
                        state.events.push(raw.to_vec());
                        match state.events.len() {
                            1 => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
                            2 => {
                                return (
                                    StatusCode::OK,
                                    [("x-openemployee-receipt", hex::encode(sig))],
                                )
                                    .into_response();
                            }
                            _ => (),
                        }
                    }
                    _ => panic!("unexpected message"),
                }
                let proof = hex::encode(signer.sign(message("receipt").as_bytes()));
                (StatusCode::NO_CONTENT, [("x-openemployee-receipt", proof)]).into_response()
            }
        }),
    );
    let remote = tokio::spawn(async move { axum::serve(sink, app).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    assert_eq!(
        http.get(&url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        http.get(&url)
            .bearer_auth(&owner_token)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    store
        .add_membership(&admin, owner, team, "owner")
        .await
        .unwrap();
    let registration = json!({
        "id":id,"label":"Example","seat_id":seat,"endpoint":endpoint,
        "receiver_key":hex::encode(receiver.public_key()),"events":["task.assigned"],
        "expires_at":Utc::now()+chrono::Duration::hours(2)
    });
    http.post(&url)
        .bearer_auth(&token)
        .json(&registration)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let response = http
        .get(&url)
        .bearer_auth(&owner_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let list: Value = response.json().await.unwrap();
    let hook = &list["items"][0];
    assert_eq!(hook["state"], "paused");
    assert!(hook.get("signing_seed").is_none());
    record.lock().unwrap().sender = hex::decode(hook["sender_key"].as_str().unwrap()).unwrap();
    let activate = || {
        http.post(format!("{url}/{id}/activate"))
            .bearer_auth(&owner_token)
            .json(&json!({"expected_revision":1}))
            .send()
    };
    assert_eq!(activate().await.unwrap().status(), StatusCode::CONFLICT);
    activate().await.unwrap().error_for_status().unwrap();
    assert_eq!(activate().await.unwrap().status(), StatusCode::CONFLICT);
    let task = store
        .submit(
            &admin,
            seat,
            "private work",
            json!({"memo":"private value"}),
            "one",
        )
        .await
        .unwrap();
    let deliveries = || {
        http.get(format!("{url}/{id}/deliveries"))
            .bearer_auth(&owner_token)
            .send()
    };
    let worker = Delivery::new().unwrap();
    for (n, reason) in ["receiver_busy", "unverified_receipt", "verified"]
        .into_iter()
        .enumerate()
    {
        sqlx::query("UPDATE hook_deliveries SET ready_at=clock_timestamp()")
            .execute(store.postgres())
            .await
            .unwrap();
        assert!(worker.step(&store, &key).await.unwrap());
        let rows: Value = deliveries()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let row = &rows["items"][0];
        assert_eq!(row["attempts"], n + 1);
        assert_eq!(row["reason"], reason);
        assert_eq!(row["event"]["task_id"], json!(task.id));
        assert_eq!(row.get("receipt").is_some(), n == 2);
        let received = record.lock().unwrap();
        assert_eq!(
            row["body"].as_str().unwrap().as_bytes(),
            &received.events[0]
        );
        assert_eq!(received.events[n], received.events[0]);
        if n == 2 {
            let message = format!(
                "openemployee:receipt:v1\n{}\n{}\n{}",
                row["signed_at"],
                row["attempt_id"].as_str().unwrap(),
                openemployee_domain::sha256(&received.events[n])
            );
            UnparsedPublicKey::new(&ED25519, receiver.public_key())
                .verify(
                    message.as_bytes(),
                    &hex::decode(row["receipt"].as_str().unwrap()).unwrap(),
                )
                .unwrap();
        }
    }

    // A source tombstone leaves dependency identifiers, but no readable passage.
    let restricted = store
        .submit(&admin, seat, "restricted", json!({}), "two")
        .await
        .unwrap();
    sqlx::query("INSERT INTO task_knowledge_dependencies(task_id,citation_id,principal_id,collection_id,revision,digest,binding,generation)
        SELECT $1,gen_random_uuid(),principal_id,gen_random_uuid(),1,'retired',gen_random_uuid(),1 FROM seats WHERE id=$2")
        .bind(restricted.id).bind(seat).execute(store.postgres()).await.unwrap();
    assert!(!worker.step(&store, &key).await.unwrap());
    let rows: Value = deliveries()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rows["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        store.hooks(&admin).await.unwrap()["items"][0]["counts"]["canceled"],
        0
    );
    store
        .submit(&admin, seat, "lost authority", json!({}), "three")
        .await
        .unwrap();
    store
        .add_membership(&admin, owner, team, "member")
        .await
        .unwrap();
    assert!(!worker.step(&store, &key).await.unwrap());
    assert_eq!(deliveries().await.unwrap().status(), StatusCode::FORBIDDEN);
    assert_eq!(record.lock().unwrap().visits, 5);
    remote.abort();
    server.abort();
}
