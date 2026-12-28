//! The only non-GET is Mattermost's read-only GetTeamMembersByIds query.
use openemployee_store::mattermost::{Failure, Lease, Message, Plan, identifier};
use reqwest::{
    Client, RequestBuilder, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde_json::Value;
use std::{collections::BTreeSet, time::Duration};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Failure>;

#[derive(Clone)]
pub(crate) struct Provider {
    client: Client,
    #[cfg(test)]
    pub fixture: Option<String>,
}

impl Provider {
    pub fn new() -> Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(8))
            .https_only(!cfg!(test))
            .build()
            .map_err(|_| Failure::Unavailable)?;
        Ok(Self {
            client,
            #[cfg(test)]
            fixture: None,
        })
    }
    pub fn access<'a>(&'a self, plan: &'a Plan, token: &str) -> Result<Access<'a>> {
        let mut bytes = Zeroizing::new(b"Bearer ".to_vec());
        bytes.extend_from_slice(token.as_bytes());
        let mut auth = HeaderValue::from_bytes(&bytes).map_err(|_| Failure::Authority)?;
        auth.set_sensitive(true);
        let base = plan.approved_server.as_str();
        #[cfg(test)]
        let base = self.fixture.as_deref().unwrap_or(base);
        Ok(Access {
            client: &self.client,
            base,
            plan,
            auth,
        })
    }
}

pub(crate) struct Access<'a> {
    client: &'a Client,
    base: &'a str,
    plan: &'a Plan,
    auth: HeaderValue,
}

fn require(verified: bool) -> Result<()> {
    if verified {
        Ok(())
    } else {
        Err(Failure::Authority)
    }
}

impl Access<'_> {
    /// UUID-like post IDs are not ordered. The provider's "after" filter
    /// uses a strict timestamp comparison and "since" can silently truncate.
    /// Walk bounded newest-first pages, sort ties locally and recheck the head.
    pub async fn window(&self, lease: &Lease) -> Result<Vec<Message>> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let mut head = Vec::new();
        let mut previous = i64::MAX;
        for page in 0..4 {
            let data = self.posts(lease.channel(), page).await?;
            let order = data["order"].as_array().ok_or(Failure::Conflict)?;
            let posts = data["posts"].as_object().ok_or(Failure::Conflict)?;
            if order.len() > 100
                || data["first_inaccessible_post_time"]
                    .as_i64()
                    .is_some_and(|t| t > lease.lower_ms())
            {
                return Err(Failure::Backlog);
            }
            if page == 0 {
                head = order.clone();
            }
            let mut oldest = i64::MAX;
            for value in order {
                let id = value
                    .as_str()
                    .filter(|id| identifier(id))
                    .ok_or(Failure::Conflict)?;
                if !seen.insert(id.to_owned()) {
                    return Err(Failure::Unavailable);
                }
                let post = posts.get(id).ok_or(Failure::Conflict)?;
                require(post["id"] == id && post["channel_id"] == lease.channel())?;
                let created = post["create_at"]
                    .as_i64()
                    .filter(|t| *t > 0)
                    .ok_or(Failure::Conflict)?;
                if created > previous {
                    return Err(Failure::Unavailable);
                }
                oldest = oldest.min(created);
                if created <= lease.lower_ms() || created > lease.upper_ms() {
                    continue;
                }
                if let Some(text) = plain(post, lease)? {
                    found.push(Message {
                        event: id.into(),
                        created_ms: created,
                        text: text.to_owned(),
                    });
                }
            }
            previous = oldest;
            if oldest <= lease.lower_ms() || (order.len() < 100 && data["prev_post_id"] == "") {
                if page != 0
                    && self.posts(lease.channel(), 0).await?["order"].as_array() != Some(&head)
                {
                    return Err(Failure::Unavailable);
                }
                found.sort_by(|a, b| (a.created_ms, &a.event).cmp(&(b.created_ms, &b.event)));
                return Ok(found);
            }
            if order.len() != 100 {
                return Err(Failure::Backlog);
            }
        }
        Err(Failure::Backlog)
    }

    async fn posts(&self, channel: &str, page: u8) -> Result<Value> {
        self.read(self.get(&format!("channels/{channel}/posts?page={page}&per_page=100&skipFetchThreads=true&collapsedThreads=false")),4*1024*1024).await
    }

    pub async fn confirm(&self, lease: &Lease, message: &Message) -> Result<()> {
        let post = self.object(&format!("posts/{}", message.event)).await?;
        require(post["id"] == message.event && post["channel_id"] == lease.channel())?;
        if post["create_at"] != message.created_ms
            || plain(&post, lease)? != Some(message.text.as_str())
        {
            return Err(Failure::Unavailable);
        }
        Ok(())
    }

    async fn read(&self, request: RequestBuilder, limit: usize) -> Result<Value> {
        let mut response = request
            .header(AUTHORIZATION, self.auth.clone())
            .send()
            .await
            .map_err(|_| Failure::Unavailable)?;
        match response.status() {
            StatusCode::OK => (),
            code if code == StatusCode::TOO_MANY_REQUESTS || code.is_server_error() => {
                return Err(Failure::Unavailable);
            }
            _ => return Err(Failure::Authority),
        }
        let mut bytes = Zeroizing::new(Vec::new());
        while let Some(part) = response.chunk().await.map_err(|_| Failure::Unavailable)? {
            if bytes.len() + part.len() > limit {
                return Err(Failure::Backlog);
            }
            bytes.extend_from_slice(&part);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failure::Conflict)
    }

    fn get(&self, path: &str) -> RequestBuilder {
        self.client.get(format!("{}/api/v4/{path}", self.base))
    }

    async fn object(&self, path: &str) -> Result<Value> {
        self.read(self.get(path), 128 * 1024).await
    }

    pub async fn identity(&self) -> Result<()> {
        let me = self.object("users/me").await?;
        require(
            me["id"] == self.plan.bot_id
                && me["delete_at"] == 0
                && me["is_bot"] == true
                && me["roles"] == "system_user"
                && local(&me["remote_id"]),
        )?;
        let team = self
            .object(&format!("teams/{}", self.plan.remote_team))
            .await?;
        require(team["id"] == self.plan.remote_team && team["delete_at"] == 0)?;
        self.team_members(&[&self.plan.bot_id]).await
    }

    async fn team_members(&self, expected: &[&str]) -> Result<()> {
        // Individual GetTeamMember can return soft-deleted membership with
        // a hidden deletion timestamp. This exact-ID list excludes deleted
        // rows before the server masks another user's roles and timestamps.
        let members = self
            .read(
                self.client
                    .post(format!(
                        "{}/api/v4/teams/{}/members/ids",
                        self.base, self.plan.remote_team
                    ))
                    .json(expected),
                64 * 1024,
            )
            .await?;
        let rows = members.as_array().ok_or(Failure::Authority)?;
        require(
            rows.len() == expected.len()
                && expected.iter().all(|id| {
                    rows.iter().any(|row| {
                        row["team_id"] == self.plan.remote_team
                            && row["user_id"] == *id
                            && row["scheme_guest"] == false
                            && (row["delete_at"] == 0
                                || (*id != self.plan.bot_id
                                    && row["delete_at"] == -1
                                    && row["roles"] == ""))
                    })
                }),
        )
    }

    pub async fn audience(&self, lease: &Lease) -> Result<()> {
        let bot = &self.plan.bot_id;
        let actor = lease.actor();
        let channel = lease.channel();
        self.identity().await?;
        let person = self.object(&format!("users/{actor}")).await?;
        require(
            person["id"] == actor
                && person["delete_at"] == 0
                && local(&person["remote_id"])
                && person.get("is_bot").is_none_or(|flag| flag == false)
                && person["roles"].as_str().is_some_and(|roles| {
                    roles
                        .split_ascii_whitespace()
                        .any(|role| role == "system_user")
                        && !roles
                            .split_ascii_whitespace()
                            .any(|role| role == "system_guest")
                }),
        )?;
        self.team_members(&[bot, actor]).await?;
        let room = self.object(&format!("channels/{channel}")).await?;
        let mut pair = [bot.as_str(), actor];
        pair.sort_unstable();
        require(
            room["id"] == channel
                && room["type"] == "D"
                && room["team_id"] == ""
                && room["name"] == pair.join("__")
                && room["delete_at"] == 0
                && room
                    .get("shared")
                    .is_some_and(|flag| flag.is_null() || flag == false),
        )?;
        let members = self
            .object(&format!("channels/{channel}/members?page=0&per_page=3"))
            .await?;
        let rows = members.as_array().ok_or(Failure::Authority)?;
        require(
            rows.len() == 2
                && pair.iter().all(|id| {
                    rows.iter().any(|row| {
                        row["channel_id"] == channel
                            && row["user_id"] == *id
                            && row["scheme_guest"] == false
                    })
                }),
        )
    }
}

fn local(remote: &Value) -> bool {
    remote.is_null() || remote == ""
}

/// Ignore non-commands rather than letting a bot post, integration, quote
/// or edited message acquire the mapped employee's authority.
fn plain<'a>(post: &'a Value, lease: &Lease) -> Result<Option<&'a str>> {
    if post["type"] != ""
        || post["root_id"] != ""
        || post["original_id"] != ""
        || post["edit_at"] != 0
        || post["delete_at"] != 0
        || post["user_id"] == lease.plan().bot_id
        || !local(&post["remote_id"])
    {
        return Ok(None);
    }
    require(post["user_id"] == lease.actor())?;
    let Some(props) = post["props"].as_object() else {
        return Ok(None);
    };
    if props
        .iter()
        .any(|(k, v)| k != "current_team_id" || v != &lease.plan().remote_team)
        || !post
            .get("file_ids")
            .is_some_and(|ids| ids.is_null() || ids.as_array().is_some_and(Vec::is_empty))
        || post
            .get("message_source")
            .is_some_and(|source| source != &post["message"])
    {
        return Ok(None);
    }
    let Some(text) = post["message"].as_str() else {
        return Err(Failure::Conflict);
    };
    if text.trim().is_empty() || text.len() > 16_384 || text.contains('\0') {
        return Ok(None);
    }
    Ok(Some(text))
}
