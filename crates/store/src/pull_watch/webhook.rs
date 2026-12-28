use super::*;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::collections::BTreeSet;

fn number(v: &Value) -> Result<i32, Error> {
    v.as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or(Error::Invalid("pull number"))
}
fn commit(v: &Value) -> Result<&str, Error> {
    v.as_str()
        .filter(|s| s.len() == 40 && git_object(s))
        .ok_or(Error::Invalid("pull head"))
}

// A notice only invalidates or schedules a read. No outcome, author,
// inspection URL, text or credential may come from its payload.
impl Store {
    pub async fn notice_pull_watch(
        &self,
        watch: Uuid,
        delivery: Uuid,
        kind: &str,
        signature: &[u8],
        raw: &[u8],
        key: &Keyring,
    ) -> Result<bool, Error> {
        if delivery.is_nil() || raw.is_empty() || raw.len() > 2_097_152 || !valid_id(kind) {
            return Err(Error::Invalid("GitHub notice"));
        }
        let mut tx = self.postgres().begin().await?;
        let cfg = locked(&mut tx, watch).await?;
        let secret = key.open_extension(
            HOOK,
            watch,
            cfg.webhook_key.as_deref().ok_or(Error::Denied)?,
        )?;
        let mut mac =
            Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| Error::Denied)?;
        mac.update(raw);
        mac.verify_slice(signature).map_err(|_| Error::Denied)?;
        let body: Value = serde_json::from_slice(raw)?;
        if body["repository"]["node_id"] != cfg.repository_id
            || body["repository"]["full_name"] != cfg.repository
        {
            return Err(Error::Denied);
        }
        let digest = sha256(raw);
        let inserted = sqlx::query(
            "INSERT INTO github_pull_events(watch_id,delivery_id,kind,digest)
            VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(watch)
        .bind(delivery)
        .bind(kind)
        .bind(&digest)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if !inserted {
            let same:bool=sqlx::query_scalar("SELECT kind=$3 AND digest=$4 FROM github_pull_events WHERE watch_id=$1 AND delivery_id=$2")
                .bind(watch).bind(delivery).bind(kind).bind(digest).fetch_one(&mut *tx).await?;
            if !same {
                return Err(Error::Conflict("GitHub delivery changed"));
            }
            tx.commit().await?;
            return Ok(false);
        }
        let mut numbers = BTreeSet::new();
        let mut pull_id = None;
        let mut announced = None;
        let mut match_head = None;
        match kind {
            "ping" => (),
            "pull_request" | "pull_request_review" | "pull_request_review_thread" => {
                let pr = &body["pull_request"];
                let n = number(&pr["number"])?;
                if body.get("number").is_some_and(|v| v != n)
                    || pr["base"]["repo"]["node_id"] != cfg.repository_id
                    || pr["base"]["repo"]["full_name"] != cfg.repository
                {
                    return Err(Error::Denied);
                }
                pull_id = Some(
                    pr["node_id"]
                        .as_str()
                        .filter(|id| github::node_id(id))
                        .ok_or(Error::Invalid("pull identity"))?,
                );
                if kind == "pull_request"
                    && matches!(
                        body["action"].as_str(),
                        Some("opened" | "reopened" | "synchronize")
                    )
                {
                    announced = Some(commit(&pr["head"]["sha"])?);
                }
                numbers.insert(n);
            }
            "check_run" | "check_suite" => {
                let check = &body[kind];
                match_head = Some(commit(&check["head_sha"])?);
                let pulls = check["pull_requests"]
                    .as_array()
                    .ok_or(Error::Invalid("check pull list"))?;
                if pulls.len() > 100 {
                    return Err(Error::Invalid("check pull count"));
                }
                for pr in pulls {
                    numbers.insert(number(&pr["number"])?);
                }
            }
            "status" => match_head = Some(commit(&body["sha"])?),
            _ => return Err(Error::Invalid("unsupported GitHub notice")),
        }
        if let Some(head) = match_head {
            let affected:Vec<i32>=sqlx::query_scalar("SELECT number FROM github_pull_reviews
                WHERE watch_id=$1 AND (announced_head=$2 OR (announced_head IS NULL AND head=$2)) AND state<>'closed'")
                .bind(watch).bind(head).fetch_all(&mut *tx).await?;
            numbers.extend(affected);
        }
        for n in numbers {
            enqueue(&mut tx, watch, n, pull_id, announced).await?;
        }
        tx.commit().await?;
        Ok(true)
    }
}

pub(super) async fn enqueue(
    tx: &mut Tx<'_>,
    watch: Uuid,
    n: i32,
    pull_id: Option<&str>,
    announced: Option<&str>,
) -> Result<(), Error> {
    sqlx::query("INSERT INTO github_pull_reviews(watch_id,number,pull_id,announced_head)
                VALUES($1,$2,$3,$4)
                ON CONFLICT(watch_id,number) DO UPDATE SET
                   pull_id=coalesce(github_pull_reviews.pull_id,excluded.pull_id),
                   announced_head=coalesce(excluded.announced_head,github_pull_reviews.announced_head),
                   generation=github_pull_reviews.generation+1,state='queued',reason=NULL,evidence=NULL,
                   security_state=CASE WHEN excluded.announced_head IS NOT NULL
                       AND excluded.announced_head IS DISTINCT FROM github_pull_reviews.security_head
                       THEN 'pending' ELSE github_pull_reviews.security_state END,
                   security_head=CASE WHEN excluded.announced_head IS NOT NULL
                       AND excluded.announced_head IS DISTINCT FROM github_pull_reviews.security_head
                       THEN NULL ELSE github_pull_reviews.security_head END,
                   security_report=CASE WHEN excluded.announced_head IS NOT NULL
                       AND excluded.announced_head IS DISTINCT FROM github_pull_reviews.security_head
                       THEN NULL ELSE github_pull_reviews.security_report END,
                   security_checked_at=CASE WHEN excluded.announced_head IS NOT NULL
                       AND excluded.announced_head IS DISTINCT FROM github_pull_reviews.security_head
                       THEN NULL ELSE github_pull_reviews.security_checked_at END,
                   lease=NULL,lease_until=NULL,next_check_at=clock_timestamp(),failures=0
                WHERE github_pull_reviews.pull_id IS NULL OR excluded.pull_id IS NULL
                   OR github_pull_reviews.pull_id=excluded.pull_id RETURNING number")
                .bind(watch).bind(n).bind(pull_id).bind(announced).fetch_optional(&mut **tx).await?
                .ok_or(Error::Conflict("pull identity changed"))?;
    Ok(())
}
