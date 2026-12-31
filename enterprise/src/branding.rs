//! Enterprise-owned appearance. The Core router has no knowledge of this schema.
use crate::{api, licenses::Licenses};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use openemployee_store::Store;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, types::Json as DbJson};

mod image;
#[cfg(test)]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Appearance {
    name: String,
    monogram: String,
    primary: String,
    highlight: String,
    desk_heading: String,
    introduction: String,
    sign_in_label: String,
    notice: String,
    help_url: Option<String>,
    delivery_heading: String,
    delivery_notice: String,
    white_label: bool,
    logo_png: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish {
    expected_revision: i64,
    appearance: Option<Appearance>,
}

#[derive(Serialize, FromRow)]
struct Edition {
    revision: i64,
    appearance: Option<DbJson<Appearance>>,
}

#[derive(Clone)]
struct Site {
    core: Store,
    licenses: Licenses,
}

fn luminance(value: &str) -> Option<f64> {
    if value.len() != 7
        || !value.starts_with('#')
        || !value[1..].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    let mut total = 0.;
    for (index, weight) in [0.2126, 0.7152, 0.0722].iter().enumerate() {
        let offset = 1 + 2 * index;
        let s = f64::from(u8::from_str_radix(&value[offset..offset + 2], 16).ok()?) / 255.;
        total += weight
            * if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
    }
    Some(total)
}

impl Appearance {
    fn validate(&self) -> bool {
        let Some(primary) = luminance(&self.primary) else {
            return false;
        };
        let Some(highlight) = luminance(&self.highlight) else {
            return false;
        };
        let text = |s: &str, n: usize| {
            s.trim() == s
                && s.chars().count() <= n
                && !s.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
        };
        primary <= 0.12
            && (highlight + 0.05) / (primary + 0.05) >= 4.5
            && [
                (&self.name, 60),
                (&self.monogram, 3),
                (&self.desk_heading, 96),
                (&self.introduction, 360),
                (&self.sign_in_label, 80),
                (&self.delivery_heading, 96),
            ]
            .iter()
            .all(|(s, n)| !s.is_empty() && text(s, *n))
            && text(&self.notice, 280)
            && text(&self.delivery_notice, 280)
            && self.help_url.as_ref().is_none_or(|s| {
                text(s, 512)
                    && s.split_once("://").is_some_and(|(scheme, rest)| {
                        scheme.eq_ignore_ascii_case("https") && !rest.starts_with('/')
                    })
                    && !s.contains('\\')
                    && !s.chars().any(char::is_whitespace)
                    && reqwest::Url::parse(s).is_ok_and(|url| {
                        url.scheme() == "https"
                            && url.has_host()
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
            })
    }
}

fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

impl Site {
    async fn read(&self) -> Result<Edition, StatusCode> {
        let mut tx = self.core.postgres().begin().await.map_err(db)?;
        self.licenses
            .require_in(&mut tx)
            .await
            .map_err(api::error)?;
        let view = sqlx::query_as::<_, Edition>(
            "SELECT revision,appearance FROM oe_appearance WHERE singleton",
        )
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?
        .unwrap_or(Edition {
            revision: 0,
            appearance: None,
        });
        tx.commit().await.map_err(db)?;
        Ok(view)
    }
}

async fn inspect(
    State(site): State<Site>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, StatusCode> {
    api::admin(&site.core, &headers).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(site.read().await?),
    ))
}

async fn publish(
    State(site): State<Site>,
    headers: HeaderMap,
    Json(mut input): Json<Publish>,
) -> Result<impl IntoResponse, StatusCode> {
    let actor = api::admin(&site.core, &headers).await?;
    site.licenses.require().await.map_err(api::error)?;
    if let Some(ref mut look) = input.appearance {
        if !look.validate() {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        if let Some(png) = look.logo_png.take() {
            look.logo_png = Some(
                tokio::task::spawn_blocking(move || image::normalize(&png))
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
                    .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?,
            );
        }
    }
    let mut tx = site.core.postgres().begin().await.map_err(db)?;
    site.licenses
        .managed_grants_until(&mut tx)
        .await
        .map_err(api::error)?;
    let present: Option<uuid::Uuid> = sqlx::query_scalar(
        "SELECT id FROM principals WHERE id=$1 AND enabled AND kind='admin' FOR SHARE",
    )
    .bind(actor.id())
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    if present.is_none() {
        return Err(StatusCode::FORBIDDEN);
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:appearance',0))")
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT revision FROM oe_appearance WHERE singleton")
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
    if current.unwrap_or(0) != input.expected_revision {
        return Err(StatusCode::CONFLICT);
    }
    let edition=sqlx::query_as::<_,Edition>("INSERT INTO oe_appearance(singleton,revision,appearance) VALUES(true,1,$1)
        ON CONFLICT(singleton) DO UPDATE SET revision=oe_appearance.revision+1,appearance=excluded.appearance
        RETURNING revision,appearance").bind(input.appearance.map(DbJson))
        .fetch_one(&mut *tx).await.map_err(db)?;
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'appearance.published',$2)")
        .bind(actor.id())
        .bind(serde_json::json!({"revision":edition.revision,"reset":edition.appearance.is_none()}))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    site.licenses
        .require_in(&mut tx)
        .await
        .map_err(api::error)?;
    tx.commit().await.map_err(db)?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(edition),
    ))
}

fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn replace_content(page: &mut String, start: &str, end: &str, content: &str) -> Option<()> {
    let pos = page.find(start)? + start.len();
    let after = pos + page[pos..].find(end)?;
    page.replace_range(pos..after, content);
    Some(())
}

fn identity(look: &Appearance, external: bool) -> Option<String> {
    if !look.validate() {
        return None;
    }
    let name = escaped(&look.name);
    let mark = match &look.logo_png {
        Some(png)
            if !png.is_empty()
                && png
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)) =>
        {
            format!(r#"<img class="company-mark" src="data:image/png;base64,{png}" alt="">"#)
        }
        Some(_) => return None,
        None => format!(
            r#"<span class="emblem" aria-hidden="true">{}</span>"#,
            escaped(&look.monogram)
        ),
    };
    let attribution = if look.white_label {
        ""
    } else {
        r#"<small class="attribution">via OpenEmployee</small>"#
    };
    let badge = format!("{mark}<span>{name}</span>{attribution}");
    let identity = if external {
        format!(r#"<span class="brand">{badge}</span>"#)
    } else {
        format!(r#"<a class="brand" href="/" aria-label="{name} home">{badge}</a>"#)
    };
    let help=look.help_url.as_ref().map(|url|format!(r#"<a class="company-help" href="{}" rel="noreferrer noopener" target="_blank">Help</a>"#,escaped(url))).unwrap_or_default();
    Some(format!("{identity}{help}"))
}

fn presentation(look: &Appearance, revision: i64, desk: bool) -> String {
    let mut tags = format!(
        r#"<meta name="application-name" content="{}"><meta name="theme-color" content="{}"><link rel="stylesheet" href="/assets/appearance.css?revision={revision}">"#,
        escaped(&look.name),
        look.primary
    );
    if let Some(png) = &look.logo_png {
        tags.push_str(&format!(
            r#"<link rel="icon" type="image/png" href="data:image/png;base64,{png}">"#
        ));
    }
    if desk {
        tags.push_str(r#"<script type="module" src="/assets/desk-title.js"></script>"#);
    }
    tags
}

fn decorate(page: &str, look: &Appearance, revision: i64, external: bool) -> Option<String> {
    let identity = identity(look, external)?;
    let name = escaped(&look.name);
    let mut html = page.to_owned();
    // Branded installations must not inherit the product's browser or home-screen icon.
    for link in [
        r#"<link rel="icon" type="image/svg+xml" href="/assets/mark.svg""#,
        r#"<link rel="apple-touch-icon" href="/assets/app-icon.png""#,
    ] {
        if let Some(pos) = html.find(link) {
            let end = pos + html[pos..].find('>')? + 1;
            html.replace_range(pos..end, "");
        }
    }
    let title = if external { "Shared file" } else { "Work desk" };
    replace_content(
        &mut html,
        "<title>",
        "</title>",
        &format!("{title} | {name}"),
    )?;
    replace_content(
        &mut html,
        r#"<header class="masthead">"#,
        "</header>",
        &identity,
    )?;
    let heading = if external {
        &look.delivery_heading
    } else {
        &look.desk_heading
    };
    replace_content(&mut html, "<h1>", "</h1>", &escaped(heading))?;
    if !external {
        replace_content(
            &mut html,
            r#"<p class="introduced">"#,
            "</p>",
            &escaped(&look.introduction),
        )?;
        // Either provider can be the only available company login. When both
        // are offered the desk distinguishes them by their protocol names.
        for marker in [r#"id="company-sign-in""#, r#"id="company-saml""#] {
            let login = html.find(marker)?;
            let text = login + html[login..].find('>')? + 1;
            let end = text + html[text..].find("</a>")?;
            html.replace_range(text..end, &escaped(&look.sign_in_label));
        }
    }
    let notice = if external {
        &look.delivery_notice
    } else {
        &look.notice
    };
    if !notice.is_empty() {
        html = html.replacen(
            "</header>",
            &format!(
                r#"</header><aside class="company-notice">{}</aside>"#,
                escaped(notice)
            ),
            1,
        )
    }
    Some(html.replacen(
        "</head>",
        &format!("{}</head>", presentation(look, revision, !external)),
        1,
    ))
}

fn account_return(page: &str, look: &Appearance, revision: i64) -> Option<String> {
    let identity = identity(look, true)?;
    let (start, rest) = page.split_once("<title>")?;
    let (title, main) = rest.split_once("</title><main>")?;
    let body = main.strip_suffix("</main></html>")?;
    // Keep the actual outcome and confirmation instructions from the Core
    // response. Never copy a callback URL, query parameter or account.
    let (before, after) = body.split_once("Return to OpenEmployee")?;
    let name = escaped(&look.name);
    let head = presentation(look, revision, false);
    let start = start.replacen(r#"<html lang="en">"#, r#"<html lang="en"><head>"#, 1);
    Some(format!(
        r#"{start}<title>{title} | {name}</title><link rel="stylesheet" href="/assets/desk.css">{head}</head><body class="shared-download account-return"><header class="masthead">{identity}</header><main><section class="download-card">{before}Return to <strong>{name}</strong>{after}</section></main></body></html>"#
    ))
}

// Keep the fixed recovery text, outcome, and return destination. This page
// must work without scripts, a session or a successful sign-in.
fn recovery(page: &str, look: &Appearance, revision: i64, signin: bool) -> Option<String> {
    let identity = identity(look, true)?;
    let (before, rest) = page.split_once("<title>")?;
    let (title, rest) = rest.split_once("</title>")?;
    let (styles, body) = rest.split_once("</head>")?;
    let (start, main) = body.split_once(r#"<main id="main">"#)?;
    let notice = if signin && !look.notice.is_empty() {
        format!(
            r#"<aside class="company-notice">{}</aside>"#,
            escaped(&look.notice)
        )
    } else {
        String::new()
    };
    let name = escaped(&look.name);
    let head = presentation(look, revision, false);
    Some(format!(
        r#"{before}<title>{title} | {name}</title>{styles}{head}</head>{start}<div id="rail"><header class="masthead">{identity}</header>{notice}</div><main id="main">{main}"#
    ))
}

async fn render(State(site): State<Site>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let shared = path
        .strip_prefix("/shared/")
        .is_some_and(|s| !s.is_empty() && !s.contains('/'));
    let account = matches!(
        path,
        "/api/v1/knowledge/oauth/complete" | "/api/v1/knowledge/oauth/incomplete"
    );
    let signin = matches!(
        (req.method(), path),
        (
            &Method::GET,
            "/api/v1/enterprise/oidc/login"
                | "/api/v1/enterprise/oidc/callback"
                | "/api/v1/enterprise/saml/login"
        ) | (&Method::POST, "/api/v1/enterprise/saml/callback")
    );
    let slack = req.method() == Method::GET
        && path
            .strip_prefix("/api/v1/chat-setup/slack/")
            .and_then(|value| value.strip_suffix("/callback"))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
    if !(signin || slack || (req.method() == Method::GET && (shared || account || path == "/"))) {
        return next.run(req).await;
    }
    let response = next.run(req).await;
    if (!response.status().is_success() && !signin && !slack)
        || !response
            .headers()
            .get(header::CONTENT_TYPE)
            .is_some_and(|s| s.as_bytes().starts_with(b"text/html"))
    {
        return response;
    }
    let Ok(Edition {
        revision,
        appearance: Some(look),
    }) = site.read().await
    else {
        return response;
    };
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, 2 * 1024 * 1024).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let page = std::str::from_utf8(&bytes).ok().and_then(|html| {
        if signin || slack {
            recovery(html, &look, revision, signin)
        } else if account {
            account_return(html, &look, revision)
        } else {
            decorate(html, &look, revision, shared)
        }
    });
    let Some(page) = page else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    parts.headers.remove(header::CONTENT_LENGTH);
    parts.headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    parts.headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if signin || slack {
        parts.headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; style-src 'self'; font-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
        );
    } else if account {
        parts.headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src 'none'; style-src 'self'; font-src 'self'; img-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'"),
        );
    }
    if shared
        && look.logo_png.is_some()
        && let Some(csp) = parts
            .headers
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
        && !csp.contains("img-src")
        && let Ok(policy) = HeaderValue::try_from(format!("{csp}; img-src data:"))
    {
        parts
            .headers
            .insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    Response::from_parts(parts, Body::from(page))
}

#[derive(Deserialize)]
struct Theme {
    revision: i64,
}

async fn theme(
    State(site): State<Site>,
    Query(query): Query<Theme>,
) -> Result<impl IntoResponse, StatusCode> {
    let version = site.read().await?;
    let look = version
        .appearance
        .filter(|v| version.revision == query.revision && v.validate())
        .ok_or(StatusCode::NOT_FOUND)?;
    let css = format!(
        ":root {{--deep:{};--punch:{};}}\n{}",
        look.primary,
        look.highlight,
        include_str!("../assets/appearance.css")
    );
    Ok((
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, no-store"),
        ],
        css,
    ))
}

pub(crate) async fn with_appearance(
    router: Router,
    core: Store,
    licenses: Licenses,
) -> anyhow::Result<Router> {
    let mut tx = core.postgres().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS oe_appearance(
        singleton boolean PRIMARY KEY CHECK(singleton),
        revision bigint NOT NULL CHECK(revision>0),
        appearance jsonb
    )",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let site = Site { core, licenses };
    let settings = Router::new()
        .route("/api/v1/enterprise/appearance", get(inspect).post(publish))
        .route("/assets/appearance.css", get(theme))
        .route(
            "/assets/desk-title.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../assets/desk-title.js"),
                )
            }),
        )
        .route(
            "/assets/appearance.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../assets/appearance.js"),
                )
            }),
        )
        .layer(DefaultBodyLimit::max(132_000))
        .with_state(site.clone());
    Ok(router
        .layer(middleware::from_fn_with_state(site, render))
        .merge(settings))
}
