//! Personal source access. No token from this path is an indexer or seat grant.
use super::{Error, Human, Store, Tx, current_human, log, sources, valid};
use crate::Keyring;
use chrono::{DateTime, Duration, Utc};
use openemployee_domain::sha256;
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

mod consent;
mod refresh;
#[cfg(test)]
mod tests;
pub use consent::{Challenge, Exchange};
pub use refresh::{Refresh, Renewal};

pub struct Registration {
    pub provider: String,
    pub endpoint: String,
    pub tenant: String,
    pub client_id: String,
    pub client_secret: Zeroizing<String>,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
}

pub struct Issued<'a> {
    pub label: Option<&'a str>,
    pub subject: &'a str,
    pub access: &'a str,
    pub refresh: &'a str,
    pub expires_at: DateTime<Utc>,
}

impl Issued<'_> {
    fn check(&self) -> Result<(), Error> {
        if !valid(self.subject, 512)
            || !valid(self.access, 16384)
            || !valid(self.refresh, 16384)
            || self.label.is_some_and(|v| !valid(v, 512))
            || self.expires_at <= Utc::now() + Duration::seconds(30)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

#[derive(FromRow)]
pub struct Client {
    pub registration: Uuid,
    pub connection_id: Uuid,
    pub provider: String,
    pub endpoint: String,
    pub tenant: String,
    pub client_id: String,
    pub redirect_uri: String,
    pub scopes: Vec<String>,
    client_secret: Vec<u8>,
    company_id: Uuid,
}

impl Client {
    pub fn secret(&self, key: &Keyring) -> Result<Zeroizing<String>, Error> {
        key.open_extension("reader.client", self.registration, &self.client_secret)
    }
}

async fn app(tx: &mut Tx<'_>, connection: Uuid) -> Result<Option<Client>, Error> {
    Ok(sqlx::query_as("SELECT a.* FROM knowledge_oauth_apps a
        JOIN company co ON co.id=a.company_id
        JOIN connections k ON k.id=a.connection_id AND k.enabled AND k.provider=a.provider AND k.endpoint=a.endpoint
        WHERE a.connection_id=$1 FOR SHARE OF a,k")
        .bind(connection).fetch_optional(&mut **tx).await?)
}

async fn reader(tx: &mut Tx<'_>, who: &Human, connection: Uuid) -> Result<String, Error> {
    current_human(tx, who).await?;
    sources::verified(tx, who).await?;
    sources::check_policy(tx, connection, None).await?;
    let (owned,members):(bool,Vec<Uuid>)=sqlx::query_as(
        "SELECT s.owner_id=$2 AND s.owner_withdrawn_at IS NULL, ARRAY(SELECT m.binding FROM knowledge_members m
           JOIN knowledge_collections c ON c.id=m.collection_id
           WHERE c.connection_id=s.connection_id AND m.principal_id=$2 AND NOT c.paused
               AND NOT c.refresh_required AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
           ORDER BY m.binding FOR SHARE OF m,c)
         FROM knowledge_sources s WHERE s.connection_id=$1 AND NOT s.anonymous FOR SHARE OF s")
        .bind(connection).bind(who.id).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    if !owned && members.is_empty() {
        return Err(Error::Denied);
    }
    Ok(sha256(
        json!([connection, who.id, owned, members])
            .to_string()
            .as_bytes(),
    ))
}

impl Store {
    /// List only the caller's bindings. A reader can still withdraw a grant
    /// after losing the collection, without rediscovering its name or URL.
    pub async fn personal_source_accounts(
        &self,
        who: &Human,
        after: Option<Uuid>,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        sources::verified(&mut tx, who).await?;
        let mut accounts = sqlx::query_scalar::<_, Value>(concat!(
            "SELECT jsonb_strip_nulls(jsonb_build_object(
                'identity', i.id, 'provider', k.provider, 'created_at', i.created_at,
                'purpose', 'personal_read',
                'expires_at', i.expires_at, 'consent_until', g.consent_until,
                'method', CASE WHEN g.identity_id IS NULL THEN 'manual' ELSE 'oauth' END,
                'account_label', g.account_label, 'scopes', a.scopes,
                'label', CASE WHEN visible.allowed THEN k.label END,
                'connection', CASE WHEN visible.allowed THEN k.id END,
                'state', CASE WHEN NOT visible.allowed THEN 'unshared' ELSE ",
            include_str!("reader_oauth/read_state.sql"),
            " END))
            FROM knowledge_identities i
            JOIN knowledge_sources s ON s.connection_id=i.connection_id
            JOIN connections k ON k.id=i.connection_id AND k.enabled
            LEFT JOIN knowledge_oauth_grants g ON g.identity_id=i.id
            LEFT JOIN knowledge_oauth_apps a ON a.registration=g.registration
            CROSS JOIN LATERAL (SELECT (s.owner_id=$1 AND s.owner_withdrawn_at IS NULL) OR EXISTS(
                SELECT 1 FROM knowledge_members m JOIN knowledge_collections c ON c.id=m.collection_id
                WHERE m.principal_id=$1 AND c.connection_id=i.connection_id
                    AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
            ) AS allowed) visible
            WHERE i.principal_id=$1 AND i.revoked_at IS NULL AND ($2::uuid IS NULL OR i.id>$2)
            ORDER BY i.id LIMIT 26",
        ))
        .bind(who.id).bind(after).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        let next = (accounts.len() > 25).then(|| accounts[24]["identity"].clone());
        accounts.truncate(25);
        Ok(json!({"items":accounts, "next_after":next}))
    }

    pub async fn register_reader_app(
        &self,
        who: &Human,
        connection: Uuid,
        spec: Registration,
        key: &Keyring,
    ) -> Result<Uuid, Error> {
        if !valid(&spec.client_id, 512)
            || !valid(&spec.client_secret, 16384)
            || !valid(&spec.tenant, 255)
            || spec.scopes.is_empty()
            || spec.scopes.len() > 12
            || spec.scopes.iter().any(|s| !valid(s, 255))
            || !spec.redirect_uri.starts_with("https://")
            || !spec.redirect_uri.ends_with(&format!(
                "/api/v1/knowledge/oauth/{}/callback",
                spec.provider
            ))
        {
            return Err(Error::Invalid("personal connection registration"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        let registration = Uuid::new_v4();
        let secret = key.seal_extension("reader.client", registration, &spec.client_secret)?;
        sqlx::query("INSERT INTO knowledge_oauth_apps(connection_id,registration,company_id,provider,endpoint,
            tenant,client_id,client_secret,redirect_uri,scopes,registered_by)
            SELECT c.id,$2,co.id,c.provider,c.endpoint,$5,$6,$7,$8,$9,$10
            FROM connections c JOIN knowledge_sources s ON s.connection_id=c.id CROSS JOIN company co
            WHERE c.id=$1 AND c.enabled AND NOT s.anonymous AND c.provider=$3 AND c.endpoint=$4
            FOR SHARE OF c,s ON CONFLICT DO NOTHING RETURNING registration")
            .bind(connection).bind(registration).bind(&spec.provider).bind(&spec.endpoint).bind(&spec.tenant)
            .bind(&spec.client_id).bind(secret).bind(&spec.redirect_uri).bind(&spec.scopes).bind(who.id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("review the current source and app registration"))?;
        log(
            &mut tx,
            who.id,
            None,
            "knowledge.oauth_registered",
            json!({"connection":connection,"registration":registration}),
        )
        .await?;
        tx.commit().await?;
        Ok(registration)
    }

    pub async fn remove_reader_app(
        &self,
        who: &Human,
        connection: Uuid,
        registration: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query("SELECT 1 FROM knowledge_oauth_apps WHERE connection_id=$1 AND registration=$2 FOR UPDATE")
            .bind(connection).bind(registration).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        sqlx::query("UPDATE knowledge_identities i SET secret=''::bytea,revoked_at=clock_timestamp()
            FROM knowledge_oauth_grants g WHERE i.id=g.identity_id AND g.registration=$1 AND i.revoked_at IS NULL")
            .bind(registration).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM knowledge_oauth_apps WHERE registration=$1")
            .bind(registration)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            who.id,
            None,
            "knowledge.oauth_removed",
            json!({"connection":connection,"registration":registration}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn reader_connection_status(
        &self,
        who: &Human,
        connection: Uuid,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        let registered = app(&mut tx, connection).await?;
        let Some(a) = registered else {
            return Ok(json!({"configured":false}));
        };
        let allowed = sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM knowledge_sources s
            WHERE s.connection_id=$1 AND ((s.owner_id=$2 AND s.owner_withdrawn_at IS NULL) OR EXISTS(SELECT 1 FROM knowledge_members m
             JOIN knowledge_collections c ON c.id=m.collection_id WHERE m.principal_id=$2 AND c.connection_id=$1
             AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()))))")
            .bind(connection).bind(who.id()).fetch_one(&mut *tx).await?;
        if !allowed {
            return Err(Error::Denied);
        }
        let verified=sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM verified_employee_sessions WHERE session_id=$1 AND principal_id=$2)")
            .bind(who.session).bind(who.id()).fetch_one(&mut *tx).await?;
        let mut status = json!({"configured":true,"purpose":"personal_read","provider":a.provider,"tenant":a.tenant,"scopes":a.scopes,
            "registration":a.registration,"verified":verified,"state":"available"});
        if verified {
            if let Some(active)=sqlx::query_scalar::<_,Value>(concat!("SELECT jsonb_build_object('identity',i.id,'subject',i.subject,'expires_at',i.expires_at,
                'account_label',g.account_label,'state',CASE WHEN g.identity_id IS NULL THEN 'manual' ELSE ",
                include_str!("reader_oauth/read_state.sql"),
                " END)
                FROM knowledge_identities i LEFT JOIN knowledge_oauth_grants g ON g.identity_id=i.id
                WHERE i.connection_id=$1 AND i.principal_id=$2 AND i.revoked_at IS NULL"))
                .bind(connection).bind(who.id()).fetch_optional(&mut *tx).await? {
                status.as_object_mut().unwrap().extend(active.as_object().unwrap().clone());
            } else if let Some(f)=sqlx::query_scalar::<_,Value>("SELECT jsonb_strip_nulls(jsonb_build_object('flow',id,
                'state',case when subject IS NULL then 'pending' else 'review' end,'subject',subject,'account_label',account_label,'expires_at',deadline))
                FROM knowledge_oauth_flows WHERE registration=$1 AND session_id=$2 AND employee=$3 AND deadline>clock_timestamp()")
                .bind(a.registration).bind(who.session).bind(who.id()).fetch_optional(&mut *tx).await? {
                status.as_object_mut().unwrap().extend(f.as_object().unwrap().clone());
            }
        }
        tx.commit().await?;
        Ok(status)
    }
}
