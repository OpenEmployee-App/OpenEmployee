use super::*;
use crate::{Keyring, checked_endpoint};
use zeroize::Zeroizing;

mod notion;
mod registration;

pub(super) fn anonymous(provider: &str) -> bool {
    matches!(provider, "wikipedia" | "web" | "google.sites")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewSource {
    pub label: String,
    pub endpoint: String,
    pub provider: String,
    pub index_credential: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindSource {
    pub principal_id: Uuid,
    pub subject: String,
    pub credential: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectSource {
    pub label: String,
    pub external_id: String,
    pub synchronized: bool,
}

#[derive(Serialize, FromRow)]
pub struct SourceView {
    pub id: Uuid,
    pub label: String,
    pub provider: String,
    pub endpoint: String,
    pub anonymous: bool,
    pub index_enabled: bool,
    pub owned: bool,
    /// Local account status for this reader, never an item or collection grant.
    pub personal_read: String,
    pub identity: Option<Uuid>,
    /// Only for disconnecting an expired manual account, never a read grant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expired_manual_identity: Option<Uuid>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, PartialEq, Eq)]
pub struct SourceAccess {
    pub connection: Uuid,
    pub endpoint: String,
    pub provider: String,
    pub collection: Option<Uuid>,
    pub external_id: Option<String>,
    pub generation: Option<i64>,
    pub binding: Option<Uuid>,
    pub identity: Option<Uuid>,
    pub origin: Option<String>,
    pub(super) secret: Option<Vec<u8>>,
}

impl SourceAccess {
    pub fn credential(&self, key: Option<&Keyring>) -> Result<Zeroizing<String>, Error> {
        match (&self.secret, self.identity) {
            (Some(bytes), Some(id)) if !anonymous(&self.provider) => key
                .ok_or(Error::Denied)?
                .open_extension("knowledge.identity", id, bytes),
            (None, None) if anonymous(&self.provider) => Ok(Zeroizing::new(String::new())),
            _ => Err(Error::Denied),
        }
    }
}

pub(crate) async fn verified(tx: &mut Tx<'_>, human: &Human) -> Result<(), Error> {
    sqlx::query("SELECT 1 FROM verified_employee_sessions WHERE principal_id=$1 AND session_id=$2")
        .bind(human.id)
        .bind(human.session)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    Ok(())
}

pub(super) async fn access(
    tx: &mut Tx<'_>,
    human: &Human,
    connection: Uuid,
    collection: Option<Uuid>,
) -> Result<SourceAccess, Error> {
    current_human(tx, human).await?;
    let row: SourceAccess = sqlx::query_as(
        "SELECT k.id AS connection,k.provider,k.endpoint,c.id AS collection,
        c.external_id,c.generation,c.origin,m.binding,i.id AS identity,i.secret
        FROM knowledge_sources s JOIN connections k ON k.id=s.connection_id AND k.enabled
        LEFT JOIN knowledge_collections c ON c.id=$3 AND c.connection_id=k.id AND NOT c.paused AND NOT c.refresh_required
        LEFT JOIN knowledge_members m ON m.collection_id=c.id AND m.principal_id=$2
             AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())
        LEFT JOIN knowledge_identities i ON i.connection_id=k.id AND i.principal_id=$2
             AND i.revoked_at IS NULL AND i.expires_at>statement_timestamp()
        WHERE k.id=$1 AND (s.anonymous OR i.id IS NOT NULL)
            AND (($3::uuid IS NULL AND s.owner_id=$2 AND s.owner_withdrawn_at IS NULL) OR m.binding IS NOT NULL)",
    )
    .bind(connection)
    .bind(human.id)
    .bind(collection)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if row.identity.is_some() {
        verified(tx, human).await?
    }
    check_policy(tx, connection, collection).await?;
    Ok(row)
}

pub(super) async fn check_policy(
    tx: &mut Tx<'_>,
    connection: Uuid,
    collection: Option<Uuid>,
) -> Result<(), Error> {
    let rules = crate::live::controls(tx).await?;
    if !rules.allows_source("knowledge.search")
        || !rules.allows_source(&format!("connection.{}", connection.simple()))
        || collection.is_some_and(|id| !rules.allows_source(&format!("knowledge.collection.{id}")))
    {
        return Err(Error::Denied);
    }
    Ok(())
}

impl Store {
    pub async fn worker_source_accounts(
        &self,
        human: &Human,
        connection: Uuid,
    ) -> Result<serde_json::Value, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query(
            "SELECT 1 FROM knowledge_sources s JOIN connections k ON k.id=s.connection_id
            WHERE k.id=$1 AND k.enabled AND NOT s.anonymous AND s.owner_id=$2 AND s.owner_withdrawn_at IS NULL",
        )
        .bind(connection)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let rows: Vec<serde_json::Value> =
            sqlx::query_scalar(include_str!("sources/worker_accounts.sql"))
                .bind(connection)
                .fetch_all(&mut *tx)
                .await?;
        tx.commit().await?;
        Ok(json!(rows))
    }

    pub async fn register_knowledge_source(
        &self,
        human: &Human,
        spec: NewSource,
        key: Option<&Keyring>,
    ) -> Result<Uuid, Error> {
        self.register_knowledge_source_once(human, spec, key, None)
            .await
    }

    pub async fn register_knowledge_source_once(
        &self,
        human: &Human,
        mut spec: NewSource,
        key: Option<&Keyring>,
        request: Option<Uuid>,
    ) -> Result<Uuid, Error> {
        let credential = spec.index_credential.take().map(Zeroizing::new);
        if credential.is_some() && anonymous(&spec.provider) {
            return Err(Error::Invalid(
                "public sources cannot use an index credential",
            ));
        }
        match spec.provider.as_str() {
            "imap" | "smb" => {
                openemployee_connectors::validate_native_endpoint(&spec.provider, &spec.endpoint)
                    .map_err(|_| Error::Invalid("native source endpoint"))?
            }
            _ => {
                checked_endpoint(&spec.endpoint)?;
            }
        }
        if !valid(&spec.label, 160) || !openemployee_domain::valid_id(&spec.provider) {
            return Err(Error::Invalid("source"));
        }
        let mut tx = self.pool.begin().await?;
        if let Some(request) = request {
            if let Some(id) = registration::lookup(&mut tx, human, request).await? {
                registration::check(&mut tx, id, &spec, credential.as_deref(), key).await?;
                tx.commit().await?;
                return Ok(id);
            }
        } else if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let id = Uuid::new_v4();
        let secret = credential
            .map(|value| {
                if !valid(&value, 16384) {
                    return Err(Error::Invalid("index credential"));
                }
                key.ok_or(Error::Invalid("credential key"))?.seal_extension(
                    "knowledge.index",
                    id,
                    &value,
                )
            })
            .transpose()?;
        sqlx::query("INSERT INTO connections(id,label,endpoint,provider) VALUES($1,$2,$3,$4)")
            .bind(id)
            .bind(spec.label)
            .bind(spec.endpoint)
            .bind(&spec.provider)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO knowledge_sources(connection_id,owner_id,anonymous,index_secret) VALUES($1,$2,$3,$4)")
            .bind(id).bind(human.id).bind(anonymous(&spec.provider)).bind(secret).execute(&mut *tx).await?;
        if let Some(request) = request {
            sqlx::query("INSERT INTO source_registration_receipts(actor_id,request_id,connection_id) VALUES($1,$2,$3)")
                .bind(human.id).bind(request).bind(id).execute(&mut *tx).await?;
        }
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.source_registered",
            json!({"connection":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    /// A tagged IMAP authentication failure applies to every folder served
    /// by this login. A late response must not revoke a replacement secret.
    pub async fn reject_imap_login(&self, access: &SourceAccess) -> Result<(), Error> {
        self.reject_mail_credential(
            access.connection,
            access.identity.ok_or(Error::Denied)?,
            access.secret.as_deref().ok_or(Error::Denied)?,
        )
        .await
    }

    pub(super) async fn reject_mail_credential(
        &self,
        connection: Uuid,
        identity: Uuid,
        secret: &[u8],
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let reader: Option<Uuid> = sqlx::query_scalar(
            "UPDATE knowledge_identities i SET secret=''::bytea,revoked_at=clock_timestamp()
             FROM connections k WHERE i.id=$1 AND i.connection_id=$2 AND i.secret=$3
               AND i.revoked_at IS NULL AND k.id=i.connection_id AND k.provider='imap'
             RETURNING i.principal_id",
        )
        .bind(identity)
        .bind(connection)
        .bind(secret)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(reader) = reader {
            sqlx::query(
                "UPDATE knowledge_delegations SET revoked_at=clock_timestamp()
                 WHERE identity_id=$1 AND revoked_at IS NULL",
            )
            .bind(identity)
            .execute(&mut *tx)
            .await?;
            log(
                &mut tx,
                reader,
                None,
                "knowledge.imap_login_rejected",
                json!({"id":identity,"connection":connection}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn revoke_source_identity(&self, human: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        sqlx::query("UPDATE knowledge_identities SET secret=''::bytea,revoked_at=coalesce(revoked_at,clock_timestamp())
            WHERE id=$1 AND (principal_id=$2 OR $3) RETURNING id")
            .bind(id).bind(human.id).bind(admin).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.identity_revoked",
            json!({"id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn select_source(
        &self,
        human: &Human,
        connection: Uuid,
        input: SelectSource,
    ) -> Result<Uuid, Error> {
        self.save_selection(human, connection, input, None).await
    }

    async fn save_selection(
        &self,
        human: &Human,
        connection: Uuid,
        input: SelectSource,
        notion: Option<&notion::Check>,
    ) -> Result<Uuid, Error> {
        if !valid(&input.external_id, 512) || !valid(&input.label, 160) {
            return Err(Error::Invalid("source collection"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let provider: String = sqlx::query_scalar(
            "SELECT c.provider FROM knowledge_sources s JOIN connections c ON c.id=s.connection_id
            WHERE c.enabled AND c.id=$1 AND s.owner_id=$2 AND s.owner_withdrawn_at IS NULL
              AND (NOT $3 OR s.anonymous OR s.index_secret IS NOT NULL)
            FOR SHARE OF s,c",
        )
        .bind(connection)
        .bind(human.id)
        .bind(input.synchronized)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        match (provider.as_str(), notion) {
            ("notion", Some(prior)) => prior.recheck(&mut tx, human, connection, &input).await?,
            ("notion", None) | (_, Some(_)) => return Err(Error::Denied),
            (_, None) => {}
        }
        let id = Uuid::new_v4();
        let origin = if input.synchronized {
            "synchronized"
        } else {
            "live"
        };
        sqlx::query(
            "INSERT INTO knowledge_collections(id,label,owner_id,origin,connection_id,external_id)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(id)
        .bind(input.label)
        .bind(human.id)
        .bind(origin)
        .bind(connection)
        .bind(input.external_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("collection already selected"))?;
        sqlx::query(
            "INSERT INTO knowledge_members(collection_id,principal_id,binding) VALUES($1,$2,$3)",
        )
        .bind(id)
        .bind(human.id)
        .bind(Uuid::new_v4())
        .execute(&mut *tx)
        .await?;
        if input.synchronized {
            sqlx::query("INSERT INTO knowledge_sync(collection_id) VALUES($1)")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.selected",
            json!({"collection":id,"connection":connection,"origin":origin}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn source_access(
        &self,
        human: &Human,
        connection: Uuid,
        collection: Option<Uuid>,
    ) -> Result<SourceAccess, Error> {
        let mut tx = self.pool.begin().await?;
        let record = access(&mut tx, human, connection, collection).await?;
        tx.commit().await?;
        Ok(record)
    }

    /// Sample an unselected collection only through the owner's own reader.
    /// Saved collections have their own grants, holds and policy checks.
    pub async fn source_preview_access(
        &self,
        human: &Human,
        connection: Uuid,
        external_id: &str,
    ) -> Result<SourceAccess, Error> {
        if !valid(external_id, 512) {
            return Err(Error::Invalid("source collection"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let permit = access(&mut tx, human, connection, None).await?;
        sqlx::query(
            "SELECT 1 FROM knowledge_sources s WHERE s.connection_id=$1
             AND (s.anonymous OR s.index_secret IS NOT NULL)
             AND NOT EXISTS (SELECT 1 FROM knowledge_collections c
                 WHERE c.connection_id=$1 AND c.external_id=$2)",
        )
        .bind(connection)
        .bind(external_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(permit)
    }

    pub async fn check_source_access(
        &self,
        human: &Human,
        prior: &SourceAccess,
    ) -> Result<(), Error> {
        let current = self
            .source_access(human, prior.connection, prior.collection)
            .await?;
        // A rotation can change the credential without changing identity.
        if prior != &current {
            return Err(Error::Denied);
        }
        Ok(())
    }

    pub async fn knowledge_sources(&self, human: &Human) -> Result<Vec<SourceView>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let sources=sqlx::query_as(concat!("SELECT k.id,k.label,k.provider,k.endpoint,s.anonymous,
            s.owner_id=$1 AND s.owner_withdrawn_at IS NULL AS owned,(s.anonymous OR s.index_secret IS NOT NULL) AS index_enabled,
            CASE WHEN s.anonymous THEN 'public'
                 WHEN v.session_id IS NULL THEN 'verify'
                 WHEN i.id IS NULL AND f.id IS NOT NULL THEN
                     CASE WHEN f.subject IS NULL THEN 'pending' ELSE 'review' END
                 ELSE ", include_str!("reader_oauth/read_state.sql"), " END AS personal_read,
            CASE WHEN i.expires_at>statement_timestamp() THEN i.id END AS identity,
            CASE WHEN i.expires_at<=statement_timestamp() AND g.identity_id IS NULL THEN i.id END AS expired_manual_identity,
            CASE WHEN i.expires_at>statement_timestamp() OR g.identity_id IS NULL THEN i.expires_at END AS expires_at
            FROM knowledge_sources s JOIN connections k ON k.id=s.connection_id AND k.enabled
            LEFT JOIN verified_employee_sessions v ON v.principal_id=$1 AND v.session_id=$2
            LEFT JOIN knowledge_identities i ON i.connection_id=k.id AND i.principal_id=v.principal_id AND i.revoked_at IS NULL
            LEFT JOIN knowledge_oauth_grants g ON g.identity_id=i.id
            LEFT JOIN knowledge_oauth_apps a ON a.connection_id=k.id
            LEFT JOIN knowledge_oauth_flows f ON f.registration=a.registration AND f.session_id=v.session_id
                AND f.employee=v.principal_id AND f.deadline>statement_timestamp()
            WHERE (s.owner_id=$1 AND s.owner_withdrawn_at IS NULL) OR EXISTS(SELECT 1 FROM knowledge_collections c JOIN knowledge_members m
              ON m.collection_id=c.id WHERE c.connection_id=k.id AND m.principal_id=$1
              AND (m.expires_at IS NULL OR m.expires_at>statement_timestamp())) ORDER BY k.label,k.id"))
            .bind(human.id).bind(human.session).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(sources)
    }

    pub async fn bind_source_identity(
        &self,
        human: &Human,
        connection: Uuid,
        input: BindSource,
        key: &Keyring,
    ) -> Result<Uuid, Error> {
        let credential = Zeroizing::new(input.credential);
        if !valid(&input.subject, 512)
            || !valid(&credential, 16384)
            || input.expires_at <= Utc::now()
        {
            return Err(Error::Invalid("source identity"));
        }
        let mut tx = self.pool.begin().await?;
        let operator = current_human(&mut tx, human).await?;
        let kind: String =
            sqlx::query_scalar("SELECT kind FROM principals WHERE id=$1 AND enabled FOR SHARE")
                .bind(input.principal_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::Denied)?;
        if kind == "agent" {
            if operator != "admin" {
                return Err(Error::Denied);
            }
        } else {
            if human.id != input.principal_id {
                return Err(Error::Denied);
            }
            verified(&mut tx, human).await?;
        }
        sqlx::query("SELECT 1 FROM knowledge_sources s JOIN connections k ON k.id=s.connection_id
            WHERE s.connection_id=$1 AND k.enabled AND NOT s.anonymous
              AND ((s.owner_id=$2 AND s.owner_withdrawn_at IS NULL) OR EXISTS(SELECT 1 FROM knowledge_members m JOIN knowledge_collections c
                 ON c.id=m.collection_id WHERE c.connection_id=$1 AND m.principal_id=$2
                 AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()))) FOR UPDATE OF s")
            .bind(connection).bind(input.principal_id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let id = Uuid::new_v4();
        let bytes = key.seal_extension("knowledge.identity", id, &credential)?;
        sqlx::query(
        "INSERT INTO knowledge_identities(id,connection_id,principal_id,subject,secret,expires_at)
             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING RETURNING id",
    )
    .bind(id)
    .bind(connection)
    .bind(input.principal_id)
    .bind(input.subject)
    .bind(bytes)
    .bind(input.expires_at)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(Error::Conflict(
        "revoke the current source identity before replacement",
    ))?;
        log(
            &mut tx,
            human.id,
            None,
            "knowledge.identity_bound",
            json!({"connection":connection,"id":id,"principal":input.principal_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }
}

impl Store {
    /// Search the private index for candidate IDs only. Source bytes must be
    /// obtained again through the reader's own upstream identity.
    pub async fn source_candidates(
        &self,
        human: &Human,
        id: Uuid,
        query: &str,
    ) -> Result<(SourceAccess, Vec<(String, String)>), Error> {
        if !valid(query, 512) {
            return Err(Error::Invalid("query"));
        }
        let mut tx = self.pool.begin().await?;
        let connection: Uuid = sqlx::query_scalar(
            "SELECT connection_id FROM knowledge_collections
            WHERE id=$1 AND origin='synchronized' AND NOT paused",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let permit = access(&mut tx, human, connection, Some(id)).await?;
        let hits=sqlx::query_as(concat!("WITH requested AS (
                SELECT $1::uuid AS id,tsvector_to_array(to_tsvector('simple',$2)) AS words
            ), ", include_str!("sources/located_objects.sql"),
            ", t AS (SELECT plainto_tsquery('simple',$2) q)
            SELECT o.external_id,r.source_revision FROM knowledge_objects o
            JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
            JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision CROSS JOIN t
            WHERE o.collection_id=$1 AND NOT o.removed AND
              (lower(o.external_id) IN (lower($2),lower($3)) OR ($4 AND lower(p.locator)=lower($3))
               OR p.lexemes @@ t.q OR o.id IN (SELECT id FROM located_objects))
            GROUP BY o.external_id,r.source_revision
            ORDER BY lower(o.external_id)=lower($2) DESC,lower(o.external_id)=lower($3) DESC,
              bool_or($4 AND lower(p.locator)=lower($3)) DESC,max(ts_rank_cd(p.lexemes,t.q)) DESC,o.external_id LIMIT 8"))
            .bind(id).bind(query).bind(references::reference(query).unwrap_or_default())
            .bind(references::TRACKERS.contains(&permit.provider.as_str()))
            .fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok((permit, hits))
    }
}
