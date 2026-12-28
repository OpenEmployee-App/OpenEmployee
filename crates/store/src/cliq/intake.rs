use super::{COMMAND, SITE, numeric, public_key};
use crate::{Error, Store, chat_routing::direct::Message};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use openemployee_domain::{canonical_json, sha256};
use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents};
use rsa::traits::PublicKeyParts;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(sqlx::FromRow)]
struct Receiver {
    extension_id: String,
    organization_id: String,
    chat_id: String,
    public_key: String,
    team_id: Uuid,
    digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    timestamp: i64,
    handler: Handler,
    response_url: String,
    params: Params,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Handler {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Params {
    access: Access,
    environment: Environment,
    user: User,
    chat: Chat,
    arguments: String,
    #[serde(default)]
    options: serde_json::Map<String, Value>,
    #[serde(default)]
    mentions: Vec<Value>,
    #[serde(default)]
    selections: Vec<Value>,
    #[serde(default)]
    attachments: Vec<Value>,
}

#[derive(Deserialize)]
struct Access {
    user_id: String,
    chat_id: String,
}
#[derive(Deserialize)]
struct Environment {
    data_center: String,
}
#[derive(Deserialize)]
struct User {
    id: String,
    organization_id: String,
}
#[derive(Deserialize)]
struct Chat {
    id: String,
    #[serde(alias = "type")]
    chat_type: String,
    parent_resource: Option<Value>,
}

fn signed(public: &str, signature: &str, body: &[u8]) -> bool {
    if signature.len() > 1024 || body.len() > 128 * 1024 {
        return false;
    }
    let Some(key) = public_key(public) else {
        return false;
    };
    let Ok(signature) = STANDARD.decode(signature) else {
        return false;
    };
    RsaPublicKeyComponents {
        n: key.n_bytes(),
        e: key.e_bytes(),
    }
    .verify(&RSA_PKCS1_2048_8192_SHA256, body, &signature)
    .is_ok()
}

impl Event {
    fn request<'a>(
        &'a self,
        app: &Receiver,
        connection: Uuid,
        response_digest: &'a str,
    ) -> Option<Message<'a>> {
        let p = &self.params;
        let text = p.arguments.trim();
        // Treat this URL as an opaque, one-use credential. Only its exact
        // US extension prefix and the digest of the complete value matter.
        let prefix = format!("{SITE}/v2/extensions/{}/responses/", app.extension_id);
        let reference = self.response_url.strip_prefix(&prefix)?;
        if self.kind != "command"
            || self.name != COMMAND
            || self.handler.kind != "execution_handler"
            || p.environment.data_center != "US"
            || p.user.organization_id != app.organization_id
            || !numeric(&p.user.id)
            || p.access.user_id != p.user.id
            || p.access.chat_id != app.chat_id
            || p.chat.id != app.chat_id
            || p.chat.chat_type != "channel"
            || p.chat.parent_resource.is_some()
            || !p.options.is_empty()
            || !p.mentions.is_empty()
            || !p.attachments.is_empty()
            || !p.selections.is_empty()
            || !(15..=64).contains(&reference.len())
            || !reference.bytes().all(|b| b.is_ascii_digit())
            || text.is_empty()
            || text.len() > 4096
            || text.contains(reference)
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
        {
            return None;
        }
        Some(Message {
            provider: "zoho_cliq",
            title: "Request from Zoho Cliq",
            connection,
            actor: &p.user.id,
            conversation: &p.chat.id,
            event: response_digest,
            text,
            digest: sha256(&canonical_json(&json!([
                app.organization_id,
                app.extension_id,
                p.chat.id,
                p.user.id,
                self.timestamp,
                text,
                response_digest
            ]))),
        })
    }
}

impl Store {
    pub async fn cliq_invocation(
        &self,
        connection: Uuid,
        signature: &str,
        body: &[u8],
    ) -> Result<(), Error> {
        let app: Receiver = sqlx::query_as(
            "SELECT z.*,c.team_id FROM cliq_ingress z JOIN connections c ON c.id=z.connection_id
             WHERE c.id=$1 AND c.provider='zoho_cliq' AND c.enabled AND c.endpoint=$2
               AND c.team_id IS NOT NULL AND z.retired_at IS NULL",
        )
        .bind(connection)
        .bind(SITE)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::Denied)?;
        if !signed(&app.public_key, signature, body) {
            return Err(Error::Denied);
        }
        let event: Event = serde_json::from_slice(body)
            .map_err(|_| Error::Invalid("Cliq signed command claims"))?;
        let response = sha256(event.response_url.as_bytes());
        let message = event
            .request(&app, connection, &response)
            .ok_or(Error::Invalid("Cliq command scope"))?;
        let invocation = sha256(&canonical_json(&json!([
            app.organization_id,
            app.chat_id,
            message.actor,
            event.timestamp
        ])));
        let mut tx = self.pool.begin().await?;
        message.lock(&mut tx).await?;
        sqlx::query(
            "SELECT 1 FROM cliq_ingress z JOIN connections c ON c.id=z.connection_id
             WHERE c.id=$1 AND c.enabled AND c.team_id=$2 AND c.provider='zoho_cliq' AND c.endpoint=$3
               AND z.public_key=$4 AND z.digest=$5 AND z.organization_id=$6 AND z.extension_id=$7
               AND z.chat_id=$8 AND z.retired_at IS NULL FOR SHARE OF c,z"
        ).bind(connection).bind(app.team_id).bind(SITE).bind(&app.public_key).bind(&app.digest)
            .bind(&app.organization_id).bind(&app.extension_id).bind(&app.chat_id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let first = sqlx::query(
            "INSERT INTO cliq_deliveries(response_digest,invocation_digest)
             VALUES ($1,$2) ON CONFLICT DO NOTHING",
        )
        .bind(&response)
        .bind(invocation)
        .execute(&mut *tx)
        .await?;
        if first.rows_affected() == 1 {
            let target: Option<(Uuid, Uuid)> = sqlx::query_as(
                "SELECT s.id,p.id FROM cliq_command_routes r
                 JOIN principals p ON p.id=r.employee_id
                 JOIN seats s ON s.id=r.seat_id AND s.team_id=$4
                 JOIN principals w ON w.id=s.principal_id
                 WHERE r.connection_id=$1 AND r.external_actor=$2 AND r.conversation=$3
                   AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
                   AND (s.company_requests OR seat_request_granted(s.id,p.id))
                   AND floor(extract(epoch FROM r.linked_at)*1000)<=$5::bigint
                   AND $5::bigint BETWEEN extract(epoch FROM clock_timestamp())*1000-120000
                                      AND extract(epoch FROM clock_timestamp())*1000+5000
                 FOR SHARE OF r,p,s,w",
            )
            .bind(connection)
            .bind(message.actor)
            .bind(message.conversation)
            .bind(app.team_id)
            .bind(event.timestamp)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some((seat, employee)) = target {
                message.stage(&mut tx, seat, employee).await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }
}
