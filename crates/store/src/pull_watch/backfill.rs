use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub revision: i64,
    pub page: i32,
}

pub enum Backfill {
    Saved(Value),
    Read(Box<OperationAccess>),
}

fn result(queued: i32, page: i32) -> Value {
    json!({"queued":queued,"next":(queued==50).then_some(page+1)})
}

async fn authorized(
    tx: &mut Tx<'_>,
    who: &Human,
    id: Uuid,
    page: &Page,
    request: &str,
) -> Result<Watch, Error> {
    if !valid_id(request) || !(1..=100_000).contains(&page.page) {
        return Err(Error::Invalid("backfill page or request key"));
    }
    if !interactive(tx, who).await? {
        return Err(Error::Denied);
    }
    let watch = locked(tx, id).await?;
    if watch.revision != page.revision || watch.paused {
        return Err(Error::Conflict("watch is not active at that revision"));
    }
    Ok(watch)
}

impl Store {
    pub async fn start_pull_backfill(
        &self,
        who: &Human,
        id: Uuid,
        page: &Page,
        request: &str,
    ) -> Result<Backfill, Error> {
        let mut tx = self.postgres().begin().await?;
        let watch = authorized(&mut tx, who, id, page, request).await?;
        let existing: Option<(i64, i32, i32)> = sqlx::query_as(
            "SELECT revision,page,queued FROM github_pull_backfills
            WHERE watch_id=$1 AND actor_id=$2 AND request_key=$3",
        )
        .bind(id)
        .bind(who.id())
        .bind(request)
        .fetch_optional(&mut *tx)
        .await?;
        let outcome = if let Some((revision, number, queued)) = existing {
            if page.revision != revision || page.page != number {
                return Err(Error::Conflict("backfill request changed"));
            }
            Backfill::Saved(result(queued, number))
        } else {
            let (access, repo) = endpoint(&mut tx, watch.connection_id, watch.team_id).await?;
            if repo != watch.repository {
                return Err(Error::Denied);
            }
            Backfill::Read(Box::new(access))
        };
        tx.commit().await?;
        Ok(outcome)
    }

    pub async fn finish_pull_backfill(
        &self,
        who: &Human,
        id: Uuid,
        page: &Page,
        request: &str,
        payload: &Value,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let watch = authorized(&mut tx, who, id, page, request).await?;
        let rows = payload
            .as_array()
            .filter(|rows| rows.len() <= 50)
            .ok_or(Error::Conflict("invalid GitHub page"))?;
        let mut entries = BTreeMap::new();
        for row in rows {
            let number = row["number"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .filter(|n| *n > 0)
                .ok_or(Error::Conflict("invalid pull number"))?;
            let node = row["node_id"]
                .as_str()
                .filter(|s| github::node_id(s))
                .ok_or(Error::Conflict("invalid pull identity"))?;
            if row["state"] != "open"
                || row["base"]["repo"]["node_id"] != watch.repository_id
                || row["base"]["repo"]["full_name"] != watch.repository
                || entries.insert(number, node).is_some()
            {
                return Err(Error::Conflict("unexpected repository or duplicate pull"));
            }
        }
        let inserted = sqlx::query(
            "INSERT INTO github_pull_backfills(watch_id,actor_id,request_key,revision,page,queued)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(who.id())
        .bind(request)
        .bind(page.revision)
        .bind(page.page)
        .bind(entries.len() as i32)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 1;
        if inserted {
            for (number, node) in entries {
                webhook::enqueue(&mut tx, id, number, Some(node), None).await?;
            }
        }
        let count: i32 = sqlx::query_scalar(
            "SELECT queued FROM github_pull_backfills WHERE watch_id=$1
            AND actor_id=$2 AND request_key=$3 AND revision=$4 AND page=$5",
        )
        .bind(id)
        .bind(who.id())
        .bind(request)
        .bind(page.revision)
        .bind(page.page)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("backfill request changed"))?;
        tx.commit().await?;
        Ok(result(count, page.page))
    }
}
