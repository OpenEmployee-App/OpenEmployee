use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use axum::response::Html;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::Utc;
use serde_json::{Value, json};

fn sample() -> Appearance {
    Appearance {
        name: "Cedar & Cove".into(),
        monogram: "CC".into(),
        primary: "#143e34".into(),
        highlight: "#cfeb9b".into(),
        desk_heading: "Work queue".into(),
        introduction: "New assignments".into(),
        sign_in_label: "Continue".into(),
        notice: "Internal only".into(),
        help_url: Some("https://example.invalid/help".into()),
        delivery_heading: "Shared with you".into(),
        delivery_notice: "For named recipients".into(),
        white_label: true,
        logo_png: None,
    }
}

fn logo(width: u32) -> String {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&vec![100; (4 * width) as usize])
        .unwrap();
    out.extend_from_slice(b"hidden metadata");
    STANDARD.encode(out)
}

#[test]
fn forbids_unsafe_assets_urls_and_contrast_and_strips_trailing_content() {
    let mut settings = sample();
    assert!(settings.validate());
    for url in [
        "javascript:alert(1)",
        "//example.invalid",
        "http://example.invalid",
        "https:example.invalid",
        "https:///example.invalid",
        "https://example.invalid/help me",
        "https://example.invalid\\path",
        "https://author@example.invalid",
        "https://example.invalid/\n",
    ] {
        settings.help_url = Some(url.into());
        assert!(!settings.validate());
    }
    settings.help_url = None;
    for primary in ["#fff", "#eeeeee", "#143e34; color:red", "#ffgzz1"] {
        settings.primary = primary.into();
        assert!(!settings.validate());
    }
    assert!(image::normalize(&STANDARD.encode(b"<svg/>")).is_err());
    assert!(image::normalize(&logo(513)).is_err());
    let bytes = STANDARD
        .decode(image::normalize(&logo(2)).unwrap())
        .unwrap();
    assert!(!bytes.ends_with(b"hidden metadata"));
}

async fn desk() -> Html<&'static str> {
    Html(
        r#"<html><head><title>Work desk | OpenEmployee</title><link rel="icon" type="image/svg+xml" href="/assets/mark.svg"/><link rel="apple-touch-icon" href="/assets/app-icon.png"/></head><body><header class="masthead">OpenEmployee</header><h1>Title</h1><p class="introduced">Intro</p><a id="company-sign-in" hidden>Sign in</a><a id="company-saml" hidden>Sign in</a></body></html>"#,
    )
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn licensed_appearance_is_scoped_escaped_and_restored_after_renewal(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let site = store.seed_fixture().await.unwrap();
    let admin = store.authenticate(&site.admin_token).await.unwrap();
    let employee = store.add_employee(&admin, "Requester").await.unwrap();
    let session = store.employee_session(&admin, employee.id).await.unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    let app = with_appearance(
        Router::new()
            .route("/", get(desk))
            .route("/shared/{token}", get(desk)),
        store,
        licenses.clone(),
    )
    .await
    .unwrap();
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", server.local_addr().unwrap());
    let listener = tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let endpoint = format!("{root}/api/v1/enterprise/appearance");
    let publish = |body: &Value| {
        client
            .post(&endpoint)
            .bearer_auth(&site.admin_token)
            .json(body)
    };
    let mut look = sample();
    look.logo_png = Some(logo(3));
    look.name = "Cedar <script> & Cove".into();
    let draft = json!({"expected_revision":0,"appearance":look});
    assert_eq!(
        publish(&draft).send().await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    let mut term = claims(org, Utc::now());
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    assert_eq!(
        client
            .get(&endpoint)
            .bearer_auth(&session)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let published = publish(&draft).send().await.unwrap();
    assert_eq!(published.status(), StatusCode::OK);
    assert_eq!(published.json::<Value>().await.unwrap()["revision"], 1);
    assert_eq!(
        publish(&draft).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let page = client
        .get(&root)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(page.contains("Cedar &lt;script&gt; &amp; Cove"));
    assert!(!page.contains("OpenEmployee"));
    assert!(!page.contains("/assets/mark.svg"));
    assert!(!page.contains("/assets/app-icon.png"));
    assert_eq!(page.matches(r#"rel="icon""#).count(), 1);
    assert!(page.contains("Internal only"));
    assert_eq!(page.matches(">Continue</a>").count(), 2);
    assert!(page.contains("data:image/png;base64,"));
    let shared = client
        .get(format!("{root}/shared/recipient"))
        .send()
        .await
        .unwrap();
    assert_eq!(shared.headers()[header::REFERRER_POLICY], "no-referrer");
    let html = shared.text().await.unwrap();
    assert!(html.contains("For named recipients") && !html.contains("Internal only"));
    let stylesheet = format!("{root}/assets/appearance.css?revision=1");
    assert!(
        client
            .get(&stylesheet)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
            .contains("--deep:#143e34")
    );
    // Change only the signed fixture term. Do not advance the database clock.
    let mut past = term.clone();
    past.valid_until = Utc::now() - chrono::Duration::minutes(1);
    sqlx::query("UPDATE oe_entitlements SET token=$1")
        .bind(issue(&issuer, &past))
        .execute(&pool)
        .await
        .unwrap();
    let reset = json!({"expected_revision":1,"appearance":null});
    assert_eq!(
        publish(&reset).send().await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    assert_eq!(
        client.get(&stylesheet).send().await.unwrap().status(),
        StatusCode::PAYMENT_REQUIRED
    );
    let fallback = client
        .get(&root)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(fallback.contains("OpenEmployee") && !fallback.contains("Cedar"));
    term.revision = 2;
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    assert_eq!(
        client
            .get(&root)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        page
    );
    assert_eq!(
        publish(&reset).send().await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        client
            .get(&root)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap(),
        fallback
    );
    let logs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM history WHERE event='appearance.published'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(logs, 2);
    listener.abort();
}
