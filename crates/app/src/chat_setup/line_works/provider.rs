//! LINE WORKS v1.0. The operator token goes only to the fixed API origin.
//! Never log provider bodies or follow redirects, including on GET.
use super::{API, Plan};
use reqwest::{Client, RequestBuilder, StatusCode, header};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use zeroize::Zeroizing;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Operator {
    domain_id: i64,
    user_id: String,
    is_administrator: bool,
    is_pending: bool,
    is_awaiting: bool,
    is_suspended: bool,
    is_deleted: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    bot_id: i64,
    bot_name: String,
    #[serde(default)]
    i18n_bot_names: Vec<Alias>,
}

#[derive(Deserialize)]
struct Alias {
    #[serde(rename = "botName")]
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Metadata {
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bots {
    bots: Vec<Summary>,
    response_meta_data: Option<Metadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Domain {
    domain_id: i64,
    visible: bool,
    allow_to_selected_member: bool,
}

impl Domain {
    fn restricted(&self, domain: i64) -> bool {
        self.domain_id == domain && !self.visible && self.allow_to_selected_member
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Domains {
    domains: Vec<Domain>,
    response_meta_data: Option<Metadata>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Members {
    members: Vec<String>,
    response_meta_data: Option<Metadata>,
}

#[derive(Deserialize)]
struct Created {
    #[serde(rename = "botId")]
    id: i64,
}

pub(super) struct Api<'a> {
    client: Client,
    root: &'a str,
}

async fn response<T: DeserializeOwned>(req: RequestBuilder, status: StatusCode) -> Option<T> {
    let mut reply = req.send().await.ok()?;
    if reply.status() != status {
        return None;
    }
    let mut data = Zeroizing::new(Vec::new());
    while let Some(chunk) = reply.chunk().await.ok()? {
        if data.len() + chunk.len() > 512 * 1024 {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&data).ok()
}

impl<'a> Api<'a> {
    pub(super) async fn connect(root: &'a str, token: &str, plan: &Plan) -> Option<Self> {
        if root != API
            && !(cfg!(test)
                && root
                    .strip_prefix("http://127.0.0.1:")
                    .is_some_and(|s| s.parse::<u16>().is_ok_and(|n| n != 0)))
        {
            return None;
        }
        let raw = Zeroizing::new(format!("Bearer {token}"));
        let mut auth = header::HeaderValue::from_str(&raw).ok()?;
        auth.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, auth);
        let client = Client::builder()
            .default_headers(headers)
            .https_only(root == API)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(Duration::from_secs(8))
            .build()
            .ok()?;
        let api = Self { client, root };
        // See /jp/docs/appendix#about-resourceid. Both identifiers are
        // globally unique; never infer a tenant from an email or an OAuth hint.
        let me: Operator = response(api.get("/users/me"), StatusCode::OK).await?;
        (me.domain_id == plan.domain_id
            && me.user_id == plan.operator_id
            && me.is_administrator
            && !me.is_pending
            && !me.is_awaiting
            && !me.is_suspended
            && !me.is_deleted)
            .then_some(api)
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}{path}", self.root))
    }

    /// Return a single unambiguous canonical name match, after checking
    /// every page. Also reject conflicts with localized display names.
    pub(super) async fn lookup(&self, name: &str) -> Option<Option<i64>> {
        let mut ids = HashSet::new();
        let mut cursors = HashSet::new();
        let mut found = None;
        let mut cursor = None;
        let name_lower = name.to_lowercase();
        for _ in 0..10 {
            let mut req = self.get("/bots").query(&[("count", 100)]);
            if let Some(value) = cursor {
                req = req.query(&[("cursor", value)]);
            }
            let page: Bots = response(req, StatusCode::OK).await?;
            if page.bots.len() > 100 {
                return None;
            }
            for bot in page.bots {
                if bot.bot_id <= 0
                    || !ids.insert(bot.bot_id)
                    || ids.len() > 300
                    || bot.bot_name.trim().is_empty()
                {
                    return None;
                }
                if bot.bot_name.trim().to_lowercase() == name_lower
                    || bot
                        .i18n_bot_names
                        .iter()
                        .any(|entry| entry.name.trim().to_lowercase() == name_lower)
                {
                    if found.is_some() || bot.bot_name != name {
                        return None;
                    }
                    found = Some(bot.bot_id);
                }
            }
            let Some(next) = page.response_meta_data.and_then(|m| m.next_cursor) else {
                if found.is_none() && ids.len() == 300 {
                    return None;
                }
                return Some(found);
            };
            if !(1..=4096).contains(&next.len())
                || !next.bytes().all(|c| c.is_ascii_graphic())
                || !cursors.insert(next.clone())
            {
                return None;
            }
            cursor = Some(next);
        }
        None
    }

    pub(super) async fn matches(&self, bot: i64, expected: &Value) -> Option<()> {
        let mut details: Value =
            response(self.get(&format!("/bots/{bot}")), StatusCode::OK).await?;
        let fields = details.as_object_mut()?;
        if fields.remove("botId")?.as_i64() != Some(bot) {
            return None;
        }
        fields.remove("createdTime");
        fields.remove("modifiedTime");
        for extra in [
            "subadministrators",
            "i18nBotNames",
            "i18nDescriptions",
            "i18nPhotoUrls",
        ] {
            if fields
                .get(extra)
                .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty))
            {
                fields.remove(extra);
            }
        }
        for empty in ["callbackUrl", "defaultRichmenuId"] {
            if fields.get(empty).is_some_and(|v| v.is_null() || v == "") {
                fields.remove(empty);
            }
        }
        (details == *expected).then_some(())
    }

    // The only allowed states are zero domains, or exactly this one domain
    // hidden with selected-member access and no grants. A nonterminal page
    // cannot prove either state.
    pub(super) async fn domain_state(&self, bot: i64, domain: i64) -> Option<bool> {
        let path = format!("/bots/{bot}/domains");
        let page: Domains =
            response(self.get(&path).query(&[("count", 100)]), StatusCode::OK).await?;
        if page
            .response_meta_data
            .and_then(|m| m.next_cursor)
            .is_some()
        {
            return None;
        }
        match page.domains.as_slice() {
            [] => Some(false),
            [one] if one.restricted(domain) => {
                let path = format!("{path}/{domain}/members");
                let members: Members =
                    response(self.get(&path).query(&[("count", 100)]), StatusCode::OK).await?;
                (members.members.is_empty()
                    && members
                        .response_meta_data
                        .and_then(|m| m.next_cursor)
                        .is_none())
                .then_some(true)
            }
            _ => None,
        }
    }
    pub(super) async fn register(&self, body: &Value) -> Option<i64> {
        let created: Created = response(
            self.client.post(format!("{}/bots", self.root)).json(body),
            StatusCode::CREATED,
        )
        .await?;
        (created.id > 0).then_some(created.id)
    }
    pub(super) async fn enable(&self, bot: i64, domain: i64, body: &Value) -> Option<()> {
        let url = format!("{}/bots/{bot}/domains/{domain}", self.root);
        let saved: Domain = response(self.client.post(url).json(body), StatusCode::CREATED).await?;
        saved.restricted(domain).then_some(())
    }
}
