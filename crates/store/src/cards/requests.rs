use super::*;

#[cfg(test)]
mod tests;

#[derive(Debug, Serialize, FromRow)]
pub struct EmployeeRequest {
    pub id: Uuid,
    pub instruction: String,
    pub requested_by: String,
    pub state: String,
    pub expires_at: DateTime<Utc>,
}

#[derive(Serialize)]
pub struct EmployeeRequestPage {
    pub items: Vec<EmployeeRequest>,
    pub more: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum EmployeeResponse {
    Accept {},
    Complete { evidence: String },
}

pub(crate) async fn inbox(
    tx: &mut Tx<'_>,
    who: &Human,
    after: Option<Uuid>,
) -> Result<EmployeeRequestPage, Error> {
    let cursor: Option<(DateTime<Utc>, DateTime<Utc>, Uuid)> = match after {
        None => None,
        Some(id) => Some(
            sqlx::query_as(
                "SELECT expires_at,created_at,id FROM employee_request_inbox_items
             WHERE employee_id=$1 AND id=$2",
            )
            .bind(who.id())
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Conflict("refresh your employee requests"))?,
        ),
    };
    let mut items: Vec<EmployeeRequest> = sqlx::query_as(
        "SELECT id,instruction,requested_by,state,expires_at FROM employee_request_inbox_items
         WHERE employee_id=$1 AND ($2::uuid IS NULL OR (expires_at,created_at,id)>($3,$4,$2))
         ORDER BY expires_at,created_at,id LIMIT 6",
    )
    .bind(who.id())
    .bind(after)
    .bind(cursor.map(|key| key.0))
    .bind(cursor.map(|key| key.1))
    .fetch_all(&mut **tx)
    .await?;
    let more = items.len() > 5;
    items.truncate(5);
    Ok(EmployeeRequestPage { items, more })
}

impl Store {
    pub async fn respond_to_employee_request(
        &self,
        who: &Human,
        id: Uuid,
        key: Uuid,
        response: EmployeeResponse,
    ) -> Result<(), Error> {
        let (from, state, evidence) = match &response {
            EmployeeResponse::Accept {} => ("offered", "accepted", None),
            EmployeeResponse::Complete { evidence }
                if text_ok(evidence, 2000) && !evidence.contains('\0') =>
            {
                ("accepted", "completed", Some(evidence))
            }
            _ => return Err(Error::Invalid("employee evidence")),
        };
        if key.is_nil() {
            return Err(Error::Invalid("request key"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, who).await?;
        crate::knowledge::sources::verified(&mut tx, who).await?;
        let (task, connection, external): (Uuid, Uuid, String) = sqlx::query_as(
            "SELECT task_id,connection_id,external_actor FROM chat_cards
             WHERE id=$1 AND employee_id=$2 AND proposal_id IS NULL",
        )
        .bind(id)
        .bind(who.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        // Same order as a Slack/Teams callback. Never construct a chat event
        // from browser input or use an employee response to approve a proposal.
        lock_task(&mut tx, task).await?;
        let target = recipient(&mut tx, connection, &external, None).await?;
        if target.employee_id != who.id() {
            return Err(Error::Denied);
        }
        let fingerprint = sha256(&canonical_json(&json!([id, response])));
        let inserted = sqlx::query(
            "INSERT INTO employee_request_receipts(employee_id,request_id,card_id,fingerprint)
             VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(who.id())
        .bind(key)
        .bind(id)
        .bind(&fingerprint)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 0 {
            let previous: String = sqlx::query_scalar(
                "SELECT fingerprint FROM employee_request_receipts WHERE employee_id=$1 AND request_id=$2",
            ).bind(who.id()).bind(key).fetch_one(&mut *tx).await?;
            return if previous == fingerprint {
                Ok(())
            } else {
                Err(Error::Conflict("employee response key already used"))
            };
        }
        let updated = sqlx::query(
            "UPDATE chat_cards c SET state=$3,evidence=$4 FROM employee_request_inbox_items r
             WHERE r.id=$1 AND r.employee_id=$2 AND r.id=c.id AND c.state=$5
               AND c.expires_at>clock_timestamp()",
        )
        .bind(id)
        .bind(who.id())
        .bind(state)
        .bind(evidence)
        .bind(from)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(Error::Conflict("employee request is no longer available"));
        }
        log(
            &mut tx,
            who.id(),
            Some(task),
            "card.responded",
            json!({"card": id, "state":state, "provider":"desk"}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn employee_requests(
        &self,
        who: &Human,
        after: Option<Uuid>,
    ) -> Result<EmployeeRequestPage, Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
            .execute(&mut *tx)
            .await?;
        current_human(&mut tx, who).await?;
        crate::knowledge::sources::verified(&mut tx, who).await?;
        let result = inbox(&mut tx, who, after).await?;
        tx.commit().await?;
        Ok(result)
    }
}
