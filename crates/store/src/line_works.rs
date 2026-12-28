//! Operator-owned inbound bot. No installed employee grant or worker operations.
use crate::{
    Error, Human, Keyring, Store,
    chat_routing::{admin, public_origin},
    work::{Tx, log},
};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

mod pending;
pub use pending::{Delivery, Verification};

#[cfg(test)]
mod tests;

const SECRETS: &str = "line-works-receiver";

pub fn user_id(actor: &str) -> bool {
    (1..=128).contains(&actor.len())
        && !actor.eq_ignore_ascii_case("me")
        && actor.bytes().any(|b| b.is_ascii_alphanumeric())
        && !actor.bytes().all(|b| b.is_ascii_digit())
        && actor
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: Uuid,
    pub label: String,
    pub origin: String,
    pub team_id: Option<Uuid>,
    pub bot_id: i64,
    pub domain_id: i64,
}

impl Plan {
    pub fn preview(&self) -> Result<Value, Error> {
        if self.id.is_nil()
            || self.team_id.is_some_and(|id| id.is_nil())
            || !public_origin(&self.origin)
            || !(1..=9_007_199_254_740_991).contains(&self.bot_id)
            || !(1..=i64::from(i32::MAX)).contains(&self.domain_id)
            || !(1..=80).contains(&self.label.chars().count())
            || self.label.trim() != self.label
            || self.label.chars().any(char::is_control)
        {
            return Err(Error::Invalid("LINE WORKS bot settings"));
        }
        let review = json!({"plan":self,"audience":self.audience(),"scope":"line_works.selected_private_requests.v1",
            "reads":["bot.read","user.read"]});
        Ok(json!({"digest":sha256(&canonical_json(&review)),"review":review}))
    }

    fn audience(&self) -> String {
        format!("{}/api/v1/ingress/line-works/{}", self.origin, self.id)
    }
}

pub struct Access {
    id: Uuid,
    pub bot_id: u64,
    pub domain_id: u64,
    pub audience: String,
    revision: i64,
    digest: String,
    team_id: Option<Uuid>,
    secret: Zeroizing<String>,
    reader: Zeroizing<String>,
}

impl Access {
    pub fn signing_secret(&self) -> &str {
        &self.secret
    }
    pub fn reader(&self) -> &str {
        &self.reader
    }
}

fn credentials(id: Uuid, key: &Keyring, secret: &str, reader: &str) -> Result<Vec<u8>, Error> {
    if !(16..=512).contains(&secret.len())
        || !(16..=8192).contains(&reader.len())
        || secret == reader
        || !secret
            .bytes()
            .chain(reader.bytes())
            .all(|b| b.is_ascii_graphic())
    {
        return Err(Error::Invalid("LINE WORKS signing secret and read token"));
    }
    let wire = Zeroizing::new(serde_json::to_string(&(secret, reader))?);
    key.seal(SECRETS, id, &wire)
}

async fn load(tx: &mut Tx<'_>, id: Uuid, key: &Keyring) -> Result<Access, Error> {
    #[derive(sqlx::FromRow)]
    struct Stored {
        bot_id: i64,
        domain_id: i64,
        audience: String,
        revision: i64,
        digest: String,
        team_id: Option<Uuid>,
        secret: Vec<u8>,
    }
    let app: Stored = sqlx::query_as(
        "SELECT i.*,c.team_id,c.secret FROM line_works_ingress i
        JOIN connections c ON c.id=i.connection_id WHERE c.id=$1 AND c.enabled
        AND c.provider='line_works' AND c.secret IS NOT NULL FOR SHARE OF c,i",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let wire = key.open(SECRETS, id, &app.secret)?;
    let (secret, reader): (String, String) = serde_json::from_str(&wire)?;
    Ok(Access {
        id,
        bot_id: app.bot_id as u64,
        domain_id: app.domain_id as u64,
        audience: app.audience,
        revision: app.revision,
        digest: app.digest,
        team_id: app.team_id,
        secret: Zeroizing::new(secret),
        reader: Zeroizing::new(reader),
    })
}

impl Store {
    pub async fn line_works_receiver(&self, id: Uuid, key: &Keyring) -> Result<Access, Error> {
        let mut tx = self.pool.begin().await?;
        let access = load(&mut tx, id, key).await?;
        tx.commit().await?;
        Ok(access)
    }

    pub async fn configure_line_works(
        &self,
        human: &Human,
        plan: &Plan,
        digest: &str,
        credentials_in: (&str, &str),
        key: &Keyring,
    ) -> Result<Value, Error> {
        let (secret, reader) = credentials_in;
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let preview = plan.preview()?;
        if preview["digest"] != digest {
            return Err(Error::Conflict("Review LINE WORKS settings again."));
        }
        let sealed = credentials(plan.id, key, secret, reader)?;
        let inserted = sqlx::query(
            "INSERT INTO connections(id,label,provider,team_id,endpoint,secret)
            SELECT $1,$2,'line_works',$3,'https://www.worksapis.com/v1.0',$4
            WHERE ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM teams WHERE id=$3))
              AND NOT EXISTS(SELECT 1 FROM slack_app_setups WHERE id=$1)
            ON CONFLICT DO NOTHING",
        )
        .bind(plan.id)
        .bind(&plan.label)
        .bind(plan.team_id)
        .bind(sealed)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            // The provider signs the body, not the bot ID header. Never share
            // a callback key across two locally registered bots.
            let result=sqlx::query("INSERT INTO line_works_ingress(connection_id,bot_id,domain_id,audience,signing_tag,digest)
                VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
                .bind(plan.id).bind(plan.bot_id).bind(plan.domain_id).bind(plan.audience())
                .bind(sha256(secret.as_bytes())).bind(digest).execute(&mut *tx).await?;
            if result.rows_affected() != 1 {
                return Err(Error::Conflict("Check the existing LINE WORKS receiver."));
            }
            log(
                &mut tx,
                human.id(),
                None,
                "line_works.configured",
                json!({"connection":plan.id,"digest":digest}),
            )
            .await?;
        } else {
            let app = load(&mut tx, plan.id, key).await?;
            if app.digest != digest
                || app.team_id != plan.team_id
                || app.signing_secret() != secret
                || app.reader() != reader
            {
                return Err(Error::Conflict(
                    "Check the existing LINE WORKS credentials or receiver.",
                ));
            }
        }
        tx.commit().await?;
        Ok(preview)
    }

    pub async fn line_works_status(&self, human: &Human) -> Result<Vec<Value>, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        let rows=sqlx::query_scalar("SELECT jsonb_build_object('connection',c.id,'label',c.label,
            'bot_id',i.bot_id,'domain_id',i.domain_id,'audience',i.audience,'revision',i.revision,
            'pending',count(m.id) FILTER (WHERE m.status='pending'),
            'received',count(m.id) FILTER (WHERE m.status='received'),
            'unconfirmed',count(m.id) FILTER (WHERE m.status NOT IN ('received','pending')))
            FROM connections c JOIN line_works_ingress i ON i.connection_id=c.id
            LEFT JOIN line_works_pending m ON m.connection_id=c.id AND m.received_at>now()-interval '24 hours'
            WHERE c.enabled AND c.provider='line_works' AND c.secret IS NOT NULL GROUP BY c.id,i.connection_id ORDER BY c.label,c.id")
            .fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn renew_line_works_reader(
        &self,
        human: &Human,
        id: Uuid,
        revision: i64,
        reader: &str,
        key: &Keyring,
    ) -> Result<i64, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, human).await?;
        sqlx::query("SELECT id FROM connections WHERE id=$1 AND provider='line_works' FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let access = load(&mut tx, id, key).await?;
        if access.revision != revision {
            return Err(Error::Conflict(
                "Refresh the LINE WORKS receiver before renewal.",
            ));
        }
        let sealed = credentials(id, key, access.signing_secret(), reader)?;
        sqlx::query("UPDATE connections SET secret=$2 WHERE id=$1")
            .bind(id)
            .bind(sealed)
            .execute(&mut *tx)
            .await?;
        let next:i64=sqlx::query_scalar("UPDATE line_works_ingress SET revision=revision+1 WHERE connection_id=$1 RETURNING revision")
            .bind(id).fetch_one(&mut *tx).await?;
        log(
            &mut tx,
            human.id(),
            None,
            "line_works.reader_renewed",
            json!({"connection":id,"revision":next}),
        )
        .await?;
        tx.commit().await?;
        Ok(next)
    }
}
