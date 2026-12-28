use openemployee_domain::{RolePack, valid_id};
use serde::Deserialize;
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    work::{Tx, current_human, log},
};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RolePin {
    pub expected_digest: String,
    pub digest: String,
}

#[derive(FromRow)]
struct PinSeat {
    team_id: Uuid,
    role: String,
    role_digest: String,
    mode: String,
    primary_model: Option<Uuid>,
    release_pending: bool,
}

fn digest_ok(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) async fn owns(
    tx: &mut Tx<'_>,
    human: &Human,
    kind: &str,
    team: Uuid,
) -> Result<(), Error> {
    if kind == "admin"
        || sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM memberships
        WHERE team_id=$1 AND principal_id=$2 AND role='owner')",
        )
        .bind(team)
        .bind(human.id)
        .fetch_one(&mut **tx)
        .await?
    {
        Ok(())
    } else {
        Err(Error::NotFound)
    }
}

pub(crate) async fn at_checkpoint(tx: &mut Tx<'_>, seat: Uuid) -> Result<bool, Error> {
    Ok(!sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM leases WHERE seat_id=$1)
        OR EXISTS(SELECT 1 FROM attempts WHERE seat_id=$1 AND outcome IN ('dispatching','uncertain'))
        OR EXISTS(SELECT 1 FROM workspace_code_jobs WHERE seat_id=$1 AND state IN ('running','uncertain','queued'))")
        .bind(seat).fetch_one(&mut **tx).await?)
}

pub(crate) async fn invalidate_proposed(tx: &mut Tx<'_>, seat: Uuid) -> Result<(), Error> {
    sqlx::query("WITH rejected AS (
        UPDATE proposals p SET state='rejected' FROM tasks t WHERE t.seat_id=$1
        AND t.id=p.task_id AND p.state='proposed' RETURNING p.task_id
    ) UPDATE tasks SET revision=revision+1, state=CASE WHEN state='waiting_approval' THEN 'queued' ELSE state END,
        updated_at=clock_timestamp() WHERE id IN (SELECT task_id FROM rejected)")
        .bind(seat).execute(&mut **tx).await?;
    Ok(())
}

impl Store {
    pub async fn export_role(
        &self,
        human: &Human,
        role: &str,
        digest: &str,
    ) -> Result<RolePack, Error> {
        if !valid_id(role) || !digest_ok(digest) {
            return Err(Error::Invalid("role version"));
        }
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        if kind != "admin"
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
            SELECT 1 FROM seats s JOIN memberships m ON m.team_id=s.team_id
            WHERE s.role=$1 AND m.principal_id=$2 AND m.role='owner')",
            )
            .bind(role)
            .bind(human.id)
            .fetch_one(&mut *tx)
            .await?
        {
            return Err(Error::NotFound);
        }
        let pack: Json<RolePack> =
            sqlx::query_scalar("SELECT pack FROM role_versions WHERE role=$1 AND digest=$2")
                .bind(role)
                .bind(digest)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok(pack.0)
    }

    pub async fn set_directory_visibility(
        &self,
        human: &Human,
        seat: Uuid,
        visible: bool,
    ) -> Result<(), Error> {
        self.review_directory_visibility(human, seat, visible, None)
            .await
    }

    pub async fn review_directory_visibility(
        &self,
        human: &Human,
        seat: Uuid,
        visible: bool,
        expected_revision: Option<i64>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let (team, revision, current): (Uuid, i64, bool) = sqlx::query_as(
            "SELECT team_id,control_revision,public_profile FROM seats WHERE id=$1 FOR UPDATE",
        )
        .bind(seat)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if kind != "admin" {
            sqlx::query("SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE")
                .bind(team)
                .bind(human.id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        }
        if expected_revision.is_some_and(|expected| expected != revision) {
            return Err(Error::Conflict(
                "Employee settings changed. Refresh the directory.",
            ));
        }
        if current == visible {
            tx.commit().await?;
            return Ok(());
        }
        // Profile visibility is not a field covered by the original control
        // trigger. Fence a stale confirmation even after hide/show/hide.
        sqlx::query(
            "UPDATE seats SET public_profile=$2, control_revision=control_revision+1 WHERE id=$1",
        )
        .bind(seat)
        .bind(visible)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            human.id,
            None,
            "seat.directory_visibility_changed",
            json!({"seat_id":seat,"visible":visible,"previous_revision":revision}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Pin any published version of the seat's role. Rollback uses the same
    /// operation and cannot erase earlier receipts or reverse provider effects.
    pub async fn pin_role(&self, human: &Human, seat: Uuid, pin: RolePin) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        Self::pin_role_in(&mut tx, human, seat, pin, None).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Trusted control plane hook. The caller must check the entitlement,
    /// exact approval and current seat revisions in the same transaction.
    /// No Core API exposes this path.
    pub async fn apply_reviewed_role_pin(
        tx: &mut Tx<'_>,
        human: &Human,
        seat: Uuid,
        pin: RolePin,
        rollout: Uuid,
    ) -> Result<(), Error> {
        Self::pin_role_in(tx, human, seat, pin, Some(rollout)).await
    }

    async fn pin_role_in(
        tx: &mut Tx<'_>,
        human: &Human,
        seat: Uuid,
        pin: RolePin,
        rollout: Option<Uuid>,
    ) -> Result<(), Error> {
        if !digest_ok(&pin.expected_digest) || !digest_ok(&pin.digest) {
            return Err(Error::Invalid("role digest"));
        }
        let kind = current_human(tx, human).await?;
        let current: PinSeat = sqlx::query_as(
            "SELECT s.team_id,s.role,s.role_digest,s.mode,s.primary_model,s.release_pending
             FROM seats s JOIN principals p ON p.id=s.principal_id
             WHERE s.id=$1 AND p.enabled FOR UPDATE OF s",
        )
        .bind(seat)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::NotFound)?;
        owns(tx, human, &kind, current.team_id).await?;
        if current.role_digest != pin.expected_digest {
            return Err(Error::Conflict("the seat's role version changed"));
        }
        if current.role_digest == pin.digest && !current.release_pending {
            return Ok(());
        }
        if rollout.is_some() {
            if kind != "admin" {
                return Err(Error::Denied);
            }
        } else if current.release_pending
            || crate::live::controls(tx).await?.require_release_signoff
        {
            return Err(Error::Conflict("company policy requires release signoff"));
        }
        if !at_checkpoint(tx, seat).await? {
            return Err(Error::Conflict(
                "wait for a safe checkpoint and reconcile unsettled effects",
            ));
        }
        let pack: Json<RolePack> =
            sqlx::query_scalar("SELECT pack FROM role_versions WHERE role=$1 AND digest=$2")
                .bind(&current.role)
                .bind(&pin.digest)
                .fetch_optional(&mut **tx)
                .await?
                .ok_or(Error::NotFound)?;
        pack.validate()?;
        if pack.digest() != pin.digest {
            return Err(Error::Conflict(
                "role version failed integrity verification",
            ));
        }
        if current.mode == "autonomous"
            && !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(
            SELECT 1 FROM model_replay_checks WHERE profile_id=$1 AND role=$2 AND role_digest=$3)",
            )
            .bind(current.primary_model)
            .bind(&current.role)
            .bind(&pin.digest)
            .fetch_one(&mut **tx)
            .await?
        {
            return Err(Error::Conflict(
                "the autonomous role needs new replay evidence",
            ));
        }
        for module in &pack.tool_modules {
            if !crate::modules::transform_bound(&pack, module) {
                return Err(Error::Conflict(
                    "the role version has an unsupported module binding",
                ));
            }
            crate::modules::reviewed_replay(
                tx,
                &current.role,
                &pin.digest,
                &module.name,
                &module.sha256,
                module.input,
            )
            .await?;
        }
        sqlx::query(
            "UPDATE seats SET role_digest=$2,policy_revision=policy_revision+1,release_pending=false WHERE id=$1",
        )
        .bind(seat)
        .bind(&pin.digest)
        .execute(&mut **tx)
        .await?;
        invalidate_proposed(tx, seat).await?;
        if current.role_digest != pin.digest {
            sqlx::query("DELETE FROM seat_discovery WHERE seat_id=$1")
                .bind(seat)
                .execute(&mut **tx)
                .await?;
            let removed: Vec<Uuid> =
                sqlx::query_scalar("DELETE FROM mail_sources WHERE seat_id=$1 RETURNING id")
                    .bind(seat)
                    .fetch_all(&mut **tx)
                    .await?;
            if !removed.is_empty() {
                log(
                    tx,
                    human.id,
                    None,
                    "mail.role_changed",
                    json!({"seat":seat,"bindings":removed}),
                )
                .await?;
            }
        }
        log(
            tx,
            human.id,
            None,
            "seat.role_pinned",
            json!({"seat_id":seat,"role":current.role,"from":current.role_digest,"to":pin.digest,"rollout":rollout}),
        )
        .await?;
        Ok(())
    }
}
