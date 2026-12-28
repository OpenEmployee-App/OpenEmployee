//! User-verifying, discoverable passkeys. Never return WebAuthn state to a client.
use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;
use webauthn_rs::prelude::*;

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct Site {
    origin: String,
    rp: Webauthn,
}

impl Site {
    pub fn new(origin: &str) -> Result<Self, Error> {
        let fail = || Error::Invalid("passkey origin");
        let url = Url::parse(origin).map_err(|_| fail())?;
        let host = url.domain().ok_or_else(fail)?;
        if url.origin().ascii_serialization() != origin
            || url.scheme() != "https"
            || !host.contains('.')
            || host.ends_with('.')
            || host.contains('*')
        {
            return Err(fail());
        }
        let rp = WebauthnBuilder::new(host, &url)
            .map_err(|_| fail())?
            .rp_name("OpenEmployee")
            .timeout(std::time::Duration::from_secs(180))
            .build()
            .map_err(|_| fail())?;
        Ok(Self {
            origin: origin.to_owned(),
            rp,
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }
}

#[derive(FromRow)]
struct Account {
    user_handle: Uuid,
    origin: String,
    revision: i64,
    require_oidc: bool,
    suspended: bool,
}

#[derive(Serialize, Deserialize)]
struct Register {
    state: PasskeyRegistration,
    handle: Uuid,
    label: String,
    require_oidc: bool,
    invitation: bool,
}

#[derive(FromRow)]
struct Pending {
    principal_id: Option<Uuid>,
    session_id: Option<Uuid>,
    account_revision: Option<i64>,
    state: Json<Value>,
}

#[derive(Serialize)]
pub struct Registration {
    pub recovery_codes: Vec<String>,
}

fn digest(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn code() -> String {
    format!(
        "recover-{}-{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    )
}

pub(crate) async fn operator_recovery(
    tx: &mut Tx<'_>,
    person: Uuid,
) -> Result<Option<String>, Error> {
    let secret = code();
    sqlx::query(
        "DELETE FROM local_passkey_recovery WHERE principal_id=$1 AND expires_at IS NOT NULL",
    )
    .bind(person)
    .execute(&mut **tx)
    .await?;
    let inserted = sqlx::query(
        "INSERT INTO local_passkey_recovery(digest,principal_id,expires_at)
        SELECT $1,principal_id,clock_timestamp()+interval '10 minutes'
        FROM local_passkey_accounts WHERE principal_id=$2",
    )
    .bind(digest(&secret))
    .bind(person)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(None);
    }
    sqlx::query("DELETE FROM local_passkey_challenges WHERE principal_id=$1 AND purpose='recover'")
        .bind(person)
        .execute(&mut **tx)
        .await?;
    log(
        tx,
        person,
        None,
        "identity.passkey_admin_recovery_issued",
        json!({}),
    )
    .await?;
    Ok(Some(secret))
}

async fn lock(tx: &mut Tx<'_>, person: Uuid) -> Result<(String, Option<Account>), Error> {
    let name:String=sqlx::query_scalar("SELECT name FROM principals WHERE id=$1 AND enabled AND kind IN ('employee','admin') FOR UPDATE")
        .bind(person).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let account =
        sqlx::query_as("SELECT * FROM local_passkey_accounts WHERE principal_id=$1 FOR UPDATE")
            .bind(person)
            .fetch_optional(&mut **tx)
            .await?;
    Ok((name, account))
}

// A local employee token (including one issued by an administrator) never
// authorizes initial enrollment. Changes require an existing, fresh passkey.
async fn check(
    tx: &mut Tx<'_>,
    who: &Human,
    account: Option<&Account>,
    site: &Site,
) -> Result<bool, Error> {
    let kind = current_human(tx, who).await?;
    let (method, proof,fresh):(Option<String>,bool,bool)=sqlx::query_as(
        "SELECT proof_kind,EXISTS(SELECT FROM verified_employee_sessions v WHERE v.session_id=s.session_id),
         coalesce(issued_at>clock_timestamp()-interval '5 minutes',false) FROM sessions s
         WHERE session_id=$1 AND principal_id=$2")
        .bind(who.session).bind(who.id).fetch_one(&mut **tx).await?;
    if !fresh {
        return Err(Error::Denied);
    }
    if let Some(a) = account {
        let strong: bool =
            sqlx::query_scalar("SELECT passkey_id IS NOT NULL FROM sessions WHERE session_id=$1")
                .bind(who.session)
                .fetch_one(&mut **tx)
                .await?;
        if !strong || a.suspended || a.origin != site.origin {
            return Err(Error::Denied);
        }
        Ok(a.require_oidc)
    } else if (kind == "admin" && method.is_none()) || (kind == "employee" && proof) {
        Ok(method.as_deref() == Some("oidc"))
    } else {
        Err(Error::Denied)
    }
}

async fn fence(tx: &mut Tx<'_>, person: Uuid, event: &str) -> Result<(), Error> {
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1 AND revoked_at IS NULL")
        .bind(person).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM local_passkey_challenges WHERE principal_id=$1")
        .bind(person)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM local_passkey_invitations WHERE principal_id=$1")
        .bind(person)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE local_passkey_accounts SET revision=revision+1 WHERE principal_id=$1")
        .bind(person)
        .execute(&mut **tx)
        .await?;
    log(tx, person, None, event, json!({})).await
}

impl Store {
    /// DB operator only. The recipient must be verified and the invitation
    /// delivered out of band. This issues neither a session nor app consent.
    pub async fn passkey_invitation(
        &self,
        site: &Site,
        administrator: Uuid,
        person: Uuid,
    ) -> Result<String, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, &Human::internal(administrator)).await? != "admin" {
            return Err(Error::Denied);
        }
        let (_, account) = lock(&mut tx, person).await?;
        let employee: bool =
            sqlx::query_scalar("SELECT kind='employee' FROM principals WHERE id=$1")
                .bind(person)
                .fetch_one(&mut *tx)
                .await?;
        if !employee || account.is_some_and(|a| !a.suspended || a.origin != site.origin()) {
            return Err(Error::Denied);
        }
        let secret = format!(
            "invite-{}-{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        sqlx::query(
            "DELETE FROM local_passkey_challenges WHERE principal_id=$1 AND purpose='recover'",
        )
        .bind(person)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO local_passkey_invitations (principal_id,origin,digest)
            VALUES ($1,$2,$3) ON CONFLICT (principal_id) DO UPDATE SET origin=excluded.origin,
            digest=excluded.digest,expires_at=excluded.expires_at",
        )
        .bind(person)
        .bind(site.origin())
        .bind(digest(&secret))
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            administrator,
            None,
            "identity.passkey_invitation_issued",
            json!({"employee":person,"method":"database_operator"}),
        )
        .await?;
        tx.commit().await?;
        Ok(secret)
    }

    pub async fn needs_passkey_for_oidc(&self, token: &str) -> Result<bool, Error> {
        Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM sessions s JOIN local_passkey_accounts a USING(principal_id)
            WHERE s.digest=$1 AND proof_kind='oidc' AND passkey_id IS NULL AND s.revoked_at IS NULL
            AND s.expires_at>clock_timestamp())")
            .bind(digest(token)).fetch_one(&self.pool).await?)
    }

    pub async fn close_passkey_session(&self, who: &Human) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let count = sqlx::query(
            "UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1
            AND session_id=$2 AND revoked_at IS NULL AND passkey_id IS NOT NULL",
        )
        .bind(who.id)
        .bind(who.session)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if count != 1 {
            return Err(Error::Denied);
        }
        log(
            &mut tx,
            who.id,
            None,
            "identity.passkey_signed_out",
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    async fn limit_passkeys(&self, purpose: &str, cap: i32) -> Result<(), Error> {
        // Count before lookup and outside the ceremony transaction: failures
        // must also consume the same shared, bounded allowance on all replicas.
        let allowed:bool=sqlx::query_scalar(
            "INSERT INTO local_passkey_limits AS a VALUES($1,clock_timestamp(),1)
             ON CONFLICT(purpose) DO UPDATE SET
             attempts=CASE WHEN a.starts_at<now()-interval '1 minute' THEN 1 ELSE least(a.attempts+1,$2+1) END,
             starts_at=CASE WHEN a.starts_at<now()-interval '1 minute' THEN clock_timestamp() ELSE a.starts_at END
             RETURNING attempts <= $2")
            .bind(purpose).bind(cap).fetch_one(&self.pool).await?;
        if !allowed {
            return Err(Error::Denied);
        }
        sqlx::query("DELETE FROM local_passkey_challenges WHERE expires_at<=clock_timestamp()")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn take(&self, site: &Site, id: Uuid, purpose: &str) -> Result<Pending, Error> {
        // Consume even on invalid signatures, retries and lost HTTP responses.
        sqlx::query_as(
            "DELETE FROM local_passkey_challenges
            WHERE id=$1 AND origin=$2 AND purpose=$3 AND expires_at>clock_timestamp()
            RETURNING principal_id,session_id,account_revision,state",
        )
        .bind(id)
        .bind(site.origin())
        .bind(purpose)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::Denied)
    }

    pub async fn passkey_status(&self, site: &Site, who: &Human) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        let (_, a) = lock(&mut tx, who.id).await?;
        current_human(&mut tx, who).await?;
        let editable = match check(&mut tx, who, a.as_ref(), site).await {
            Ok(_) => true,
            Err(Error::Denied) => false,
            Err(e) => return Err(e),
        };
        let keys: Json<Value> = sqlx::query_scalar(
            "SELECT coalesce(jsonb_agg(jsonb_build_object(
           'id',p.id,'label',p.label,'added_at',p.added_at,'last_used_at',p.last_used_at,
           'current',p.id=s.passkey_id) ORDER BY p.added_at),'[]'::jsonb)
           FROM local_passkeys p JOIN sessions s ON s.principal_id=p.principal_id
           WHERE p.principal_id=$1 AND s.session_id=$2",
        )
        .bind(who.id)
        .bind(who.session)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(json!({"editable":editable,"keys":keys,"registered":a.is_some()}))
    }

    pub async fn start_passkey_registration(
        &self,
        site: &Site,
        who: Option<&Human>,
        recovery: Option<&str>,
        label: &str,
    ) -> Result<Value, Error> {
        let label = label.trim();
        if label.is_empty() || label.len() > 80 || label.chars().any(char::is_control) {
            return Err(Error::Invalid("passkey label"));
        }
        let (person, purpose) = match (who, recovery) {
            (Some(w), None) => {
                self.limit_passkeys("register", 300).await?;
                (w.id, "register")
            }
            (None, Some(code)) => {
                self.limit_passkeys("recover", 30).await?;
                let person: Uuid = sqlx::query_scalar(
                    "SELECT principal_id FROM local_passkey_recovery
                    WHERE digest=$1 AND (expires_at IS NULL OR expires_at>clock_timestamp())
                    UNION ALL SELECT principal_id FROM local_passkey_invitations
                    WHERE digest=$1 AND expires_at>clock_timestamp()",
                )
                .bind(digest(code))
                .fetch_optional(&self.pool)
                .await?
                .ok_or(Error::Denied)?;
                (person, "recover")
            }
            _ => return Err(Error::Denied),
        };

        let mut tx = self.pool.begin().await?;
        let (name, a) = lock(&mut tx, person).await?;
        let invitation = recovery.is_some_and(|v| v.starts_with("invite-"));
        let require_oidc = if let Some(w) = who {
            check(&mut tx, w, a.as_ref(), site).await?
        } else if invitation {
            if a.as_ref()
                .is_some_and(|a| !a.suspended || a.origin != site.origin())
                || sqlx::query(
                    "DELETE FROM local_passkey_invitations WHERE digest=$1 AND principal_id=$2
                    AND origin=$3 AND expires_at>clock_timestamp()",
                )
                .bind(digest(recovery.ok_or(Error::Denied)?))
                .bind(person)
                .bind(site.origin())
                .execute(&mut *tx)
                .await?
                .rows_affected()
                    != 1
            {
                return Err(Error::Denied);
            }
            a.as_ref().is_some_and(|a| a.require_oidc)
        } else {
            let account = a
                .as_ref()
                .filter(|a| a.origin == site.origin())
                .ok_or(Error::Denied)?;
            if sqlx::query(
                "DELETE FROM local_passkey_recovery WHERE principal_id=$1 AND digest=$2
                    AND (expires_at IS NULL OR expires_at>clock_timestamp())",
            )
            .bind(person)
            .bind(digest(recovery.ok_or(Error::Denied)?))
            .execute(&mut *tx)
            .await?
            .rows_affected()
                != 1
            {
                return Err(Error::Denied);
            }
            log(
                &mut tx,
                person,
                None,
                "identity.passkey_recovery_started",
                json!({}),
            )
            .await?;
            account.require_oidc
        };
        let handle = a
            .as_ref()
            .map(|a| a.user_handle)
            .unwrap_or_else(Uuid::new_v4);
        let keys: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT credential_id FROM local_passkeys WHERE principal_id=$1")
                .bind(person)
                .fetch_all(&mut *tx)
                .await?;
        if keys.len() >= 8 && who.is_some() {
            return Err(Error::Conflict("Remove an unused passkey first."));
        }
        let (options, state) = site
            .rp
            .start_passkey_registration(
                handle,
                &format!("{name} ({})", &handle.to_string()[..8]),
                &name,
                Some(keys),
            )
            .map_err(|_| Error::Denied)?;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO local_passkey_challenges
           (origin,purpose,principal_id,session_id,account_revision,state)
           VALUES($1,$2,$3,$4,$5,$6) RETURNING id",
        )
        .bind(site.origin())
        .bind(purpose)
        .bind(person)
        .bind(who.and_then(|w| w.session))
        .bind(a.map(|a| a.revision))
        .bind(Json(Register {
            state,
            handle,
            label: label.to_owned(),
            require_oidc,
            invitation,
        }))
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        // The only passwordless path uses discoverable credentials.
        let mut options = serde_json::to_value(options)?;
        let selection = &mut options["publicKey"]["authenticatorSelection"];
        selection["residentKey"] = json!("required");
        selection["requireResidentKey"] = json!(true);
        Ok(json!({"id":id,"publicKey":options["publicKey"]}))
    }

    pub async fn register_passkey(
        &self,
        site: &Site,
        who: Option<&Human>,
        id: Uuid,
        credential: Value,
    ) -> Result<Registration, Error> {
        let recovering = who.is_none();
        let pending = self
            .take(site, id, if recovering { "recover" } else { "register" })
            .await?;
        let person = pending.principal_id.ok_or(Error::Denied)?;
        if pending.session_id != who.and_then(|w| w.session) || who.is_some_and(|w| w.id != person)
        {
            return Err(Error::Denied);
        }
        let details: Register = serde_json::from_value(pending.state.0)?;
        let reply: RegisterPublicKeyCredential = serde_json::from_value(credential)?;
        let passkey = site
            .rp
            .finish_passkey_registration(&reply, &details.state)
            .map_err(|_| Error::Denied)?;
        let mut tx = self.pool.begin().await?;
        let (_, a) = lock(&mut tx, person).await?;
        if a.as_ref().map(|a| a.revision) != pending.account_revision {
            return Err(Error::Denied);
        }
        if let Some(w) = who {
            check(&mut tx, w, a.as_ref(), site).await?;
        } else if details.invitation {
            if a.as_ref().is_some_and(|a| {
                !a.suspended || a.origin != site.origin() || a.user_handle != details.handle
            }) {
                return Err(Error::Denied);
            }
        } else if a
            .as_ref()
            .is_none_or(|a| a.origin != site.origin() || a.user_handle != details.handle)
        {
            return Err(Error::Denied);
        }
        if a.is_none() {
            sqlx::query(
                "INSERT INTO local_passkey_accounts(principal_id,user_handle,origin,require_oidc)
                VALUES($1,$2,$3,$4)",
            )
            .bind(person)
            .bind(details.handle)
            .bind(site.origin())
            .bind(details.require_oidc)
            .execute(&mut *tx)
            .await?;
        }
        let cred_id: &[u8] = passkey.cred_id().as_ref();
        let new_id: Uuid = sqlx::query_scalar(
            "INSERT INTO local_passkeys(principal_id,credential_id,credential,label)
           VALUES($1,$2,$3,$4) ON CONFLICT (credential_id) DO NOTHING RETURNING id",
        )
        .bind(person)
        .bind(cred_id)
        .bind(Json(&passkey))
        .bind(&details.label)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        if recovering {
            sqlx::query("DELETE FROM local_passkeys WHERE principal_id=$1 AND id<>$2")
                .bind(person)
                .bind(new_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query("UPDATE local_passkey_accounts SET suspended=false WHERE principal_id=$1")
                .bind(person)
                .execute(&mut *tx)
                .await?;
        }
        let mut codes = Vec::new();
        if a.is_none() || recovering {
            sqlx::query("DELETE FROM local_passkey_recovery WHERE principal_id=$1")
                .bind(person)
                .execute(&mut *tx)
                .await?;
            for _ in 0..6 {
                let secret = code();
                sqlx::query(
                    "INSERT INTO local_passkey_recovery (principal_id,digest) VALUES($1,$2)",
                )
                .bind(person)
                .bind(digest(&secret))
                .execute(&mut *tx)
                .await?;
                codes.push(secret);
            }
        }
        fence(
            &mut tx,
            person,
            if recovering {
                "identity.passkey_recovered"
            } else {
                "identity.passkey_enrolled"
            },
        )
        .await?;
        tx.commit().await?;
        Ok(Registration {
            recovery_codes: codes,
        })
    }

    pub async fn remove_passkey(&self, site: &Site, who: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let (_, a) = lock(&mut tx, who.id).await?;
        check(&mut tx, who, a.as_ref(), site).await?;
        if sqlx::query("DELETE FROM local_passkeys k USING sessions s
            WHERE k.principal_id=$1 AND k.id=$2 AND s.session_id=$3 AND s.passkey_id<>k.id
            AND EXISTS(SELECT FROM local_passkeys own WHERE own.id=s.passkey_id AND own.principal_id=$1)")
            .bind(who.id).bind(id).bind(who.session)
            .execute(&mut *tx).await?.rows_affected()!=1{return Err(Error::Denied)}
        fence(&mut tx, who.id, "identity.passkey_removed").await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn start_passkey_login(&self, site: &Site) -> Result<Value, Error> {
        self.limit_passkeys("login", 1200).await?;
        let (options, state) = site
            .rp
            .start_discoverable_authentication()
            .map_err(|_| Error::Denied)?;
        let id:Uuid=sqlx::query_scalar("INSERT INTO local_passkey_challenges(origin,purpose,state) VALUES($1,'login',$2) RETURNING id")
            .bind(site.origin()).bind(Json(state)).fetch_one(&self.pool).await?;
        Ok(json!({"id":id,"publicKey":options.public_key}))
    }

    pub async fn passkey_login(
        &self,
        site: &Site,
        id: Uuid,
        credential: Value,
        oidc: Option<&str>,
    ) -> Result<String, Error> {
        let pending = self.take(site, id, "login").await?;
        let reply: PublicKeyCredential = serde_json::from_value(credential)?;
        let (handle, credential_id) = site
            .rp
            .identify_discoverable_authentication(&reply)
            .map_err(|_| Error::Denied)?;
        let person:Uuid=sqlx::query_scalar("SELECT principal_id FROM local_passkey_accounts WHERE user_handle=$1 AND origin=$2 AND NOT suspended")
            .bind(handle).bind(site.origin()).fetch_optional(&self.pool).await?.ok_or(Error::Denied)?;
        let mut tx = self.pool.begin().await?;
        let (_, a) = lock(&mut tx, person).await?;
        let a = a
            .filter(|a| a.origin == site.origin && a.user_handle == handle && !a.suspended)
            .ok_or(Error::Denied)?;
        let (key,Json(mut passkey)):(Uuid,Json<Passkey>)=sqlx::query_as(
            "SELECT id,credential FROM local_passkeys WHERE principal_id=$1 AND credential_id=$2 FOR UPDATE")
            .bind(person).bind(credential_id).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let verified = site
            .rp
            .finish_discoverable_authentication_v2(
                &reply,
                serde_json::from_value(pending.state.0)?,
                &passkey,
            )
            .map_err(|_| Error::Denied)?;
        if !verified.user_verified() || passkey.update_credential(&verified).is_none() {
            return Err(Error::Denied);
        }
        sqlx::query(
            "UPDATE local_passkeys SET last_used_at=clock_timestamp(),credential=$2 WHERE id=$1",
        )
        .bind(key)
        .bind(Json(passkey))
        .execute(&mut *tx)
        .await?;
        let parent: Option<Uuid> = if let Some(token) = oidc {
            // The account lock serializes use of a company handoff across
            // replicas. Keep its parent row so IdP revocation still cascades.
            Some(sqlx::query_scalar("SELECT session_id FROM sessions s WHERE principal_id=$1 AND digest=$2 AND proof_kind='oidc'
                AND passkey_id IS NULL AND revoked_at IS NULL AND expires_at>clock_timestamp()
                AND NOT EXISTS (SELECT FROM sessions child WHERE child.passkey_parent=s.session_id)
                AND issued_at>clock_timestamp()-interval '5 minutes' FOR UPDATE")
                .bind(person).bind(digest(token)).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?)
        } else if a.require_oidc {
            return Err(Error::Denied);
        } else {
            None
        };
        let token = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        sqlx::query("INSERT INTO sessions(digest,principal_id,expires_at,passkey_id,passkey_parent,proof_kind,last_used_at)
            VALUES($1,$2,least(clock_timestamp()+interval '8 hours',(SELECT expires_at FROM sessions WHERE session_id=$4)),
                $3,$4,CASE WHEN $4::uuid IS NOT NULL THEN 'oidc' END,clock_timestamp())")
            .bind(digest(&token)).bind(person).bind(key).bind(parent).execute(&mut *tx).await?;
        log(
            &mut tx,
            person,
            None,
            "identity.passkey_signed_in",
            json!({"id":key}),
        )
        .await?;
        tx.commit().await?;
        Ok(token)
    }
}
