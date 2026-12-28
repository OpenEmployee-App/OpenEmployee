use super::*;
use chrono::NaiveDate;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ActivityQuery {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub service: Option<Uuid>,
    pub alias: Option<String>,
    pub status: Option<String>,
    pub before: Option<Uuid>,
}

impl Store {
    /// Company administrators can inspect historical service reservations,
    /// including retired applications, without knowing a client request ID.
    pub async fn gateway_activity(
        &self,
        who: &Human,
        query: ActivityQuery,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        let today: NaiveDate =
            sqlx::query_scalar("SELECT (statement_timestamp() AT TIME ZONE 'UTC')::date")
                .fetch_one(&mut *tx)
                .await?;
        let to = query.to.unwrap_or(today);
        let from = query.from.unwrap_or(
            to.checked_sub_days(chrono::Days::new(6))
                .ok_or(Error::Invalid("gateway activity dates"))?,
        );
        if to > today
            || to < from
            || (to - from).num_days() > 89
            || query
                .alias
                .as_deref()
                .is_some_and(|a| query.service.is_none() || !openemployee_domain::valid_id(a))
            || query
                .status
                .as_deref()
                .is_some_and(|s| !matches!(s, "pending" | "reserved" | "unpriced" | "failed"))
        {
            return Err(Error::Invalid("gateway activity selection"));
        }
        let service = if let Some(id) = query.service {
            Some(sqlx::query_scalar::<_,Value>(
                "SELECT jsonb_build_object('id',id,'label',label,
                 'state',CASE WHEN revoked_at IS NOT NULL THEN 'revoked'
                  WHEN expires_at<=statement_timestamp() THEN 'expired' ELSE 'active' END,
                 'aliases',ARRAY(SELECT alias FROM gateway_models WHERE service_id=s.id ORDER BY alias))
                 FROM gateway_services s WHERE id=$1 AND ($2::text IS NULL OR EXISTS(
                     SELECT 1 FROM gateway_models WHERE service_id=s.id AND alias=$2)) FOR SHARE"
            ).bind(id).bind(&query.alias).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?)
        } else {
            None
        };
        let mut report: Value = sqlx::query_scalar(include_str!("activity.sql"))
            .bind(from)
            .bind(to)
            .bind(query.service)
            .bind(&query.alias)
            .bind(&query.status)
            .bind(query.before)
            .fetch_one(&mut *tx)
            .await?;
        if report["valid_cursor"] != true {
            return Err(Error::Invalid("gateway activity cursor"));
        }
        let (page, key) = if service.is_some() {
            ("recent", "id")
        } else {
            ("groups", "service_id")
        };
        let rows = report[page]
            .as_array_mut()
            .ok_or(Error::Conflict("gateway activity page"))?;
        let next = if rows.len() > 20 {
            rows.truncate(20);
            rows[19][key].clone()
        } else {
            Value::Null
        };
        // No client IDs, key material, prompts or statement data enter the journal.
        log(
            &mut tx,
            who.id(),
            None,
            "usage.inspected",
            json!({
                "service":query.service, "from":from, "to":to, "activity":true
            }),
        )
        .await?;
        admin(&mut tx, who).await?;
        tx.commit().await?;
        Ok(
            json!({"service":service,"from":from,"to":to,"today":today,"status":query.status,
            "alias":query.alias,"total":report["total"],"groups":report["groups"],
            "recent":report["recent"],"next_before":next}),
        )
    }
}
