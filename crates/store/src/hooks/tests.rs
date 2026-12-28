use super::*;
use crate::{Deploy, RegisterModel};
use openemployee_domain::Mode;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn keyring() -> Keyring {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

fn receipt(r: &Request, signer: &Ed25519KeyPair) -> Response {
    let message = format!(
        "openemployee:receipt:v1\n{}\n{}\n{}",
        r.timestamp,
        r.attempt,
        openemployee_domain::sha256(&r.body)
    );
    Response {
        status: Some(204),
        receipt: Some(hex::encode(signer.sign(message.as_bytes()))),
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn crash_retry_reuses_exact_event_and_lost_authority_fences_old_delivery(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let account = store.add_employee(&admin, "Operator").await.unwrap();
    let owner = store
        .authenticate(&store.employee_session(&admin, account.id).await.unwrap())
        .await
        .unwrap();
    let team = store.add_team(&admin, "Publishing").await.unwrap().id;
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
                mode: Mode::Supervised,
                primary: model,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let key = keyring();
    let receiver = Ed25519KeyPair::from_seed_unchecked(&[13; 32]).unwrap();
    let id = Uuid::new_v4();
    let expires = Utc::now() + chrono::Duration::hours(1);
    let registration = || Register {
        id,
        label: "Notifier".into(),
        seat_id: seat,
        endpoint: "https://callbacks.example.invalid/task".into(),
        events: ["task.assigned".into()].into(),
        receiver_key: hex::encode(receiver.public_key()),
        expires_at: expires,
    };
    assert!(
        store
            .register_hook(&owner, registration(), &key)
            .await
            .is_err()
    );
    assert!(
        store
            .register_hook(
                &admin,
                Register {
                    seat_id: fixture.seats[0],
                    ..registration()
                },
                &key
            )
            .await
            .is_err()
    );
    store
        .register_hook(&admin, registration(), &key)
        .await
        .unwrap();
    store
        .register_hook(&admin, registration(), &key)
        .await
        .unwrap();
    assert!(store.hook_challenge(&owner, id, 1, &key).await.is_err());
    store
        .add_membership(&admin, account.id, team, "owner")
        .await
        .unwrap();
    store
        .submit(&admin, seat, "Earlier", json!({}), "before")
        .await
        .unwrap();
    let challenge = store.hook_challenge(&owner, id, 1, &key).await.unwrap();
    let signed = receipt(&challenge.request, &receiver);
    assert_eq!(
        store
            .activate_hook(&owner, challenge, signed)
            .await
            .unwrap(),
        2
    );
    assert!(store.next_hook_delivery(&key).await.unwrap().is_none());
    let task = store
        .submit(
            &admin,
            seat,
            "Private task",
            json!({"memo":"private memo"}),
            "first",
        )
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        store.next_hook_delivery(&key),
        store.next_hook_delivery(&key)
    );
    let first = match (a.unwrap(), b.unwrap()) {
        (Some(job), None) | (None, Some(job)) => job,
        _ => panic!("the same delivery was leased more than once"),
    };
    let data: Value = serde_json::from_slice(&first.request.body).unwrap();
    assert_eq!(data["task_id"], json!(task.id));
    assert!(!data.to_string().to_lowercase().contains("private"));
    let stale = receipt(&first.request, &receiver);
    sqlx::query("UPDATE hook_deliveries SET lease_until=clock_timestamp() WHERE id=$1")
        .bind(first.request.delivery)
        .execute(store.postgres())
        .await
        .unwrap();
    let second = store.next_hook_delivery(&key).await.unwrap().unwrap();
    assert_eq!(first.request.body, second.request.body);
    assert_ne!(first.request.attempt, second.request.attempt);
    let late = receipt(&first.request, &receiver);
    assert!(store.finish_hook_delivery(first, late).await.is_err());
    store.finish_hook_delivery(second, stale).await.unwrap();
    let rows = store.hook_deliveries(&owner, id, None).await.unwrap();
    let row = &rows["items"][0];
    assert_eq!(row["state"], "pending");
    assert_eq!(row["reason"], "unverified_receipt");
    assert!(row.get("receipt").is_none());
    sqlx::query("UPDATE hook_deliveries SET ready_at=clock_timestamp()")
        .execute(store.postgres())
        .await
        .unwrap();
    let third = store.next_hook_delivery(&key).await.unwrap().unwrap();
    let delivery = third.request.delivery;
    store
        .finish_hook_delivery(
            third,
            Response {
                status: Some(400),
                receipt: None,
            },
        )
        .await
        .unwrap();
    store
        .retry_hook_delivery(&owner, id, delivery, 2, 3)
        .await
        .unwrap();
    assert!(
        store
            .retry_hook_delivery(&owner, id, delivery, 2, 3)
            .await
            .is_err()
    );
    let fourth = store.next_hook_delivery(&key).await.unwrap().unwrap();
    let signed = receipt(&fourth.request, &receiver);
    store.finish_hook_delivery(fourth, signed).await.unwrap();
    assert_eq!(
        store.hooks(&owner).await.unwrap()["items"][0]["counts"]["verified"],
        1
    );
    // A saved policy changing between claim and dispatch must also hold
    // without a running paid policy authoring service.
    store
        .submit(&admin, seat, "New restriction", json!({}), "policy")
        .await
        .unwrap();
    let restricted = store.next_hook_delivery(&key).await.unwrap().unwrap();
    sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES (1,$1,$2)")
        .bind(json!({"require_review":["hook.deliver"]}))
        .bind(admin.id())
        .execute(store.postgres())
        .await
        .unwrap();
    assert!(!store.hook_dispatch_current(&restricted).await.unwrap());
    sqlx::query(
        "INSERT INTO company_control_versions(revision,rules,created_by) VALUES (2,'{}',$1)",
    )
    .bind(admin.id())
    .execute(store.postgres())
    .await
    .unwrap();
    assert!(store.next_hook_delivery(&key).await.unwrap().is_none());
    store
        .submit(&admin, seat, "Another", json!({}), "second")
        .await
        .unwrap();
    let pending = store.next_hook_delivery(&key).await.unwrap().unwrap();
    store
        .add_membership(&admin, account.id, team, "member")
        .await
        .unwrap();
    assert!(!store.hook_dispatch_current(&pending).await.unwrap());
    assert!(store.hook_deliveries(&owner, id, None).await.is_err());
    store
        .add_membership(&admin, account.id, team, "owner")
        .await
        .unwrap();
    let state = store.hooks(&owner).await.unwrap();
    assert_eq!(state["items"][0]["state"], "paused");
    assert_eq!(state["items"][0]["counts"]["canceled"], 2);
    assert!(store.suspend_hook(&owner, id, 3, true).await.is_err());
    store.suspend_hook(&admin, id, 3, true).await.unwrap();
    assert!(store.hook_challenge(&admin, id, 4, &key).await.is_err());
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT signing_seed IS NULL FROM event_hooks WHERE id=$1")
            .bind(id)
            .fetch_one(store.postgres())
            .await
            .unwrap()
    );
}
