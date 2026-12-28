use super::*;
use axum::http::{HeaderMap, header};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode, get_current_timestamp};
use rsa::{PrivateKey, pkcs1::EncodeRsaPrivateKey, traits::PublicKeyParts};

const DOMAIN: &str = "acme-23";
const AUD: &str = "https://desk.example.org/api/v1/ingress/google/fixture";
const EMAIL: &str = "service-123456789012@gcp-sa-gsuiteaddons.iam.gserviceaccount.com";

fn example() -> Value {
    let actor = json!({"type":"HUMAN","name":"users/12345678901234567890","domainId":DOMAIN});
    let space =
        json!({"name":"spaces/Acme_DM-9","spaceType":"DIRECT_MESSAGE","singleUserBotDm":true});
    json!({"commonEventObject":{"hostApp":"CHAT","platform":"WEB","userLocale":"en"},
        "authorizationEventObject":{"userOAuthToken":"fixture-private","systemIdToken":"never-used"},
        "chat":{"user":actor,"space":space,"eventTime":Utc::now().to_rfc3339(),
            "messagePayload":{"space":space,"configCompleteRedirectUri":"https://ignored.example/",
            "message":{"name":"spaces/Acme_DM-9/messages/one.two","sender":actor,
                "thread":{"name":"spaces/Acme_DM-9/threads/one"},
                "space":{"name":"spaces/Acme_DM-9"},"text":"Send me the latest report.",
                "formattedText":"Ignored rendering"}}}})
}

fn from(v: &Value) -> Option<Message> {
    parse(&serde_json::to_vec(v).unwrap(), DOMAIN)
}

#[test]
fn extracts_only_human_dm_fields_and_acknowledges_without_echo() {
    let mut valid = example();
    let msg = from(&valid).unwrap();
    assert_eq!(msg.actor, "users/12345678901234567890");
    assert_eq!(msg.conversation, "spaces/Acme_DM-9");
    assert_eq!(msg.id, "spaces/Acme_DM-9/messages/one.two");
    assert_eq!(msg.text, "Send me the latest report.");
    let ack = acknowledgement();
    assert_eq!(
        ack["hostAppDataAction"]["chatDataAction"]["createMessageAction"]["message"]["text"],
        "Request received."
    );
    assert!(!ack.to_string().contains(&msg.text));
    valid["chat"].as_object_mut().unwrap().remove("space");
    valid["chat"]["messagePayload"]["message"]["sender"]
        .as_object_mut()
        .unwrap()
        .remove("domainId");
    assert!(from(&valid).is_some());
    assert!(parse(&serde_json::to_vec(&valid).unwrap(), "other-org").is_none());
}

#[test]
fn rejects_mixed_triggers_untrusted_senders_and_inconsistent_routes() {
    for (path, bad) in [
        ("/commonEventObject/hostApp", json!("GMAIL")),
        ("/chat/space/spaceType", json!("GROUP_CHAT")),
        ("/chat/messagePayload/space/singleUserBotDm", json!(false)),
        ("/chat/messagePayload/space/name", json!("spaces/Another")),
        (
            "/chat/messagePayload/message/space/name",
            json!("spaces/Another"),
        ),
        (
            "/chat/messagePayload/message/thread/name",
            json!("spaces/Another/threads/1"),
        ),
        (
            "/chat/messagePayload/message/name",
            json!("spaces/Another/messages/one"),
        ),
        (
            "/chat/messagePayload/message/name",
            json!("spaces/Acme_DM-9/messages/../two"),
        ),
        ("/chat/user/name", json!("users/a@example.org")),
        ("/chat/user/domainId", Value::Null),
        ("/chat/user/type", json!("BOT")),
        (
            "/chat/messagePayload/message/sender/name",
            json!("users/999999"),
        ),
        ("/chat/messagePayload/message/sender/type", json!("BOT")),
        (
            "/chat/messagePayload/message/sender/domainId",
            json!("different"),
        ),
        ("/chat/messagePayload/message/text", json!(" \n")),
        (
            "/chat/messagePayload/message/text",
            json!("x".repeat(16_385)),
        ),
        (
            "/chat/eventTime",
            json!((Utc::now() - chrono::Duration::minutes(11)).to_rfc3339()),
        ),
        (
            "/chat/eventTime",
            json!((Utc::now() + chrono::Duration::minutes(2)).to_rfc3339()),
        ),
    ] {
        let mut v = example();
        *v.pointer_mut(path).unwrap() = bad;
        assert!(from(&v).is_none(), "{path}");
    }
    for (container, key, bad) in [
        ("/chat", "buttonClickedPayload", json!({})),
        (
            "/chat",
            "addedToSpacePayload",
            json!({"interactionAdd":true}),
        ),
        ("/chat", "systemCommandPayload", json!({})),
        ("/chat", "appCommandPayload", Value::Null),
        ("/chat/user", "isAnonymous", json!(true)),
        ("/chat/space", "externalUserAllowed", json!(true)),
        (
            "/chat/messagePayload/message",
            "matchedUrl",
            json!({"url":"https://example.org/"}),
        ),
        ("/chat/messagePayload/message", "attachment", json!([{}])),
        ("/commonEventObject", "formInputs", json!({"item":{}})),
    ] {
        let mut v = example();
        v.pointer_mut(container).unwrap()[key] = bad;
        assert!(from(&v).is_none(), "{key}");
    }
    let duplicate = example()
        .to_string()
        .replace("\"hostApp\":", "\"hostApp\":\"DRIVE\",\"hostApp\":");
    assert!(parse(duplicate.as_bytes(), DOMAIN).is_none());
    assert!(parse(&vec![b' '; 128 * 1024 + 1], DOMAIN).is_none());
}

fn pair() -> (EncodingKey, Value) {
    let rsa = PrivateKey::new(&mut rand::rngs::SysRng, 2048).unwrap();
    let key = EncodingKey::from_rsa_der(rsa.to_pkcs1_der().unwrap().as_bytes());
    let jwks = json!({"keys":[{"kid":"google-fixture","kty":"RSA","alg":"RS256","use":"sig",
        "n":URL_SAFE_NO_PAD.encode(rsa.n_bytes()),"e":URL_SAFE_NO_PAD.encode(rsa.e_bytes())}]});
    (key, jwks)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn verified_direct_message_commits_once_before_acknowledgement(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&fixture.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Doris").await.unwrap().id;
    let seat = fixture.seats[0];
    let id = Uuid::new_v4();
    let (signer, jwks) = pair();
    let router = crate::chat_setup::routes()
        .layer(axum::Extension(FixtureKeys(jwks)))
        .with_state(store.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let post = |path: &str, body: Value| {
        client
            .post(format!("{base}/chat-setup/{path}"))
            .bearer_auth(&fixture.admin_token)
            .json(&body)
            .send()
    };
    let plan = json!({"id":id,"label":"Records","project_number":"123456789012","domain_id":DOMAIN,"origin":"https://desk.example.org"});
    let preview = post("google/preview", plan.clone())
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let created = post("google", json!({"plan":plan,"digest":preview["digest"]}))
        .await
        .unwrap();
    assert_eq!(created.status(), 200);
    assert_eq!(created.headers()["cache-control"], "private, no-store");
    let now = get_current_timestamp();
    let mut head = Header::new(Algorithm::RS256);
    head.kid = Some("google-fixture".into());
    let signed = encode(
        &head,
        &json!({"iss":"https://accounts.google.com","aud":preview["review"]["audience"],
        "sub":"1234567890","iat":now,"exp":now+300,"email":EMAIL,"email_verified":true}),
        &signer,
    )
    .unwrap();
    let event = |body: Value, bearer: &str| {
        client
            .post(format!("{base}/ingress/google-chat/{id}"))
            .bearer_auth(bearer)
            .json(&body)
            .send()
    };
    assert_eq!(event(example(), "invalid").await.unwrap().status(), 401);
    assert_eq!(event(example(), &signed).await.unwrap().status(), 403);
    let mut ids = example();
    ids["chat"]["messagePayload"]["message"]["text"] = json!("openemployee connection");
    let details = event(ids.clone(), &signed).await.unwrap();
    assert_eq!(details.headers()["cache-control"], "private, no-store");
    let reply = details.json::<Value>().await.unwrap();
    assert!(reply.pointer("/hostAppDataAction/chatDataAction/createMessageAction/message/text")
        .unwrap().as_str().unwrap().starts_with("Your Google Chat user: users/12345678901234567890\nDirect message space: spaces/Acme_DM-9\n"));
    assert!(!reply.to_string().contains("fixture-private"));
    assert_eq!(event(ids.clone(), "invalid").await.unwrap().status(), 401);
    ids["chat"]["user"]["domainId"] = json!("outside");
    assert_eq!(event(ids, &signed).await.unwrap().status(), 400);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM intake WHERE connection=$1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    store
        .set_requester(&admin, seat, employee, true)
        .await
        .unwrap();
    let route = json!({"connection":id,"employee":employee,"seat":seat,"actor":"users/12345678901234567890","conversation":"spaces/Acme_DM-9"});
    let preview = post("intake/preview", route.clone())
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        post("intake", json!({"route":route,"digest":preview["digest"]}))
            .await
            .unwrap()
            .status(),
        200
    );
    let mut wrong = example();
    wrong["chat"]["user"]["domainId"] = json!("outside");
    assert_eq!(event(wrong, &signed).await.unwrap().status(), 400);
    for _ in 0..2 {
        let ack = event(example(), &signed).await.unwrap();
        assert_eq!(ack.status(), 200);
        assert_eq!(ack.json::<Value>().await.unwrap(), acknowledgement());
        let inputs: Vec<Value> = sqlx::query_scalar(
            "SELECT input FROM tasks t JOIN intake i ON t.id=i.task_id WHERE i.connection=$1",
        )
        .bind(id)
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(
            inputs,
            [json!({"source":"google_chat","request":"Send me the latest report."})]
        );
    }
    server.abort();
}

#[tokio::test]
async fn exact_addon_authorization_requires_one_google_token_and_matching_claims() {
    let (signer, jwks) = pair();
    let now = get_current_timestamp();
    let claims = json!({"iss":"https://accounts.google.com","aud":AUD,"sub":"1234567890",
        "iat":now,"exp":now+300,"email":EMAIL,"email_verified":true});
    let auth = |value: &Value| {
        let mut head = Header::new(Algorithm::RS256);
        head.kid = Some("google-fixture".to_string());
        let signed = encode(&head, value, &signer).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {signed}").parse().unwrap(),
        );
        headers
    };
    let mut valid = auth(&claims);
    assert!(verify_with_jwks(AUD, EMAIL, &valid, &jwks));
    assert!(!verify_with_jwks(&format!("{AUD}/"), EMAIL, &valid, &jwks));
    assert!(!verify_with_jwks(
        AUD,
        "service-99@gcp-sa-gsuiteaddons.iam.gserviceaccount.com",
        &valid,
        &jwks
    ));
    let mut duplicates = jwks.clone();
    duplicates["keys"]
        .as_array_mut()
        .unwrap()
        .push(jwks["keys"][0].clone());
    assert!(!verify_with_jwks(AUD, EMAIL, &valid, &duplicates));
    let mut other = jwks.clone();
    other["keys"][0]["kid"] = json!("new-key");
    assert!(!verify_with_jwks(AUD, EMAIL, &valid, &other));
    let mut altered = jwks.clone();
    altered["keys"][0]["n"] = json!("A".repeat(342));
    assert!(!verify_with_jwks(AUD, EMAIL, &valid, &altered));
    for (field, value) in [
        ("aud", json!([AUD, "https://elsewhere.example/"])),
        ("iss", json!("https://issuer.example")),
        ("sub", json!("")),
        ("email", json!("chat@system.gserviceaccount.com")),
        ("email_verified", json!(false)),
        ("iat", json!(now + 200)),
        ("exp", json!(now - 5)),
        ("nbf", json!(now + 60)),
        ("exp", json!(now + 86400)),
    ] {
        let mut wrong = claims.clone();
        wrong[field] = value;
        assert!(
            !verify_with_jwks(AUD, EMAIL, &auth(&wrong), &jwks),
            "{field}"
        );
    }
    valid.append(header::AUTHORIZATION, "extra".parse().unwrap());
    assert!(!verify(AUD, EMAIL, &valid).await);
    assert!(!verify(AUD, EMAIL, &HeaderMap::new()).await);
}
