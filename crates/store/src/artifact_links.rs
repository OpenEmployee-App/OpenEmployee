use chrono::{DateTime, Utc};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    ArtifactRevision, Error, Human, Keyring, Store,
    admin::checked_endpoint,
    artifacts::{ArtifactDelivery, Viewer, load, require_file_review},
    jobs::lock_task,
    work::{Tx, can_review, current_human, log},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigureDelivery {
    pub endpoint: String,
    pub credential: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateLink {
    pub recipient: String,
    pub days: i32,
}

#[derive(Serialize)]
pub struct Link {
    pub id: Uuid,
    pub path: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize)]
struct Recipient {
    id: Uuid,
    recipient: String,
    expires_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct Delivery {
    id: Uuid,
    endpoint: String,
    secret: Option<Vec<u8>>,
}

pub struct VerificationMail {
    pub endpoint: String,
    pub recipient: String,
    pub code: String,
    pub expires_at: DateTime<Utc>,
    id: Uuid,
    secret: Option<Vec<u8>>,
}

impl VerificationMail {
    pub fn credential(&self, key: Option<&Keyring>) -> Result<Option<Zeroizing<String>>, Error> {
        self.secret
            .as_ref()
            .map(|bytes| {
                key.ok_or(Error::Invalid("credential key unavailable"))?
                    .open_extension("artifact.email", self.id, bytes)
            })
            .transpose()
    }
}

fn digest(token: &str) -> Result<String, Error> {
    if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(sha256(token.as_bytes()))
    } else {
        Err(Error::NotFound)
    }
}

fn email(value: &str) -> bool {
    let Some((local, host)) = value.split_once('@') else {
        return false;
    };
    (1..=64).contains(&local.len())
        && value.len() <= 254
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+_-".contains(&b))
        && host.contains('.')
        && host.split('.').all(|s| {
            !s.is_empty()
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

async fn delivery(tx: &mut Tx<'_>) -> Result<Delivery, Error> {
    // Disabling the relay must also revoke invitations being created.
    sqlx::query_as("SELECT id,endpoint,secret FROM external_delivery WHERE singleton FOR SHARE")
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Conflict(
            "external link verification is not configured",
        ))
}

async fn eligible(tx: &mut Tx<'_>, file: &ArtifactRevision) -> Result<bool, Error> {
    Ok(file.audience != "draft"
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM task_knowledge_dependencies WHERE task_id=$1)",
        )
        .bind(file.task_id)
        .fetch_one(&mut **tx)
        .await?
        && crate::live::controls(tx)
            .await?
            .allows_effect("artifact.external.share"))
}

pub(crate) async fn current_recipient(
    tx: &mut Tx<'_>,
    file: &ArtifactRevision,
    link: Uuid,
    challenge: i32,
    address: &str,
) -> Result<(), Error> {
    if !eligible(tx, file).await?
        || !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM artifact_links l
                WHERE l.id=$1 AND l.revision_id=$2 AND l.challenges=$3 AND l.recipient=$4
                  AND l.revoked_at IS NULL AND l.expires_at>clock_timestamp()
                  AND l.code_hash IS NULL AND l.code_expires_at>clock_timestamp()
                  AND EXISTS(SELECT FROM external_delivery))",
        )
        .bind(link)
        .bind(file.id)
        .bind(challenge)
        .bind(address)
        .fetch_one(&mut **tx)
        .await?
    {
        return Err(Error::NotFound);
    }
    Ok(())
}

impl Store {
    pub fn recipient_tag(revision: Uuid, after: Option<Uuid>, page: &serde_json::Value) -> String {
        let digest = sha256(&canonical_json(&json!([revision, after, page])));
        format!("\"{digest}\"")
    }

    /// Recheck the buffered page without disclosing addresses or counting
    /// the same admin inspection twice.
    pub async fn external_recipient_tag(
        &self,
        human: &Human,
        revision: Uuid,
        after: Option<Uuid>,
    ) -> Result<String, Error> {
        let page = self.recipient_page(human, revision, after, false).await?;
        Ok(Self::recipient_tag(revision, after, &page))
    }

    /// A link can be disabled after creation but before it is shown or copied.
    /// No other recipient, even at the same address, can stand in for this ID.
    pub async fn recheck_external_invitation(
        &self,
        human: &Human,
        revision: Uuid,
        link: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let file = load(&mut tx, revision).await?;
        let task = lock_task(&mut tx, file.task_id).await?;
        require_file_review(&mut tx, human, task.team_id).await?;
        if !eligible(&mut tx, &file).await?
            || !crate::task_evidence::readable(&mut tx, task.id, human.id).await?
            || !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM artifact_links l JOIN artifact_revisions r ON r.id=l.revision_id
                 WHERE l.id=$1 AND l.revision_id=$2 AND l.requested_by=$3 AND l.revoked_at IS NULL
                   AND l.expires_at>clock_timestamp() AND r.expires_at>clock_timestamp()
                   AND EXISTS(SELECT FROM external_delivery))",
            )
            .bind(link)
            .bind(revision)
            .bind(human.id)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn external_recipients(
        &self,
        human: &Human,
        revision: Uuid,
        after: Option<Uuid>,
    ) -> Result<serde_json::Value, Error> {
        self.recipient_page(human, revision, after, true).await
    }

    async fn recipient_page(
        &self,
        human: &Human,
        revision: Uuid,
        after: Option<Uuid>,
        inspect: bool,
    ) -> Result<serde_json::Value, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let file = load(&mut tx, revision).await?;
        let task = lock_task(&mut tx, file.task_id).await?;
        if file.audience == "draft"
            || !can_review(&mut tx, human.id, task.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task.id, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let status = if !eligible(&mut tx, &file).await? {
            "restricted"
        } else if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM external_delivery)")
            .fetch_one(&mut *tx)
            .await?
        {
            "available"
        } else {
            "unconfigured"
        };
        // An expired or revoked cursor still identifies its place in this
        // revision. A different revision cannot be used to probe recipients.
        let mut rows: Vec<Recipient> = sqlx::query_as(
            "SELECT id,recipient,expires_at FROM artifact_links
             WHERE revision_id=$1 AND revoked_at IS NULL AND expires_at>clock_timestamp()
               AND ($2::uuid IS NULL OR (expires_at,id)>(
                 SELECT expires_at,id FROM artifact_links WHERE revision_id=$1 AND id=$2))
             ORDER BY expires_at,id LIMIT 26",
        )
        .bind(revision)
        .bind(after)
        .fetch_all(&mut *tx)
        .await?;
        let next = (rows.len() > 25).then(|| rows[24].id);
        rows.truncate(25);
        if inspect && kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task.id),
                "admin.artifact_recipients_inspected",
                json!({"revision_id":revision,"count":rows.len()}),
            )
            .await?;
        }
        require_file_review(&mut tx, human, task.team_id).await?;
        load(&mut tx, revision).await?;
        tx.commit().await?;
        Ok(json!({"status":status,"items":rows,"next_after":next}))
    }

    pub async fn disable_external_delivery(&self, human: &Human) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query("DELETE FROM external_delivery WHERE singleton")
            .execute(&mut *tx)
            .await?;
        let revoked=sqlx::query("UPDATE artifact_links SET revoked_at=clock_timestamp(),code_hash=NULL WHERE revoked_at IS NULL")
            .execute(&mut *tx).await?.rows_affected();
        log(
            &mut tx,
            human.id,
            None,
            "artifact.external_delivery_disabled",
            json!({"revoked":revoked}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn configure_external_delivery(
        &self,
        human: &Human,
        mut input: ConfigureDelivery,
        key: Option<&Keyring>,
    ) -> Result<(), Error> {
        let endpoint = checked_endpoint(&input.endpoint)?;
        let id = Uuid::new_v4();
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let secret = input
            .credential
            .take()
            .map(Zeroizing::new)
            .map(|token| {
                key.ok_or(Error::Invalid("credential key unavailable"))?
                    .seal_extension("artifact.email", id, &token)
            })
            .transpose()?;
        sqlx::query("INSERT INTO external_delivery(id,endpoint,secret) VALUES($1,$2,$3)
            ON CONFLICT(singleton) DO UPDATE SET id=excluded.id,endpoint=excluded.endpoint,secret=excluded.secret")
            .bind(id).bind(endpoint.as_str()).bind(secret).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "artifact.external_delivery_configured",
            json!({}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn external_link(
        &self,
        human: &Human,
        revision: Uuid,
        input: CreateLink,
    ) -> Result<Link, Error> {
        if !email(&input.recipient) || !(1..=30).contains(&input.days) {
            return Err(Error::Invalid("external recipient or validity"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        delivery(&mut tx).await?;
        let version = load(&mut tx, revision).await?;
        let task = lock_task(&mut tx, version.task_id).await?;
        if !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::NotFound);
        }
        // An email challenge does not establish membership in an upstream
        // collection. Check again at challenge and redemption, even for
        // links minted before the task acquired a knowledge dependency.
        if !eligible(&mut tx, &version).await? {
            return Err(Error::Denied);
        }
        let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let id = Uuid::new_v4();
        let expires_at=sqlx::query_scalar("INSERT INTO artifact_links(id,revision_id,requested_by,token_hash,recipient,expires_at)
            VALUES($1,$2,$3,$4,$5,least($6,clock_timestamp()+make_interval(days=>$7))) RETURNING expires_at")
            .bind(id).bind(revision).bind(human.id).bind(digest(&token)?).bind(input.recipient)
            .bind(version.expires_at).bind(input.days).fetch_one(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task.id),
            "artifact.external_link_created",
            json!({"id":id,"revision_id":revision}),
        )
        .await?;
        // Don't commit an invitation after waiting past the end of the
        // review appointment, the sign-in, or this revision's retention.
        require_file_review(&mut tx, human, task.team_id).await?;
        load(&mut tx, revision).await?;
        tx.commit().await?;
        Ok(Link {
            id,
            path: format!("/shared/{token}"),
            expires_at,
        })
    }

    pub async fn revoke_external_link(&self, human: &Human, id: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task: Uuid = sqlx::query_scalar(
            "SELECT a.task_id FROM artifact_links l JOIN artifact_revisions r ON r.id=l.revision_id
            JOIN artifacts a ON a.id=r.artifact_id WHERE l.id=$1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let task = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, task.team_id).await? {
            return Err(Error::NotFound);
        }
        sqlx::query("UPDATE artifact_links SET revoked_at=coalesce(revoked_at,clock_timestamp()),code_hash=NULL WHERE id=$1")
            .bind(id).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            Some(task.id),
            "artifact.external_link_revoked",
            json!({"id":id}),
        )
        .await?;
        require_file_review(&mut tx, human, task.team_id).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn verification_mail(&self, token: &str) -> Result<VerificationMail, Error> {
        let hash = digest(token)?;
        let guid = Uuid::new_v4().simple().to_string();
        let code = guid[..8].to_owned();
        let code_hash = sha256(format!("{token}:{code}").as_bytes());
        let mut tx = self.pool.begin().await?;
        let target = delivery(&mut tx).await?;
        if !crate::live::controls(&mut tx)
            .await?
            .allows_effect("artifact.external.share")
        {
            return Err(Error::NotFound);
        }
        let out:Option<(String,DateTime<Utc>)>=sqlx::query_as("UPDATE artifact_links l SET code_hash=$2,guesses=0,
            code_expires_at=least(l.expires_at,clock_timestamp()+interval '10 minutes'),
            challenge_at=clock_timestamp(),challenges=challenges+1
            FROM artifact_revisions r WHERE l.revision_id=r.id AND l.token_hash=$1
            AND NOT EXISTS(SELECT 1 FROM artifacts a JOIN task_knowledge_dependencies d ON d.task_id=a.task_id WHERE a.id=r.artifact_id)
            AND l.revoked_at IS NULL AND l.expires_at>clock_timestamp() AND r.expires_at>clock_timestamp()
            AND r.audience<>'draft' AND challenges<5 AND (challenge_at IS NULL OR challenge_at<=clock_timestamp()-interval '60 seconds')
            RETURNING recipient,code_expires_at")
            .bind(hash).bind(code_hash).fetch_optional(&mut *tx).await?;
        let Some((recipient, expires_at)) = out else {
            return Err(Error::NotFound);
        };
        tx.commit().await?;
        Ok(VerificationMail {
            endpoint: target.endpoint,
            recipient,
            code,
            expires_at,
            id: target.id,
            secret: target.secret,
        })
    }

    pub async fn verify_external_download(
        &self,
        token: &str,
        code: &str,
    ) -> Result<ArtifactRevision, Error> {
        Ok(self.begin_external_download(token, code).await?.version)
    }

    pub async fn begin_external_download(
        &self,
        token: &str,
        code: &str,
    ) -> Result<ArtifactDelivery, Error> {
        if code.len() != 8 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::NotFound);
        }
        let hash = digest(token)?;
        let answer = sha256(format!("{token}:{code}").as_bytes());
        let mut tx = self.pool.begin().await?;
        delivery(&mut tx).await?;
        if !crate::live::controls(&mut tx)
            .await?
            .allows_effect("artifact.external.share")
        {
            return Err(Error::NotFound);
        }
        let attempted:Option<(Uuid,Uuid,Uuid,bool,i32,String)>=sqlx::query_as("UPDATE artifact_links l
            SET guesses=guesses+1,code_hash=CASE WHEN code_hash=$2 THEN NULL ELSE code_hash END
            FROM artifact_revisions r WHERE l.revision_id=r.id AND l.token_hash=$1
            AND NOT EXISTS(SELECT 1 FROM artifacts a JOIN task_knowledge_dependencies d ON d.task_id=a.task_id WHERE a.id=r.artifact_id)
            AND l.revoked_at IS NULL AND l.expires_at>clock_timestamp() AND r.expires_at>clock_timestamp()
            AND r.audience<>'draft' AND code_hash IS NOT NULL AND l.code_expires_at>clock_timestamp() AND guesses<5
            RETURNING l.id,l.revision_id,l.requested_by,l.code_hash IS NULL,l.challenges,l.recipient")
            .bind(hash).bind(answer).fetch_optional(&mut *tx).await?;
        let Some((link, revision, issuer, true, challenge, address)) = attempted else {
            tx.commit().await?;
            return Err(Error::NotFound);
        };
        let version = load(&mut tx, revision).await?;
        log(
            &mut tx,
            issuer,
            Some(version.task_id),
            "artifact.external_recipient_verified",
            json!({"link_id":link,"revision_id":revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(ArtifactDelivery {
            version,
            viewer: Viewer::Recipient {
                link,
                challenge,
                address,
            },
        })
    }

    /// Confirm a previously redeemed response. Never release another copy
    /// of the file, consume a guess or extend the verification window.
    pub async fn confirm_external_download(&self, token: &str, tag: &str) -> Result<(), Error> {
        if tag.len() != 64 || !tag.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::NotFound);
        }
        let mut tx = self.pool.begin().await?;
        let (link, revision, challenge, address): (Uuid, Uuid, i32, String) = sqlx::query_as(
            "SELECT id,revision_id,challenges,recipient FROM artifact_links
             WHERE token_hash=$1 AND revoked_at IS NULL AND expires_at>clock_timestamp()
             AND code_hash IS NULL AND code_expires_at>clock_timestamp() FOR SHARE",
        )
        .bind(digest(token)?)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let delivery = ArtifactDelivery {
            version: load(&mut tx, revision).await?,
            viewer: Viewer::Recipient {
                link,
                challenge,
                address,
            },
        };
        if delivery.grant_tag() != tag {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        self.recheck_artifact_delivery(&delivery).await
    }
}
