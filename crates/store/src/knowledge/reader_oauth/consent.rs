use super::*;

pub struct Challenge<'a> {
    pub registration: Uuid,
    pub origin: &'a str,
    pub state: &'a str,
    pub verifier: &'a str,
    pub browser: &'a str,
}

pub struct Exchange {
    pub client: Client,
    pub flow: Uuid,
    pub verifier: Zeroizing<String>,
    owner: Human,
    authority: String,
}

fn digest(value: &str) -> Result<String, Error> {
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Denied);
    }
    Ok(sha256(value.as_bytes()))
}

async fn vacant(tx: &mut Tx<'_>, person: Uuid, connection: Uuid) -> Result<(), Error> {
    if sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM knowledge_identities
         WHERE principal_id=$1 AND connection_id=$2 AND revoked_at IS NULL)",
    )
    .bind(person)
    .bind(connection)
    .fetch_one(&mut **tx)
    .await?
    {
        return Err(Error::Conflict(
            "disconnect the current account before connecting another",
        ));
    }
    Ok(())
}

impl Store {
    pub async fn begin_reader_consent(
        &self,
        who: &Human,
        connection: Uuid,
        challenge: Challenge<'_>,
        key: &Keyring,
    ) -> Result<(Uuid, Client), Error> {
        let mut tx = self.pool.begin().await?;
        let authority = reader(&mut tx, who, connection).await?;
        let client = app(&mut tx, connection).await?.ok_or(Error::Denied)?;
        if client.registration != challenge.registration
            || client.redirect_uri
                != format!(
                    "{}/api/v1/knowledge/oauth/{}/callback",
                    challenge.origin, client.provider
                )
        {
            return Err(Error::Denied);
        }
        vacant(&mut tx, who.id, connection).await?;
        let id = Uuid::new_v4();
        digest(challenge.verifier)?;
        let verifier = key.seal_extension("reader.verifier", id, challenge.verifier)?;
        sqlx::query("DELETE FROM knowledge_oauth_flows WHERE deadline<=clock_timestamp() OR (employee=$1 AND registration=$2)")
            .bind(who.id).bind(client.registration).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO knowledge_oauth_flows(id,registration,employee,session_id,state_hash,browser_hash,authority,deadline,verifier)
            VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp()+interval '10 minutes',$8)
            ON CONFLICT DO NOTHING RETURNING id")
            .bind(id).bind(client.registration).bind(who.id).bind(who.session)
            .bind(digest(challenge.state)?).bind(digest(challenge.browser)?).bind(authority).bind(verifier)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("a newer connection request exists"))?;
        log(
            &mut tx,
            who.id,
            None,
            "knowledge.oauth_started",
            json!({"flow":id,"connection":connection}),
        )
        .await?;
        tx.commit().await?;
        Ok((id, client))
    }

    pub async fn take_reader_consent(
        &self,
        provider: &str,
        state: &str,
        browser: &str,
        key: &Keyring,
    ) -> Result<Exchange, Error> {
        #[derive(FromRow)]
        struct Pending {
            id: Uuid,
            employee: Uuid,
            session_id: Uuid,
            authority: String,
            verifier: Vec<u8>,
            connection_id: Uuid,
            registration: Uuid,
        }
        let mut tx = self.pool.begin().await?;
        let p:Pending=sqlx::query_as("SELECT f.id,f.employee,f.session_id,f.authority,f.verifier,a.registration,a.connection_id
            FROM knowledge_oauth_flows f JOIN knowledge_oauth_apps a ON a.registration=f.registration
            WHERE f.state_hash=$1 AND f.browser_hash=$2 AND a.provider=$3 AND f.taken_at IS NULL
             AND f.deadline>clock_timestamp()")
            .bind(digest(state)?).bind(digest(browser)?).bind(provider)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let owner = Human {
            id: p.employee,
            session: Some(p.session_id),
        };
        if reader(&mut tx, &owner, p.connection_id).await? != p.authority {
            return Err(Error::Denied);
        }
        let client = app(&mut tx, p.connection_id)
            .await?
            .filter(|a| a.registration == p.registration)
            .ok_or(Error::Denied)?;
        vacant(&mut tx, p.employee, p.connection_id).await?;
        sqlx::query(
            "UPDATE knowledge_oauth_flows SET taken_at=clock_timestamp(),verifier=NULL
            WHERE id=$1 AND taken_at IS NULL AND deadline>clock_timestamp() RETURNING id",
        )
        .bind(p.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let verifier = key.open_extension("reader.verifier", p.id, &p.verifier)?;
        tx.commit().await?;
        Ok(Exchange {
            client,
            flow: p.id,
            verifier,
            owner,
            authority: p.authority,
        })
    }

    pub async fn stage_reader_consent(
        &self,
        request: Exchange,
        tokens: Issued<'_>,
        key: &Keyring,
    ) -> Result<(), Error> {
        tokens.check()?;
        let mut tx = self.pool.begin().await?;
        let connection = request.client.connection_id;
        if reader(&mut tx, &request.owner, connection).await? != request.authority {
            return Err(Error::Denied);
        }
        vacant(&mut tx, request.owner.id, connection).await?;
        let a = app(&mut tx, connection).await?.ok_or(Error::Denied)?;
        if a.registration != request.client.registration
            || a.company_id != request.client.company_id
        {
            return Err(Error::Denied);
        }
        let access = key.seal_extension("reader.pending_access", request.flow, tokens.access)?;
        let refresh = key.seal_extension("reader.pending_refresh", request.flow, tokens.refresh)?;
        sqlx::query("UPDATE knowledge_oauth_flows SET subject=$2,staged_access=$3,staged_refresh=$4,token_expiry=$5,account_label=$9
            WHERE id=$1 AND taken_at IS NOT NULL AND deadline>clock_timestamp() AND subject IS NULL
            AND employee=$6 AND session_id=$7 AND registration=$8 RETURNING id")
            .bind(request.flow).bind(tokens.subject).bind(access).bind(refresh).bind(tokens.expires_at)
            .bind(request.owner.id).bind(request.owner.session).bind(a.registration).bind(tokens.label)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn confirm_reader_consent(
        &self,
        who: &Human,
        connection: Uuid,
        flow: Uuid,
        key: &Keyring,
    ) -> Result<Uuid, Error> {
        #[derive(FromRow)]
        struct Staged {
            subject: String,
            account_label: Option<String>,
            staged_access: Vec<u8>,
            staged_refresh: Vec<u8>,
            token_expiry: DateTime<Utc>,
        }
        let mut tx = self.pool.begin().await?;
        let authority = reader(&mut tx, who, connection).await?;
        let client = app(&mut tx, connection).await?.ok_or(Error::Denied)?;
        let s: Staged = sqlx::query_as(
            "DELETE FROM knowledge_oauth_flows WHERE id=$1 AND session_id=$2
             AND employee=$3 AND registration=$4 AND authority=$5 AND subject IS NOT NULL
             AND token_expiry>clock_timestamp()+interval '30 seconds' AND deadline>clock_timestamp()
             RETURNING subject,account_label,staged_access,staged_refresh,token_expiry",
        )
        .bind(flow)
        .bind(who.session)
        .bind(who.id)
        .bind(client.registration)
        .bind(authority)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let id = Uuid::new_v4();
        let access = key.open_extension("reader.pending_access", flow, &s.staged_access)?;
        let refresh = key.open_extension("reader.pending_refresh", flow, &s.staged_refresh)?;
        let secret = key.seal_extension("knowledge.identity", id, &access)?;
        let renewal = key.seal_extension("reader.refresh", id, &refresh)?;
        let consent = Utc::now() + Duration::days(30);
        sqlx::query("INSERT INTO knowledge_identities(id,connection_id,principal_id,subject,secret,expires_at)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING RETURNING id")
            .bind(id).bind(connection).bind(who.id).bind(s.subject).bind(secret).bind(s.token_expiry.min(consent))
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("a source identity already exists"))?;
        sqlx::query("INSERT INTO knowledge_oauth_grants(identity_id,registration,consent_until,refresh_secret,account_label)
            VALUES($1,$2,$3,$4,$5)").bind(id).bind(client.registration).bind(consent).bind(renewal).bind(s.account_label)
            .execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id,
            None,
            "knowledge.oauth_confirmed",
            json!({"id":id,"connection":connection,
            "registration":client.registration,"consent_until":consent}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn cancel_reader_consent(
        &self,
        who: &Human,
        connection: Uuid,
        flow: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        sqlx::query("DELETE FROM knowledge_oauth_flows f USING knowledge_oauth_apps a
            WHERE f.registration=a.registration AND a.connection_id=$1 AND f.employee=$2 AND f.session_id=$3 AND f.id=$4
            RETURNING f.id")
            .bind(connection).bind(who.id).bind(who.session).bind(flow)
            .fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok(())
    }
}
