use super::*;

pub enum Refresh {
    Ready,
    Pending(Box<Renewal>),
}

pub struct Renewal {
    pub client: Client,
    pub subject: String,
    pub refresh_token: Zeroizing<String>,
    identity: Uuid,
    employee: Uuid,
    authority: String,
    lease: Uuid,
    generation: i64,
}

async fn stop(tx: &mut Tx<'_>, id: Uuid, person: Uuid) -> Result<(), Error> {
    sqlx::query(
        "UPDATE knowledge_oauth_grants SET reconnect=true,refresh_secret=NULL,
        lease=NULL,lease_until=NULL,generation=generation+1 WHERE identity_id=$1",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?;
    sqlx::query("UPDATE knowledge_identities SET secret=''::bytea,expires_at=least(clock_timestamp(),expires_at)
        WHERE id=$1").bind(id).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM knowledge_object_rights WHERE identity_id=$1")
        .bind(id)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE knowledge_delegations SET revoked_at=clock_timestamp() WHERE identity_id=$1 AND revoked_at IS NULL")
        .bind(id).execute(&mut **tx).await?;
    log(
        tx,
        person,
        None,
        "knowledge.oauth_reconnect",
        json!({"id":id}),
    )
    .await
}

#[derive(FromRow)]
struct Bound {
    id: Uuid,
    subject: String,
    generation: i64,
    reconnect: bool,
    due: bool,
    expired: bool,
    lease_until: Option<DateTime<Utc>>,
    refresh_secret: Option<Vec<u8>>,
}

impl Store {
    pub async fn renewable_collection(&self, who: &Human, id: Uuid) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        let connection = sqlx::query_scalar(
            "SELECT c.connection_id FROM knowledge_collections c
            JOIN knowledge_oauth_apps a ON a.connection_id=c.connection_id
            JOIN knowledge_members m ON m.collection_id=c.id AND m.principal_id=$2
            WHERE c.id=$1 AND c.origin='synchronized' AND NOT c.paused AND NOT c.refresh_required
                AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())",
        )
        .bind(id)
        .bind(who.id)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(key) = connection {
            sources::check_policy(&mut tx, key, Some(id)).await?;
        }
        tx.commit().await?;
        Ok(connection)
    }

    pub async fn reserve_reader_refresh(
        &self,
        who: &Human,
        connection: Uuid,
        key: &Keyring,
    ) -> Result<Refresh, Error> {
        let mut tx = self.pool.begin().await?;
        let Some(client) = app(&mut tx, connection).await? else {
            return Ok(Refresh::Ready);
        };
        let existing:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM knowledge_identities i
            JOIN knowledge_oauth_grants g ON g.identity_id=i.id
            WHERE i.connection_id=$1 AND i.principal_id=$2 AND i.revoked_at IS NULL AND g.registration=$3)")
            .bind(connection).bind(who.id).bind(client.registration).fetch_one(&mut *tx).await?;
        if !existing {
            return Ok(Refresh::Ready);
        }
        let authority = reader(&mut tx, who, connection).await?;
        let grant:Bound=sqlx::query_as("SELECT i.id,i.subject,g.generation,g.reconnect,g.lease_until,g.refresh_secret,
              i.expires_at<=clock_timestamp()+interval '2 minutes' AS due,
              g.consent_until<=clock_timestamp()+interval '2 minutes' AS expired
            FROM knowledge_identities i JOIN knowledge_oauth_grants g ON g.identity_id=i.id
            WHERE i.connection_id=$1 AND i.principal_id=$2 AND i.revoked_at IS NULL AND g.registration=$3
            FOR UPDATE OF i,g")
            .bind(connection).bind(who.id).bind(client.registration)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        if grant.reconnect {
            return Err(Error::Conflict("reconnect this personal source account"));
        }
        if grant.lease_until.is_some_and(|end| end > Utc::now()) {
            return Err(Error::Conflict(
                "connection renewal in progress; check again shortly",
            ));
        }
        // An expired lease may already have consumed a rotating refresh token.
        if grant.expired || grant.lease_until.is_some() {
            stop(&mut tx, grant.id, who.id).await?;
            tx.commit().await?;
            return Err(Error::Conflict("reconnect this personal source account"));
        }
        if !grant.due {
            return Ok(Refresh::Ready);
        }
        let refresh_token = key.open_extension(
            "reader.refresh",
            grant.id,
            grant.refresh_secret.as_deref().ok_or(Error::Denied)?,
        )?;
        let lease = Uuid::new_v4();
        sqlx::query("UPDATE knowledge_oauth_grants SET lease=$2,lease_until=clock_timestamp()+interval '90 seconds' WHERE identity_id=$1")
            .bind(grant.id).bind(lease).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Refresh::Pending(Box::new(Renewal {
            client,
            subject: grant.subject,
            refresh_token,
            identity: grant.id,
            employee: who.id,
            authority,
            lease,
            generation: grant.generation,
        })))
    }

    pub async fn finish_reader_refresh(
        &self,
        who: &Human,
        grant: Renewal,
        tokens: Option<Issued<'_>>,
        key: &Keyring,
    ) -> Result<(), Error> {
        if who.id != grant.employee {
            return Err(Error::Denied);
        }
        let mut tx = self.pool.begin().await?;
        let scope = reader(&mut tx, who, grant.client.connection_id).await?;
        let current = app(&mut tx, grant.client.connection_id)
            .await?
            .ok_or(Error::Denied)?;
        if current.registration != grant.client.registration {
            return Err(Error::Denied);
        }
        let (end,leased):(DateTime<Utc>,bool)=sqlx::query_as("SELECT g.consent_until,g.lease_until>clock_timestamp()
            FROM knowledge_oauth_grants g JOIN knowledge_identities i ON i.id=g.identity_id
            WHERE i.id=$1 AND g.generation=$2 AND g.lease=$3 AND NOT g.reconnect AND g.registration=$4
            AND i.principal_id=$5 AND i.subject=$6 AND i.revoked_at IS NULL AND i.connection_id=$7 FOR UPDATE OF i,g")
            .bind(grant.identity).bind(grant.generation).bind(grant.lease).bind(current.registration)
            .bind(who.id).bind(&grant.subject).bind(current.connection_id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let Some(tokens) = tokens.filter(|t| {
            leased
                && scope == grant.authority
                && t.subject == grant.subject
                && t.check().is_ok()
                && end > Utc::now()
        }) else {
            stop(&mut tx, grant.identity, who.id).await?;
            tx.commit().await?;
            return Err(Error::Conflict("reconnect this personal source account"));
        };
        let access = key.seal_extension("knowledge.identity", grant.identity, tokens.access)?;
        let renewal = key.seal_extension("reader.refresh", grant.identity, tokens.refresh)?;
        sqlx::query("UPDATE knowledge_oauth_grants SET generation=generation+1,refresh_secret=$2,
            lease=NULL,lease_until=NULL,account_label=$3 WHERE identity_id=$1 AND lease_until>clock_timestamp()
            AND consent_until>clock_timestamp() RETURNING identity_id")
            .bind(grant.identity).bind(renewal).bind(tokens.label)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        sqlx::query("UPDATE knowledge_identities SET secret=$2,expires_at=$3 WHERE id=$1")
            .bind(grant.identity)
            .bind(access)
            .bind(tokens.expires_at.min(end))
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            who.id,
            None,
            "knowledge.oauth_renewed",
            json!({"id":grant.identity,"generation":grant.generation+1}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
