//! Endpoints and identity fields follow the Cliq v2 Users and v3 Bots
//! definitions. The v3 OpenAPI path uses b- before the numeric wire ID.
use super::{Plan, Region, numeric, subject};
use reqwest::{Client, RequestBuilder, StatusCode, header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use zeroize::Zeroizing;

#[derive(Deserialize)]
struct Account {
    sub: String,
    email: String,
    email_verified: bool,
}

#[derive(Deserialize)]
struct Profile {
    data: User,
}

#[derive(Deserialize)]
struct User {
    id: String,
    email_id: String,
    status: String,
    organization_id: String,
}

#[derive(Serialize)]
pub(super) struct Identity {
    region: Region,
    operator_id: String,
    organization_id: String,
    operator_subject: String,
}

impl Identity {
    pub(super) fn matches(&self, plan: &Plan) -> bool {
        self.operator_id == plan.operator_id
            && self.organization_id == plan.organization_id
            && self.operator_subject == plan.operator_subject
            && self.region.suffix() == plan.region.suffix()
    }
}

#[derive(Deserialize, Serialize, Clone, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Bot {
    pub id: String,
    pub unique_name: String,
}

impl Bot {
    fn valid(&self) -> bool {
        numeric(&self.id)
            && (1..=128).contains(&self.unique_name.len())
            && self
                .unique_name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    }
}

#[derive(Deserialize)]
struct Summary {
    id: String,
    unique_name: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Page {
    url: String,
    #[serde(rename = "type")]
    kind: String,
    next_token: Option<String>,
    #[serde(rename = "sync_token")]
    _sync: Option<String>,
    #[serde(default)]
    deleted: Vec<String>,
    data: Vec<Summary>,
}

#[derive(Deserialize)]
struct Member {
    user_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscribers {
    #[serde(rename = "type")]
    kind: String,
    url: String,
    next_token: Option<String>,
    #[serde(rename = "sync_token")]
    _sync: Option<String>,
    data: Vec<Member>,
}

#[derive(Deserialize)]
struct Creator {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    unique_name: String,
    name: String,
    description: String,
    scope: String,
    #[serde(default)]
    team_ids: Vec<Value>,
    #[serde(default)]
    status_messages: Vec<Value>,
    channel_participation: Vec<Value>,
    calls: String,
    handlers: Vec<Value>,
    creator: Creator,
    execution_type: String,
    status: String,
    #[serde(rename = "type")]
    kind: String,
    default: bool,
    subscriber_count: usize,
}

#[derive(Deserialize)]
struct Detail {
    url: String,
    #[serde(rename = "type")]
    kind: String,
    data: Record,
}

impl Record {
    fn binding(&self) -> Option<Bot> {
        let bot = Bot {
            id: self.id.clone(),
            unique_name: self.unique_name.clone(),
        };
        bot.valid().then_some(bot)
    }

    fn matches(&self, plan: &Plan) -> bool {
        self.name == plan.name
            && self.description == plan.description
            && self.creator.id == plan.operator_id
            && matches!(self.scope.as_str(), "personal" | "private")
            && self.team_ids.is_empty()
            && self.status_messages.is_empty()
            && self.channel_participation.is_empty()
            && self.calls == "disabled"
            && self.execution_type == "deluge"
            && self.handlers.is_empty()
            && self.kind == "custom"
            && !self.default
            && self.status == "enabled"
            && self.subscriber_count <= 1
    }
}

pub(super) struct Api {
    client: Client,
    accounts: String,
    cliq: String,
    region: Region,
}

async fn read<T: DeserializeOwned>(request: RequestBuilder) -> Option<T> {
    let mut response = request.send().await.ok()?;
    if response.status() != StatusCode::OK {
        return None;
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.ok()? {
        if body.len() + chunk.len() > 512 * 1024 {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    // A provider error may echo the input or include tokens. Do not print it.
    serde_json::from_slice(&body).ok()
}

impl Api {
    pub(super) fn new(region: Region, token: &str, fixture: Option<&str>) -> Option<Self> {
        let (accounts, cliq) = match fixture {
            None => (region.accounts(), region.cliq()),
            Some(origin)
                if cfg!(test)
                    && origin
                        .strip_prefix("http://127.0.0.1:")
                        .is_some_and(|port| port.parse::<u16>().is_ok_and(|p| p > 0)) =>
            {
                (origin.into(), origin.into())
            }
            Some(_) => return None,
        };
        let bytes = Zeroizing::new(format!("Bearer {token}"));
        let mut authorization = header::HeaderValue::from_str(&bytes).ok()?;
        authorization.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, authorization);
        let client = Client::builder()
            .default_headers(headers)
            .https_only(fixture.is_none())
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .ok()?;
        Some(Self {
            region,
            client,
            accounts,
            cliq,
        })
    }

    pub(super) async fn identity(&self, operator: &str) -> Option<Identity> {
        if !numeric(operator) {
            return None;
        }
        let account: Account = read(
            self.client
                .get(format!("{}/oauth/v2/userinfo", self.accounts)),
        )
        .await?;
        if !subject(&account.sub)
            || !account.email_verified
            || account.email.trim() != account.email
            || !account
                .email
                .split_once('@')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
        {
            return None;
        }
        let Profile { data: user } = read(
            self.client
                .get(format!("{}/api/v2/users/{operator}", self.cliq)),
        )
        .await?;
        // The opaque subject is not a ZUID. Compare a verified address only
        // within this exchange, never as the saved identity or the only proof.
        if user.id != operator
            || !numeric(&user.organization_id)
            || user.status != "active"
            || user.email_id != account.email
        {
            return None;
        }
        Some(Identity {
            region: self.region,
            operator_id: user.id,
            organization_id: user.organization_id,
            operator_subject: account.sub,
        })
    }

    pub(super) async fn lookup(&self, plan: &Plan) -> Option<Option<Bot>> {
        let mut match_by_name = None;
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        let mut cursors = HashSet::new();
        let mut next = None;
        let name = plan.name.to_lowercase();
        for _ in 0..15 {
            let mut req = self
                .client
                .get(format!("{}/api/v3/bots", self.cliq))
                .query(&[("limit", 50)]);
            if let Some(cursor) = next {
                req = req.query(&[("next_token", cursor)]);
            }
            let page: Page = read(req).await?;
            if page.url != "/api/v3/bots"
                || page.kind != "bot"
                || page.data.len() > 50
                || !page.deleted.is_empty()
            {
                return None;
            }
            for entry in page.data {
                let bot = Bot {
                    id: entry.id,
                    unique_name: entry.unique_name,
                };
                if !bot.valid()
                    || entry.name.trim().is_empty()
                    || !ids.insert(bot.id.clone())
                    || !names.insert(bot.unique_name.to_lowercase())
                {
                    return None;
                }
                if entry.name.trim().to_lowercase() == name
                    || bot.unique_name.to_lowercase() == name
                {
                    if match_by_name.is_some() || entry.name != plan.name {
                        return None;
                    }
                    match_by_name = Some(bot);
                }
            }
            let Some(cursor) = page.next_token else {
                return Some(match_by_name);
            };
            if !(1..=100).contains(&cursor.len())
                || !cursor.bytes().all(|b| b.is_ascii_graphic())
                || !cursors.insert(cursor.clone())
            {
                return None;
            }
            next = Some(cursor);
        }
        None
    }

    pub(super) async fn create(&self, request: &Value, plan: &Plan) -> Option<Bot> {
        let record: Detail = read(
            self.client
                .post(format!("{}/api/v3/bots", self.cliq))
                .json(request),
        )
        .await?;
        if record.url != "/api/v3/bots" || record.kind != "bot" || !record.data.matches(plan) {
            return None;
        }
        record.data.binding()
    }

    pub(super) async fn verify(&self, bot: &Bot, plan: &Plan) -> Option<()> {
        if !bot.valid() {
            return None;
        }
        let path = format!("/api/v3/bots/b-{}", bot.id);
        let url = format!("{}{path}", self.cliq);
        let record: Detail = read(self.client.get(&url)).await?;
        if record.url != path
            || record.kind != "bot"
            || record.data.binding()?.ne(bot)
            || !record.data.matches(plan)
        {
            return None;
        }
        // A personal bot can later be shared. Check the actual subscriber
        // list too; never accept a count without the corresponding identity.
        let members: Subscribers = read(
            self.client
                .get(format!("{url}/subscribers"))
                .query(&[("limit", 2)]),
        )
        .await?;
        // Cliq accepts a prefixed ID, numeric ID or permanent name. Any
        // returned path must still refer to this exact registration.
        let same_bot = members.url == format!("{path}/subscribers")
            || members.url == format!("/api/v3/bots/{}/subscribers", bot.id)
            || members.url == format!("/api/v3/bots/{}/subscribers", bot.unique_name);
        (same_bot
            && members.kind == "bot_subscriber"
            && members.next_token.is_none()
            && members.data.len() == record.data.subscriber_count
            && members.data.iter().all(|p| p.user_id == plan.operator_id))
        .then_some(())
    }
}
