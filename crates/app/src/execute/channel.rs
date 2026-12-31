use super::*;
use axum::{Json, Router, http::HeaderMap, routing::get};
use openemployee_domain::{Grant, RolePack, presets::Preset};
use openemployee_store::NewConnection;
use std::{
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct AlternateChannel;

impl ChannelReader for AlternateChannel {
    fn read<'a>(
        &'a self,
        _: &'a Store,
        _: &'a Lease,
        _: &'a LivePermit,
    ) -> std::pin::Pin<Box<dyn Future<Output = ChannelRead> + Send + 'a>> {
        Box::pin(async {
            ChannelRead::Found {
                team: "team-1".into(),
                channel: "unrelated".into(),
                display_name: "Other department".into(),
            }
        })
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn channel_adapter_cannot_change_resource_or_fall_back_to_an_ordinary_connection(
    pool: sqlx::PgPool,
) {
    channel_read(pool, Preset::Teams, "team-1/channel-7").await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn slack_channel_read_uses_the_granted_channel_and_minimizes_the_receipt(pool: sqlx::PgPool) {
    channel_read(pool, Preset::Slack, "channel-7").await;
}

async fn channel_read(pool: sqlx::PgPool, preset: Preset, resource: &str) {
    let path = std::env::temp_dir().join(format!("oe-channel-{}", Uuid::new_v4()));
    let mut keyfile = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    keyfile.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let calls = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let slack_calls = requests.clone();
    let app = Router::new().route(
        "/teams/team-1/channels/channel-7",
        get(move |headers: HeaderMap| {
            calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(headers["authorization"], "Bearer ordinary-fixture");
            async { Json(json!({"id":"channel-7","displayName":"Operations","description":"private"})) }
        }),
    ).route(
        "/conversations.info",
        get(move |headers: HeaderMap, uri: axum::http::Uri| {
            slack_calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(headers["authorization"], "Bearer ordinary-fixture");
            assert_eq!(uri.query(), Some("channel=channel-7"));
            async { Json(json!({"ok":true,"channel":{"id":"channel-7","name":"operations","topic":"private"}})) }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let store = Store::from_pool(pool).await.unwrap();
    let admin = store
        .authenticate(&store.bootstrap("Channels", "Administrator").await.unwrap())
        .await
        .unwrap();
    let team = store.add_team(&admin, "Operations").await.unwrap().id;
    let connection = store
        .register_connection(
            &admin,
            NewConnection {
                team_id: Some(team),
                label: "Team channels".into(),
                provider: preset.provider().into(),
                endpoint,
                credential: Some("ordinary-fixture".into()),
                operations: preset.operations(),
            },
            Some(&key),
        )
        .await
        .unwrap()
        .id;
    let grant:Grant=serde_json::from_value(json!({
        "capability":"chat.channel.read","connection":connection,"resource":resource,"require_review":false
    })).unwrap();
    let binding = store.allow_binding(&admin, team, grant).await.unwrap();
    let mut pack: RolePack =
        serde_json::from_str(include_str!("../../../../fixtures/roles/operations.json")).unwrap();
    pack.capabilities.push("chat.channel.read".into());
    let role = pack.role.clone();
    let digest = store.publish_role(&admin, pack).await.unwrap();
    let model = store
        .register_model(
            &admin,
            serde_json::from_value(json!({"profile":{
                "label":"Local","model":"fixture","endpoint":"http://127.0.0.1:1/unused",
                "data":{"scope":"all_authorized"},"max_call_micros":0
            }}))
            .unwrap(),
            None,
        )
        .await
        .unwrap();
    let seat = store
        .deploy(
            &admin,
            serde_json::from_value(json!({
                "name":"Channel reader","team_id":team,"primary":model.id,"mode":"supervised",
                "role":role,"digest":digest,"bindings":[binding]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let ordinary = Runtime::new(Duration::from_secs(5)).unwrap();
    let wrong = ordinary
        .clone()
        .with_channel_reader(Arc::new(AlternateChannel));
    for (runtime, id) in [(wrong, "adapter"), (ordinary, "ordinary")] {
        let task = store
            .submit(&admin, seat, "Read channel", json!({}), id)
            .await
            .unwrap();
        let lease = store.claim_live().await.unwrap().unwrap();
        let effect =
            serde_json::from_value(json!({"capability":"chat.channel.read","arguments":{},
            "target":{"connection":connection,"resource":resource}}))
            .unwrap();
        let proposal = store.propose(&lease, effect).await.unwrap();
        let result = Box::pin(runtime.dispatch_proposal(&store, &lease, Some(&key), proposal))
            .await
            .unwrap();
        let detail = store.detail(&admin, task.id).await.unwrap();
        if id == "adapter" {
            assert!(matches!(result, Step::Held { .. }));
            assert_eq!(requests.load(Ordering::SeqCst), 0);
            assert!(detail.receipts.is_empty());
        } else {
            assert!(matches!(result, Step::Verified { .. }));
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            let expected = if matches!(preset, Preset::Slack) {
                json!({"ok":true,"channel":{"id":"channel-7","name":"operations"}})
            } else {
                json!({"id":"channel-7","displayName":"Operations"})
            };
            assert_eq!(detail.receipts[0].evidence, expected);
        }
    }
    server.abort();
}

#[test]
fn channel_read_refuses_provider_errors_wrong_targets_and_incomplete_metadata() {
    for (provider, resource, body) in [
        ("teams", "t/c", json!({"id":"other","displayName":"Team"})),
        (
            "teams",
            "t/c",
            json!({"id":"c","displayName":"Team","error":"refused"}),
        ),
        (
            "slack",
            "c",
            json!({"ok":false,"channel":{"id":"c","name":"team"}}),
        ),
        (
            "slack",
            "c",
            json!({"ok":true,"channel":{"id":"other","name":"team"}}),
        ),
        (
            "slack",
            "c",
            json!({"ok":true,"channel":{"id":"c","name":" "}}),
        ),
    ] {
        let effect = serde_json::from_value(json!({
            "capability":"chat.channel.read","arguments":{},
            "target":{"connection":Uuid::new_v4(),"resource":resource}
        }))
        .unwrap();
        assert!(jobs::proof(provider, &effect, body).is_none());
    }
}
