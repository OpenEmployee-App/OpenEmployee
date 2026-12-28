//! The host controller alone may dispose an expired, identified simulator disk.
use super::{
    DateTime, Error, FromRow, Tx, Utc, Uuid, WorkspaceController, WorkspaceProvider, host_proof,
    json, log,
};
use crate::work::FIXTURE_COMPANY;
use sqlx::Acquire;

#[derive(FromRow, PartialEq)]
struct Archive {
    seat_id: Uuid,
    principal_id: Uuid,
    archive_id: Uuid,
    generation: i64,
    disk_id: Uuid,
    retired_until: DateTime<Utc>,
}

/// An opaque reservation, not authority to access the filesystem.
pub struct ArchiveClaim {
    archive: Archive,
    attempt: Uuid,
    session: Uuid,
}

async fn current(tx: &mut Tx<'_>, host: &str, seat: Uuid) -> Result<Option<Archive>, Error> {
    // Follow retirement's seat -> workspace lock order, then inspect demand
    // and identity in a fresh snapshot after any lock wait.
    sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
        .bind(seat)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "SELECT w.seat_id FROM workspaces w JOIN seats s ON s.id=w.seat_id
        JOIN principals p ON p.id=s.principal_id JOIN workspace_hosts h ON h.name=w.host
        WHERE w.seat_id=$1 FOR UPDATE OF w FOR SHARE OF p,h",
    )
    .bind(seat)
    .execute(&mut **tx)
    .await?;
    if host_proof::blocked(tx, host).await? {
        return Ok(None);
    }
    Ok(sqlx::query_as(
        "WITH controller AS (SELECT hashtextextended('workspace-host:'||$1,0) AS key)
         SELECT a.* FROM eligible_simulated_archives a,controller
         WHERE a.host=$1 AND a.seat_id=$2 AND EXISTS(SELECT FROM company WHERE singleton AND id=$3)
            AND EXISTS(SELECT FROM pg_locks WHERE locktype='advisory' AND granted
               AND mode='ExclusiveLock' AND pid=pg_backend_pid() AND objsubid=1
               AND database=(SELECT oid FROM pg_database WHERE datname=current_database())
               AND classid::bigint=((key >> 32) & 4294967295) AND objid::bigint=(key & 4294967295))")
        .bind(host).bind(seat).bind(FIXTURE_COMPANY).fetch_optional(&mut **tx).await?)
}

impl WorkspaceController {
    /// Commit intent before touching a disk. A replacement session reclaims
    /// pending intent with a new attempt; an old claim can never complete it.
    pub async fn prepare_archive(&mut self) -> Result<Option<ArchiveClaim>, Error> {
        if self.provider != WorkspaceProvider::Simulated {
            return Ok(None);
        }
        let mut tx = self.connection.begin().await?;
        let seat: Option<Uuid> = sqlx::query_scalar(
            "SELECT a.seat_id FROM eligible_simulated_archives a
             LEFT JOIN workspace_archive_disposals d ON d.archive_id=a.archive_id
             WHERE a.host=$1 AND (d.archive_id IS NULL OR (d.state='pending'
                AND (d.seat_id,d.host,d.principal_id,d.disk_id,d.generation,d.retired_until)=
                    (a.seat_id,a.host,a.principal_id,a.disk_id,a.generation,a.retired_until)))
             ORDER BY a.retired_until,a.seat_id LIMIT 1",
        )
        .bind(&self.host)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(seat) = seat else {
            tx.rollback().await?;
            return Ok(None);
        };
        let Some(archive) = current(&mut tx, &self.host, seat).await? else {
            tx.rollback().await?;
            return Ok(None);
        };
        let attempt = Uuid::new_v4();
        let updated = sqlx::query(
            "INSERT INTO workspace_archive_disposals AS d
             (archive_id,seat_id,principal_id,host,generation,disk_id,retired_until,attempt_id,state)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,'pending')
             ON CONFLICT(archive_id) DO UPDATE SET attempt_id=excluded.attempt_id
             WHERE d.state='pending' AND (d.seat_id,d.principal_id,d.host,d.generation,d.disk_id,d.retired_until)
                =($2,$3,$4,$5,$6,$7)")
            .bind(archive.archive_id).bind(seat).bind(archive.principal_id).bind(&self.host)
            .bind(archive.generation).bind(archive.disk_id).bind(archive.retired_until).bind(attempt)
            .execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            tx.rollback().await?;
            return Ok(None);
        }
        tx.commit().await?;
        Ok(Some(ArchiveClaim {
            archive,
            attempt,
            session: self.session,
        }))
    }

    /// Only a bounded, local simulator operation belongs inside this fence.
    /// No network or physical provider work is permitted here.
    pub async fn apply_archive(
        &mut self,
        claim: &ArchiveClaim,
        dispose: impl FnOnce(Uuid, Uuid, Uuid) -> bool,
    ) -> Result<bool, Error> {
        let invalid = || Error::Conflict("archive cleanup is no longer current");
        if self.provider != WorkspaceProvider::Simulated || claim.session != self.session {
            return Err(invalid());
        }
        let mut tx = self.connection.begin().await?;
        let a = &claim.archive;
        if current(&mut tx, &self.host, a.seat_id).await?.as_ref() != Some(a) {
            tx.rollback().await?;
            return Err(invalid());
        }
        let valid: Option<bool> = sqlx::query_scalar(
            "SELECT true FROM workspace_archive_disposals WHERE archive_id=$1 AND attempt_id=$2
             AND seat_id=$3 AND principal_id=$4 AND host=$5 AND generation=$6
             AND disk_id=$7 AND retired_until=$8 AND state='pending' FOR UPDATE",
        )
        .bind(a.archive_id)
        .bind(claim.attempt)
        .bind(a.seat_id)
        .bind(a.principal_id)
        .bind(&self.host)
        .bind(a.generation)
        .bind(a.disk_id)
        .bind(a.retired_until)
        .fetch_optional(&mut *tx)
        .await?;
        if valid != Some(true) {
            // This is a retained controller connection. Dropping the
            // transaction alone queues rollback until the next query.
            tx.rollback().await?;
            return Err(invalid());
        }
        let success = dispose(a.seat_id, a.disk_id, a.archive_id);
        let result = if success { "disposed" } else { "manual" };
        sqlx::query(
            "UPDATE workspace_archive_disposals SET state=$2,finished_at=clock_timestamp()
            WHERE archive_id=$1",
        )
        .bind(a.archive_id)
        .bind(result)
        .execute(&mut *tx)
        .await?;
        log(&mut tx,a.principal_id,None,"workspace.archive_disposal",
            json!({"seat_id":a.seat_id,"archive_id":a.archive_id,"provider":"simulated","result":result})).await?;
        tx.commit().await?;
        Ok(success)
    }
}
