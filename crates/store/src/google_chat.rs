//! Google Workspace add-on ingress is deliberately independent of Google
//! knowledge collection, human delegation, outbound messaging and chat cards.
use crate::{
    Error, Human, IntakeReceipt, Store,
    work::{current_human, log},
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[cfg(test)]
mod tests;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub id: Uuid,
    pub label: String,
    pub origin: String,
    pub project_number: String,
    pub domain_id: String,
    pub team_id: Option<Uuid>,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct Access {
    pub connection_id: Uuid,
    pub project_number: String,
    pub domain_id: String,
    pub audience: String,
}

impl Access {
    pub fn service_account(&self) -> String {
        format!(
            "service-{}@gcp-sa-gsuiteaddons.iam.gserviceaccount.com",
            self.project_number
        )
    }
}

pub fn endpoint(origin: &str, id: Uuid) -> Result<String, Error> {
    if id.is_nil() || !crate::chat_routing::public_origin(origin) {
        return Err(Error::Invalid("Google Chat origin"));
    }
    Ok(format!("{origin}/api/v1/ingress/google-chat/{id}"))
}

impl Setup {
    pub fn preview(&self) -> Result<Value, Error> {
        if !self
            .project_number
            .parse::<u64>()
            .is_ok_and(|n| n != 0 && n.to_string() == self.project_number)
            || !(1..=128).contains(&self.domain_id.len())
            || !self
                .domain_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            || !(3..=25).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(Error::Invalid("Google Chat app details"));
        }
        let access = Access {
            connection_id: self.id,
            project_number: self.project_number.clone(),
            domain_id: self.domain_id.clone(),
            audience: endpoint(&self.origin, self.id)?,
        };
        let review = json!({"plan":self,"audience":access.audience,"service_account":access.service_account()});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }
}

pub(crate) fn user(value: &str) -> bool {
    value.strip_prefix("users/").is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 32
            && !s.starts_with('0')
            && s.bytes().all(|b| b.is_ascii_digit())
    })
}

pub(crate) fn space(value: &str) -> bool {
    value.strip_prefix("spaces/").is_some_and(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

impl Store {
    /// Confirm only the original intake-only receiver. A saved project
    /// number alone cannot establish the reviewed callback and team.
    pub async fn google_chat_receiver_status(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        crate::chat_routing::admin(&mut tx, human).await?;
        let (label, team_id, project_number, domain_id, audience): (
            String,
            Option<Uuid>,
            String,
            String,
            String,
        ) = sqlx::query_as(
            "SELECT c.label,c.team_id,i.project_number,i.domain_id,i.audience
                FROM connections c JOIN google_chat_ingress i ON i.connection_id=c.id
                WHERE c.id=$1 AND c.enabled AND c.provider='google_chat'
                  AND c.endpoint='https://chat.googleapis.com/v1' AND c.secret IS NULL
                  AND NOT EXISTS(SELECT FROM operations o WHERE o.connection_id=c.id)
                FOR SHARE OF c,i",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let origin = audience
            .strip_suffix(&format!("/api/v1/ingress/google-chat/{id}"))
            .ok_or(Error::NotFound)?
            .to_owned();
        let preview = Setup {
            id,
            label,
            team_id,
            project_number,
            domain_id,
            origin,
        }
        .preview()?;
        crate::chat_routing::admin(&mut tx, human).await?;
        tx.commit().await?;
        Ok(json!({"connection":id,"digest":preview["digest"]}))
    }

    pub async fn configure_google_chat(
        &self,
        human: &Human,
        setup: &Setup,
        digest: &str,
    ) -> Result<Value, Error> {
        let preview = setup.preview()?;
        if preview["digest"] != digest {
            return Err(Error::Conflict(
                "Google Chat settings changed. Review the connection again.",
            ));
        }
        let mut tx = self.pool.begin().await?;
        if human.session.is_none() || current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let audience = endpoint(&setup.origin, setup.id)?;
        let created = sqlx::query(
            "INSERT INTO connections(id,label,provider,team_id,endpoint)
             SELECT $1,$2,'google_chat',$3,'https://chat.googleapis.com/v1'
             WHERE ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$3))
             AND NOT EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$1)
             ON CONFLICT DO NOTHING",
        )
        .bind(setup.id)
        .bind(&setup.label)
        .bind(setup.team_id)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() == 1 {
            let ingress = sqlx::query(
                "INSERT INTO google_chat_ingress(connection_id,project_number,domain_id,audience)
                VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING",
            )
            .bind(setup.id)
            .bind(&setup.project_number)
            .bind(&setup.domain_id)
            .bind(&audience)
            .execute(&mut *tx)
            .await?;
            if ingress.rows_affected() != 1 {
                return Err(Error::Conflict(
                    "That Google project or endpoint is already registered.",
                ));
            }
            log(
                &mut tx,
                human.id(),
                None,
                "google_chat.ingress_configured",
                json!({"connection":setup.id,"digest":digest}),
            )
            .await?;
        } else {
            sqlx::query("SELECT c.id FROM connections c JOIN google_chat_ingress i ON c.id=i.connection_id
                WHERE c.id=$1 AND c.provider='google_chat' AND c.enabled AND c.label=$2
                  AND c.endpoint='https://chat.googleapis.com/v1' AND c.secret IS NULL
                  AND NOT EXISTS(SELECT FROM operations o WHERE o.connection_id=c.id)
                  AND c.team_id IS NOT DISTINCT FROM $3 AND i.project_number=$4 AND i.domain_id=$5 AND i.audience=$6
                FOR SHARE OF c,i")
                .bind(setup.id).bind(&setup.label).bind(setup.team_id).bind(&setup.project_number)
                .bind(&setup.domain_id).bind(&audience).fetch_optional(&mut *tx).await?
                .ok_or(Error::Conflict("Check the existing Google Chat connection and team."))?;
        }
        tx.commit().await?;
        Ok(preview)
    }

    pub async fn google_chat_access(&self, connection: Uuid) -> Result<Access, Error> {
        sqlx::query_as(
            "SELECT i.* FROM google_chat_ingress i JOIN connections c ON c.id=i.connection_id
              WHERE c.id=$1 AND c.enabled AND c.provider='google_chat'",
        )
        .bind(connection)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::NotFound)
    }

    /// Called only after checking Google's signed transport and the message
    /// envelope. Re-read authorization even on retries and after key fetches.
    pub async fn intake_google_chat(
        &self,
        access: &Access,
        actor: &str,
        conversation: &str,
        message: &str,
        text: &str,
    ) -> Result<IntakeReceipt, Error> {
        if !user(actor)
            || !space(conversation)
            || text.trim().is_empty()
            || text.len() > 16_384
            || !message
                .strip_prefix(&format!("{conversation}/messages/"))
                .is_some_and(|name| {
                    !name.is_empty()
                        && name.len() <= 256
                        && name.split('.').all(|p| {
                            !p.is_empty()
                                && p.len() <= 128
                                && p.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                        })
                })
        {
            return Err(Error::Invalid("Google Chat message"));
        }
        let connection = access.connection_id;
        let digest = sha256(&canonical_json(&json!([
            access.domain_id,
            actor,
            conversation,
            message,
            text
        ])));
        let mut tx = self.pool.begin().await?;
        let request = crate::chat_routing::direct::Message {
            provider: "google_chat",
            title: "Request from Google Chat",
            connection,
            actor,
            conversation,
            event: message,
            text,
            digest,
        };
        request.lock(&mut tx).await?;
        let (seat,employee):(Uuid,Uuid)=sqlx::query_as(
            "SELECT s.id,p.id FROM google_chat_direct_routes r
              JOIN google_chat_ingress i ON i.connection_id=r.connection_id
              JOIN connections c ON c.id=i.connection_id JOIN principals p ON p.id=r.employee_id
              JOIN seats s ON s.id=r.seat_id JOIN principals w ON w.id=s.principal_id
              WHERE c.id=$1 AND c.provider='google_chat' AND c.enabled AND i.project_number=$2
                AND i.domain_id=$3 AND i.audience=$4 AND r.external_actor=$5 AND r.conversation=$6
                AND p.enabled AND p.kind IN ('employee','admin') AND w.enabled
                AND (c.team_id IS NULL OR c.team_id=s.team_id)
                AND (s.company_requests OR seat_request_granted(s.id,p.id)) FOR SHARE OF c,i,r,p,s,w")
            .bind(connection).bind(&access.project_number).bind(&access.domain_id).bind(&access.audience)
            .bind(actor).bind(conversation).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        request.save(tx, seat, employee).await
    }
}
