//! Read back public receiver settings, never the bot credential or a derived tag.
use super::admin;
use crate::{Error, Human, Store, discord, line_works, mattermost, zoom_chat};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;

impl Store {
    pub async fn chat_receiver_receipt(&self, human: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let row = sqlx::query(
            "SELECT c.provider,c.label,c.team_id,c.endpoint,
                coalesce(d.digest,z.digest,l.digest,m.digest) AS digest,
                coalesce(d.audience,z.audience,l.audience) AS audience,
                d.application_id,d.guild_id,d.command_id,encode(d.public_key,'hex') AS public_key,
                z.account_id,z.bot_jid,l.domain_id,l.bot_id AS line_bot,m.remote_team,m.bot_id AS mattermost_bot
             FROM connections c
             LEFT JOIN discord_ingress d ON d.connection_id=c.id AND c.provider='discord'
                AND c.endpoint='https://discord.com/api/v10' AND c.secret IS NULL
             LEFT JOIN zoom_chat_ingress z ON z.connection_id=c.id AND c.provider='zoom_chat'
                AND c.endpoint='https://api.zoom.us/v2' AND c.secret IS NOT NULL
             LEFT JOIN line_works_ingress l ON l.connection_id=c.id AND c.provider='line_works'
                AND c.endpoint='https://www.worksapis.com/v1.0' AND c.secret IS NOT NULL
             LEFT JOIN mattermost_ingress m ON m.connection_id=c.id AND c.provider='mattermost'
                AND c.secret IS NOT NULL
             WHERE c.id=$1 AND c.enabled AND NOT EXISTS(SELECT FROM operations o WHERE o.connection_id=c.id)
                AND coalesce(d.connection_id,z.connection_id,l.connection_id,m.connection_id) IS NOT NULL
             FOR SHARE OF c",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let label = row.try_get("label")?;
        let team_id: Option<Uuid> = row.try_get("team_id")?;
        let origin = |path: &str| -> Result<String, Error> {
            row.try_get::<&str, _>("audience")?
                .strip_suffix(&format!("/api/v1/ingress/{path}/{id}"))
                .map(str::to_owned)
                .ok_or(Error::NotFound)
        };
        let provider: &str = row.try_get("provider")?;
        let preview = match provider {
            "discord" => discord::Plan {
                id,
                label,
                team_id: team_id.ok_or(Error::NotFound)?,
                origin: origin("discord")?,
                application_id: row.try_get("application_id")?,
                guild_id: row.try_get("guild_id")?,
                command_id: row.try_get("command_id")?,
                public_key: row.try_get("public_key")?,
            }
            .preview()?,
            "zoom_chat" => zoom_chat::Plan {
                id,
                label,
                team_id,
                origin: origin("zoom-chat")?,
                account_id: row.try_get("account_id")?,
                bot_jid: row.try_get("bot_jid")?,
            }
            .preview()?,
            "line_works" => line_works::Plan {
                id,
                label,
                team_id,
                origin: origin("line-works")?,
                domain_id: row.try_get("domain_id")?,
                bot_id: row.try_get("line_bot")?,
            }
            .preview()?,
            "mattermost" => mattermost::Plan {
                id,
                label,
                team_id: team_id.ok_or(Error::NotFound)?,
                approved_server: row.try_get("endpoint")?,
                remote_team: row.try_get("remote_team")?,
                bot_id: row.try_get("mattermost_bot")?,
            }
            .preview()?,
            _ => return Err(Error::NotFound),
        };
        let digest: &str = row.try_get("digest")?;
        if preview["digest"] != digest {
            return Err(Error::Conflict(
                "The receiver has changed since registration.",
            ));
        }
        admin(&mut tx, human).await?;
        tx.commit().await?;
        Ok(json!({"connection":id,"provider":provider,"digest":digest}))
    }
}
