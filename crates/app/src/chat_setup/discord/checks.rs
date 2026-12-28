use super::{Target, api::Api, snowflake};
use anyhow::{Result, ensure};
use serde::{Deserialize, de::IgnoredAny};
use std::collections::HashSet;

#[derive(Deserialize)]
struct Identity {
    id: String,
}

#[derive(Deserialize)]
struct User {
    id: String,
    bot: bool,
    #[serde(default)]
    system: bool,
}

impl User {
    fn is_bot(&self, target: &Target) -> bool {
        self.id == target.bot_id && self.bot && !self.system
    }
}

#[derive(Deserialize)]
struct Defaults {
    permissions: String,
    scopes: Vec<String>,
}

impl Defaults {
    fn minimal(&self) -> bool {
        self.permissions == "0"
            && self
                .scopes
                .iter()
                .all(|s| matches!(s.as_str(), "bot" | "applications.commands"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contexts {
    #[serde(rename = "0")]
    guild: GuildInstall,
}

#[derive(Deserialize)]
struct GuildInstall {
    oauth2_install_params: Option<Defaults>,
}

#[derive(Deserialize)]
struct Application {
    id: String,
    bot_public: bool,
    bot_require_code_grant: bool,
    owner: Option<Identity>,
    team: Option<Identity>,
    bot: Option<Identity>,
    integration_types_config: Contexts,
    install_params: Option<Defaults>,
    custom_install_url: Option<String>,
    interactions_endpoint_url: Option<String>,
    event_webhooks_url: Option<String>,
    event_webhooks_status: Option<u8>,
    flags: Option<u64>,
    flags_new: Option<String>,
}

impl Application {
    fn check(&self, target: &Target) -> Result<()> {
        let owner_matches = match (&target.team_id, &self.team) {
            (Some(id), Some(team)) => id == &team.id,
            (None, None) => self
                .owner
                .as_ref()
                .is_some_and(|o| Some(&o.id) == target.owner_id.as_ref()),
            _ => false,
        };
        ensure!(
            self.id == target.application_id
                && owner_matches
                && self.bot.as_ref().is_none_or(|b| b.id == target.bot_id),
            "Discord application, owner or bot differs from the review"
        );
        ensure!(
            !self.bot_public && !self.bot_require_code_grant,
            "expected a private Discord bot without the full authorization code grant"
        );
        ensure!(
            self.integration_types_config
                .guild
                .oauth2_install_params
                .as_ref()
                .is_none_or(Defaults::minimal)
                && self.install_params.as_ref().is_none_or(Defaults::minimal)
                && self.custom_install_url.as_deref().is_none_or(str::is_empty),
            "Discord installation defaults include unexpected scopes, permissions or a custom URL"
        );
        ensure!(
            self.interactions_endpoint_url
                .as_deref()
                .is_none_or(str::is_empty)
                && self.event_webhooks_url.as_deref().is_none_or(str::is_empty)
                && self.event_webhooks_status.is_none_or(|s| s == 1),
            "expected a Discord application without interaction or event webhook endpoints"
        );
        // Presence, server members and message content each have full and limited flags.
        const PRIVILEGED: u64 = (0b1111 << 12) | (0b11 << 18);
        let current = self
            .flags_new
            .as_ref()
            .map(|v| v.parse::<u64>())
            .transpose()?;
        ensure!(
            current.or(self.flags).is_some()
                && (current.unwrap_or_default() | self.flags.unwrap_or_default()) & PRIVILEGED == 0,
            "cannot confirm disabled privileged Discord Gateway intents"
        );
        Ok(())
    }
}

pub(super) async fn application(api: &Api, target: &Target) -> Result<()> {
    let app: Application = api.get("/applications/@me").await?;
    app.check(target)?;
    // The application.bot object is optional. Both endpoints use this same bot token.
    let bot: User = api.get("/users/@me").await?;
    ensure!(
        bot.is_bot(target),
        "Discord did not confirm the expected bot user"
    );
    let commands: Vec<IgnoredAny> = api
        .get(&format!("/applications/{}/commands", target.application_id))
        .await?;
    ensure!(
        commands.is_empty(),
        "existing global Discord application commands require review"
    );
    Ok(())
}

#[derive(Deserialize)]
struct Guild {
    id: String,
    owner_id: String,
    roles: Vec<Role>,
    #[serde(default)]
    unavailable: bool,
}

#[derive(Deserialize)]
struct Role {
    id: String,
    managed: bool,
    permissions: String,
    tags: Option<Tags>,
}

#[derive(Deserialize)]
struct Tags {
    bot_id: Option<String>,
    integration_id: Option<String>,
}

#[derive(Deserialize)]
struct Member {
    user: User,
    roles: Vec<String>,
    #[serde(default)]
    pending: bool,
}

#[derive(Deserialize)]
struct Channel {
    id: String,
    guild_id: String,
    permission_overwrites: Vec<Overwrite>,
}

#[derive(Deserialize)]
struct Overwrite {
    id: String,
    #[serde(rename = "type")]
    kind: u8,
    allow: String,
}

fn check_roles(target: &Target, guild: &Guild, member: &Member) -> Result<()> {
    ensure!(
        member.user.is_bot(target) && !member.pending,
        "expected an admitted Discord bot member"
    );
    let mut ids = HashSet::new();
    ensure!(
        guild
            .roles
            .iter()
            .all(|r| snowflake(&r.id) && ids.insert(&r.id)),
        "invalid or repeated Discord role"
    );
    let everyone = guild.roles.iter().find(|r| r.id == target.guild_id);
    ensure!(
        everyone.is_some_and(|r| !r.managed && r.permissions == "0"),
        "cannot confirm zero base permissions for @everyone; inspect the server separately"
    );
    // A zero-permission install need not have a dedicated bot role.
    if let [id] = &member.roles[..] {
        ensure!(
            guild.roles.iter().any(|r| r.id == *id
                && r.managed
                && r.permissions == "0"
                && r.tags
                    .as_ref()
                    .is_some_and(|tags| tags.bot_id.as_ref() == Some(&target.bot_id)
                        && tags.integration_id.is_none())),
            "expected only a zero-permission role managed for this bot"
        );
    } else {
        ensure!(member.roles.is_empty(), "Discord bot has additional roles");
    }
    Ok(())
}

fn check_channels(channels: &[Channel], target: &Target, member: &Member) -> Result<()> {
    let mut ids = HashSet::new();
    for channel in channels {
        ensure!(
            channel.guild_id == target.guild_id
                && snowflake(&channel.id)
                && ids.insert(&channel.id),
            "unverified Discord channel identity"
        );
        for entry in &channel.permission_overwrites {
            ensure!(
                entry.kind <= 1 && snowflake(&entry.id),
                "invalid Discord permission overwrite"
            );
            let applies = entry.id == target.bot_id
                || entry.id == target.guild_id
                || member.roles.contains(&entry.id);
            ensure!(
                !applies || entry.allow == "0",
                "a Discord channel grants access to the bot or one of its roles"
            );
        }
    }
    Ok(())
}

pub(super) async fn membership(api: &Api, target: &Target) -> Result<usize> {
    let base = format!("/guilds/{}", target.guild_id);
    let guild: Guild = api.get(&base).await?;
    ensure!(
        !guild.unavailable
            && guild.id == target.guild_id
            && guild.owner_id == target.guild_owner_id,
        "Discord server or owner differs from the review"
    );
    let member: Member = api
        .get(&format!("{base}/members/{}", target.bot_id))
        .await?;
    check_roles(target, &guild, &member)?;
    let channels: Vec<Channel> = api.get(&format!("{base}/channels")).await?;
    check_channels(&channels, target, &member)?;
    let commands: Vec<IgnoredAny> = api
        .get(&format!(
            "/applications/{}{base}/commands",
            target.application_id
        ))
        .await?;
    ensure!(
        commands.is_empty(),
        "existing guild application commands require review"
    );
    Ok(channels.len())
}
