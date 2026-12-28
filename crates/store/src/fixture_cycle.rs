use serde_json::json;
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    work::{current_human, log},
};

impl Store {
    /// Create a fixture-only standby with the same sealed role and resource grant.
    pub async fn fixture_standby(&self, admin: &Human, source: Uuid) -> Result<Uuid, Error> {
        self.require_fixture().await?;
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, admin).await? != "admin" {
            return Err(Error::Denied);
        }
        let principal = Uuid::new_v4();
        let seat = Uuid::new_v4();
        sqlx::query("INSERT INTO principals(id,name,kind) VALUES($1,'Fixture Standby','agent')")
            .bind(principal)
            .execute(&mut *tx)
            .await?;
        let created = sqlx::query(
            "INSERT INTO seats(id,team_id,principal_id,name,role,role_digest,mode,public_profile)
            SELECT $2,team_id,$3,'Fixture Standby',role,role_digest,'replay',false
            FROM seats WHERE id=$1 AND mode='replay'",
        )
        .bind(source)
        .bind(seat)
        .bind(principal)
        .execute(&mut *tx)
        .await?;
        if created.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        sqlx::query("INSERT INTO grants(id,seat_id,grant_spec) SELECT gen_random_uuid(),$2,grant_spec FROM grants
            WHERE seat_id=$1 AND binding_id IS NULL AND revoked_at IS NULL")
            .bind(source).bind(seat).execute(&mut *tx).await?;
        log(
            &mut tx,
            admin.id,
            None,
            "fixture.standby_created",
            json!({"seat_id":seat}),
        )
        .await?;
        tx.commit().await?;
        Ok(seat)
    }
}
