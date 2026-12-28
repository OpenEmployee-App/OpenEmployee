//! First-time chat setup adds both mappings together. Reassignments stay
//! separate: silently replacing either side could redirect other people's work.
use crate::{
    Error, Human, Store,
    slack_setup::slack_id,
    work::{Tx, current_human, log},
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(test)]
mod tests;

pub(crate) mod direct;
mod receipts;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub connection: Uuid,
    pub actor: String,
    pub employee: Uuid,
    pub conversation: String,
    pub seat: Uuid,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct ChatApp {
    id: Uuid,
    label: String,
    provider: String,
    realm: String,
    team_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audience: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    application_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    command_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot_jid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    line_bot_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matrix_room: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matrix_sender: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    matrix_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rocket_channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rocket_post_as: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rocket_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cliq_chat: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cliq_extension: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cliq_digest: Option<String>,
}

const APPS: &str =
    "SELECT c.id,c.label,c.provider,c.team_id,g.project_number,
     coalesce(g.audience,w.audience,z.audience,l.audience,d.audience,x.audience,r.audience,q.audience,CASE WHEN m.connection_id IS NOT NULL THEN c.endpoint END) AS audience,
     coalesce(s.workspace,t.tenant::text,g.domain_id,w.org_id,m.remote_team,z.account_id,l.domain_id::text,d.guild_id,x.server_name,r.server_origin,q.organization_id) AS realm,z.bot_jid,
     q.chat_id AS cliq_chat,q.extension_id AS cliq_extension,q.digest AS cliq_digest,
     r.channel_id AS rocket_channel,r.post_as_id AS rocket_post_as,r.digest AS rocket_digest,
     x.room_id AS matrix_room,x.sender AS matrix_sender,x.digest AS matrix_digest,
     d.application_id, d.command_id,
     l.bot_id AS line_bot_id
    FROM connections c
    LEFT JOIN slack_ingress s ON c.id=s.connection_id AND c.provider='slack'
    LEFT JOIN slack_app_setups a ON s.connection_id=a.id
    LEFT JOIN teams_ingress t ON c.id=t.connection_id AND c.provider='teams'
    LEFT JOIN google_chat_ingress g ON c.id=g.connection_id AND c.provider='google_chat'
    LEFT JOIN webex_ingress w ON c.id=w.connection_id AND c.provider='webex' AND w.state='ready' AND c.secret IS NOT NULL
    LEFT JOIN zoom_chat_ingress z ON c.id=z.connection_id AND c.provider='zoom_chat' AND c.secret IS NOT NULL
    LEFT JOIN mattermost_ingress m ON c.id=m.connection_id AND c.provider='mattermost' AND c.secret IS NOT NULL
    LEFT JOIN line_works_ingress l ON c.id=l.connection_id AND c.provider='line_works' AND c.secret IS NOT NULL
    LEFT JOIN discord_ingress d ON c.id=d.connection_id AND c.provider='discord' AND c.team_id IS NOT NULL
    LEFT JOIN matrix_ingress x ON c.id=x.connection_id AND c.provider='matrix' AND c.team_id IS NOT NULL
        AND c.endpoint=x.audience AND x.retired_at IS NULL
    LEFT JOIN rocket_chat_ingress r ON c.id=r.connection_id AND c.provider='rocket_chat' AND c.team_id IS NOT NULL
        AND c.endpoint=r.server_origin AND r.retired_at IS NULL
    LEFT JOIN cliq_ingress q ON c.id=q.connection_id AND c.provider='zoho_cliq' AND c.team_id IS NOT NULL
        AND c.endpoint='https://cliq.zoho.com' AND q.retired_at IS NULL
    WHERE c.enabled AND (q.connection_id IS NOT NULL OR r.connection_id IS NOT NULL OR x.connection_id IS NOT NULL OR d.connection_id IS NOT NULL OR l.connection_id IS NOT NULL OR z.connection_id IS NOT NULL OR m.connection_id IS NOT NULL OR w.connection_id IS NOT NULL OR t.connection_id IS NOT NULL OR g.connection_id IS NOT NULL OR
        (s.connection_id IS NOT NULL AND (a.id IS NULL OR a.state='installed')))";

pub(crate) fn public_origin(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    url.scheme() == "https"
        && url.origin().ascii_serialization() == origin
        && url.port().is_none()
        && url.domain().is_some_and(|host| {
            host.contains('.')
                && !host.ends_with(".localhost")
                && host.len() <= 253
                && host.split('.').all(|label| {
                    !label.is_empty()
                        && label.len() <= 63
                        && !label.starts_with('-')
                        && !label.ends_with('-')
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
        })
}

pub(crate) async fn admin(tx: &mut Tx<'_>, human: &Human) -> Result<(), Error> {
    if human.session.is_none() || current_human(tx, human).await? != "admin" {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    pub async fn chat_apps(&self, human: &Human) -> Result<Vec<ChatApp>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let apps = sqlx::QueryBuilder::new(APPS)
            .push(" ORDER BY c.provider,c.label,c.id")
            .build_query_as()
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(apps)
    }

    pub async fn chat_route(
        &self,
        human: &Human,
        mut route: Route,
        confirm: Option<&str>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let app: ChatApp = sqlx::QueryBuilder::new(APPS)
            .push(" AND c.id=")
            .push_bind(route.connection)
            .push(" FOR UPDATE OF c")
            .build_query_as()
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let provider = route.validate(&app.provider)?;
        if matches!(provider, Provider::Cliq) && app.cliq_chat.as_ref() != Some(&route.conversation)
        {
            return Err(Error::Invalid("Use the approved Cliq chat ID."));
        }
        if matches!(provider, Provider::Rocket)
            && (app.rocket_channel.as_ref() != Some(&route.conversation)
                || app.rocket_post_as.as_ref() == Some(&route.actor))
        {
            return Err(Error::Invalid(
                "Use the configured Rocket.Chat channel and an employee account.",
            ));
        }
        if matches!(provider, Provider::Matrix)
            && (app.matrix_room.as_ref() != Some(&route.conversation)
                || !crate::matrix::employee(&route.actor, &app.realm)
                || app.matrix_sender.as_ref() == Some(&route.actor))
        {
            return Err(Error::Invalid(
                "Use the approved Matrix room and a local employee ID.",
            ));
        }
        if matches!(provider, Provider::Discord)
            && [&route.actor, &route.conversation].iter().any(|value| {
                **value == app.realm
                    || app.application_id.as_ref() == Some(*value)
                    || app.command_id.as_ref() == Some(*value)
            })
        {
            return Err(Error::Invalid(
                "Discord member and channel must be distinct from the app, server and command",
            ));
        }
        if matches!(provider, Provider::Mattermost)
            && sqlx::query_scalar::<_, bool>(
                "SELECT bot_id=$2 FROM mattermost_ingress WHERE connection_id=$1 FOR SHARE",
            )
            .bind(route.connection)
            .bind(&route.actor)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::Invalid("Mattermost requester must be a human"));
        }
        if app
            .bot_jid
            .as_deref()
            .is_some_and(|bot| bot.eq_ignore_ascii_case(&route.conversation))
        {
            return Err(Error::Invalid("Zoom employee JID"));
        }
        let (person,worker,team,paused,allowed,link_revision):(String,String,String,bool,bool,Uuid)=sqlx::query_as(
            "SELECT p.name,s.name,t.label,s.paused,(s.company_requests OR seat_request_granted(s.id,p.id)),p.identity_revision
            FROM seats s JOIN teams t ON t.id=s.team_id JOIN principals w ON w.id=s.principal_id
            CROSS JOIN principals p WHERE s.id=$1 AND p.id=$2 AND p.kind IN ('employee','admin')
            AND p.enabled AND w.enabled AND ($3::uuid IS NULL OR s.team_id=$3) FOR SHARE OF s,w,p,t")
            .bind(route.seat).bind(route.employee).bind(app.team_id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        if !allowed {
            return Err(Error::Conflict(
                "This employee cannot request work from this worker. Check requester access first.",
            ));
        }
        let review = json!({"app":app,"route":route,"employee":person,"worker":worker,
            "team":team,"paused":paused});
        // An unchanged name and route do not prove continuous employment.
        let digest = sha256(&canonical_json(&json!([link_revision, review])));
        if confirm.is_some_and(|expected| expected != digest) {
            return Err(Error::Conflict(
                "Chat setup changed. Review both links again.",
            ));
        }
        let (linked, routed) = route.current(&mut tx, provider).await?;
        if confirm.is_some() && !(linked && routed) {
            route.add(&mut tx, provider).await?;
            log(
                &mut tx,
                human.id(),
                None,
                "chat.intake_linked",
                json!({
                    "connection":app.id,"provider":app.provider,"employee":route.employee,
                    "seat":route.seat,"new_actor":!linked,"new_route":!routed,"digest":digest
                }),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(
            json!({"review":review,"digest":digest,"linked":linked || confirm.is_some(),
            "routed":routed || confirm.is_some()}),
        )
    }
}

#[derive(Clone, Copy)]
enum Provider {
    Cliq,
    Discord,
    Matrix,
    Rocket,
    Slack,
    Teams(Uuid),
    Google,
    Webex,
    Mattermost,
    Zoom,
    LineWorks,
}

impl Route {
    fn validate(&mut self, provider: &str) -> Result<Provider, Error> {
        match provider {
            "zoho_cliq" if crate::cliq::numeric(&self.actor) => Ok(Provider::Cliq),
            "rocket_chat"
                if crate::rocket_chat::valid_id(&self.actor) && self.actor != self.conversation =>
            {
                Ok(Provider::Rocket)
            }
            "matrix" => Ok(Provider::Matrix),
            "discord"
                if crate::discord::snowflake(&self.actor)
                    && crate::discord::snowflake(&self.conversation)
                    && self.actor != self.conversation =>
            {
                Ok(Provider::Discord)
            }
            "line_works"
                if self.actor == self.conversation && crate::line_works::user_id(&self.actor) =>
            {
                Ok(Provider::LineWorks)
            }
            "mattermost"
                if crate::mattermost::identifier(&self.actor)
                    && crate::mattermost::identifier(&self.conversation) =>
            {
                Ok(Provider::Mattermost)
            }
            "zoom_chat" if crate::zoom_chat::personal_pair(&self.actor, &self.conversation) => {
                Ok(Provider::Zoom)
            }
            "webex"
                if crate::webex::identifier(&self.actor)
                    && crate::webex::identifier(&self.conversation) =>
            {
                Ok(Provider::Webex)
            }
            "google_chat"
                if crate::google_chat::user(&self.actor)
                    && crate::google_chat::space(&self.conversation) =>
            {
                Ok(Provider::Google)
            }
            "slack"
                if ['U', 'W'].iter().any(|p| slack_id(&self.actor, *p))
                    && ['C', 'G'].iter().any(|p| slack_id(&self.conversation, *p)) =>
            {
                Ok(Provider::Slack)
            }
            "teams"
                if !self.conversation.is_empty()
                    && self.conversation.len() <= 512
                    && self.conversation.trim() == self.conversation
                    && !self.conversation.chars().any(char::is_control) =>
            {
                let id = Uuid::parse_str(&self.actor)
                    .ok()
                    .filter(|id| !id.is_nil())
                    .ok_or(Error::Invalid("Entra object ID"))?;
                self.actor = id.to_string();
                Ok(Provider::Teams(id))
            }
            _ => Err(Error::Invalid("chat member or conversation ID")),
        }
    }

    async fn current(&self, tx: &mut Tx<'_>, provider: Provider) -> Result<(bool, bool), Error> {
        let (employee,seat):(Option<Uuid>,Option<Uuid>)=match provider {
            Provider::Google | Provider::Webex | Provider::Mattermost | Provider::Zoom | Provider::LineWorks | Provider::Discord | Provider::Matrix | Provider::Rocket | Provider::Cliq=>{
                let sql = if matches!(provider,Provider::Cliq) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM cliq_command_routes
                     WHERE connection_id=$1 AND external_actor=$2 AND conversation=$3 FOR SHARE"
                } else if matches!(provider,Provider::Rocket) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM rocket_chat_routes
                     WHERE connection_id=$1 AND external_actor=$2 AND conversation=$3 FOR SHARE"
                } else if matches!(provider,Provider::Matrix) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM matrix_command_routes
                     WHERE connection_id=$1 AND external_actor=$2 AND conversation=$3 FOR SHARE"
                } else if matches!(provider, Provider::Discord) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM discord_command_routes
                     WHERE connection_id=$1 AND external_actor=$2 AND $3::text IS NOT NULL FOR SHARE"
                } else if matches!(provider, Provider::LineWorks) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM line_works_direct_routes
                     WHERE connection_id=$1 AND external_actor=$2 AND conversation=$3 FOR SHARE"
                } else if matches!(provider, Provider::Zoom) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM zoom_chat_direct_routes
                     WHERE connection_id=$1 AND (external_actor=$2 OR lower(conversation)=lower($3)) FOR SHARE"
                } else if matches!(provider, Provider::Google) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM google_chat_direct_routes
                     WHERE connection_id=$1 AND (external_actor=$2 OR conversation=$3) FOR SHARE"
                } else if matches!(provider,Provider::Mattermost) {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM mattermost_direct_routes
                     WHERE connection_id=$1 AND (external_actor=$2 OR conversation=$3) FOR SHARE"
                } else {
                    "SELECT external_actor,conversation,employee_id,seat_id FROM webex_direct_routes
                     WHERE connection_id=$1 AND (external_actor=$2 OR conversation=$3) FOR SHARE"
                };
                let pair: Option<(String,String,Uuid,Uuid)> =sqlx::query_as(sql)
                    .bind(self.connection).bind(&self.actor).bind(&self.conversation).fetch_optional(&mut **tx).await?;
                match pair {
                    None => (None,None),
                    Some((actor,conversation,employee,seat)) if actor==self.actor && conversation==self.conversation => (Some(employee), Some(seat)),
                    _ => return Err(Error::Conflict("The chat user or conversation is already linked elsewhere.")),
                }
            }
            Provider::Slack=>sqlx::query_as(
                "SELECT (SELECT employee_id FROM slack_actor_links WHERE connection_id=$1 AND external_id=$2 FOR SHARE),
                        (SELECT seat_id FROM slack_intake_routes WHERE connection_id=$1 AND channel=$3 FOR SHARE)")
                .bind(self.connection).bind(&self.actor).bind(&self.conversation).fetch_one(&mut **tx).await?,
            Provider::Teams(actor)=>sqlx::query_as(
                "SELECT (SELECT employee_id FROM teams_actor_links WHERE connection_id=$1 AND object_id=$2 FOR SHARE),
                        (SELECT seat_id FROM teams_intake_routes WHERE connection_id=$1 AND conversation=$3 FOR SHARE)")
                .bind(self.connection).bind(actor).bind(&self.conversation).fetch_one(&mut **tx).await?,
        };
        if employee.is_some_and(|id| id != self.employee) || seat.is_some_and(|id| id != self.seat)
        {
            return Err(Error::Conflict(
                "A different employee or worker is already linked. Review the existing mapping separately.",
            ));
        }
        Ok((employee.is_some(), seat.is_some()))
    }

    async fn add(&self, tx: &mut Tx<'_>, provider: Provider) -> Result<(), Error> {
        match provider {
            Provider::Google
            | Provider::Webex
            | Provider::Mattermost
            | Provider::Zoom
            | Provider::Discord
            | Provider::Matrix
            | Provider::Rocket
            | Provider::Cliq
            | Provider::LineWorks => {
                let sql = if matches!(provider, Provider::Cliq) {
                    "INSERT INTO cliq_command_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::Rocket) {
                    "INSERT INTO rocket_chat_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::Matrix) {
                    "INSERT INTO matrix_command_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::Discord) {
                    "INSERT INTO discord_command_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::LineWorks) {
                    "INSERT INTO line_works_direct_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::Zoom) {
                    "INSERT INTO zoom_chat_direct_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::Google) {
                    "INSERT INTO google_chat_direct_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else if matches!(provider, Provider::Mattermost) {
                    "INSERT INTO mattermost_direct_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                } else {
                    "INSERT INTO webex_direct_routes(connection_id,external_actor,conversation,employee_id,seat_id)
                     VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING"
                };
                sqlx::query(sql)
                    .bind(self.connection)
                    .bind(&self.actor)
                    .bind(&self.conversation)
                    .bind(self.employee)
                    .bind(self.seat)
                    .execute(&mut **tx)
                    .await?;
            }
            Provider::Slack => {
                sqlx::query(
                    "INSERT INTO slack_actor_links(connection_id,external_id,employee_id)
                    VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
                )
                .bind(self.connection)
                .bind(&self.actor)
                .bind(self.employee)
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "INSERT INTO slack_intake_routes(connection_id,channel,seat_id)
                    VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
                )
                .bind(self.connection)
                .bind(&self.conversation)
                .bind(self.seat)
                .execute(&mut **tx)
                .await?;
            }
            Provider::Teams(actor) => {
                sqlx::query(
                    "INSERT INTO teams_actor_links(connection_id,object_id,employee_id)
                    VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
                )
                .bind(self.connection)
                .bind(actor)
                .bind(self.employee)
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "INSERT INTO teams_intake_routes(connection_id,conversation,seat_id)
                    VALUES ($1,$2,$3) ON CONFLICT DO NOTHING",
                )
                .bind(self.connection)
                .bind(&self.conversation)
                .bind(self.seat)
                .execute(&mut **tx)
                .await?;
            }
        }
        // Legacy mapping endpoints also write these tables. A competing insert
        // can win after the preview; verify both winners before committing.
        if self.current(tx, provider).await? != (true, true) {
            return Err(Error::Conflict(
                "Chat setup changed. Review both links again.",
            ));
        }
        Ok(())
    }
}
