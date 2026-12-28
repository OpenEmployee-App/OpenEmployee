use super::*;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmployeeDeparture {
    pub expected_revision: Uuid,
    pub confirm_name: String,
}

impl Store {
    pub async fn close_local_employee(
        &self,
        actor: &Human,
        employee: Uuid,
        input: EmployeeDeparture,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, actor).await? != "admin" || employee == actor.id() {
            return Err(Error::Denied);
        }
        // Serialize with session issuance and look up the review revision
        // in a fresh snapshot after any concurrent principal update.
        let name: String = sqlx::query_scalar(
            "SELECT name FROM principals WHERE id=$1 AND kind='employee' AND enabled FOR UPDATE",
        )
        .bind(employee)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        let revision: Uuid = sqlx::query_scalar(
            "SELECT revision FROM local_employee_accounts
             WHERE principal_id=$1 AND closed_at IS NULL FOR UPDATE",
        )
        .bind(employee)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        if name != input.confirm_name || revision != input.expected_revision {
            return Err(Error::Conflict(
                "refresh and review the employee account again",
            ));
        }
        // The existing departure triggers fence pending work, sessions and
        // personal grants in this transaction. Preserve historical ownership.
        sqlx::query("UPDATE principals SET enabled=false WHERE id=$1")
            .bind(employee)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE local_employee_accounts SET closed_at=clock_timestamp() WHERE principal_id=$1",
        )
        .bind(employee)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor.id(),
            None,
            "employee.closed",
            json!({"id":employee}),
        )
        .await?;
        // Closing the account is permanent. Waiting for a concurrent sign-in
        // or a dependent grant must not outlive the administrator's session.
        if current_human(&mut tx, actor).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }
}
