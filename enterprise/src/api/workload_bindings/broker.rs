//! Adapter boundary for an already-authorized channel read. A registration
//! alone never issues anything. Only trusted process code can supply a
//! verifier or an exchange, and the issuer must confirm the exact request.
use super::*;
use ed25519_dalek::{Signature, VerifyingKey};

pub struct Broker<'a> {
    pub(super) site: &'a Official,
}

/// Independent adapter configuration, not fields from the worker or issuer reply.
pub struct Trust {
    pub tenant: Uuid,
    pub client: Uuid,
    pub account: Uuid,
    pub issuer: String,
    pub verifier: VerifyingKey,
}

#[derive(Clone, Serialize, PartialEq, Eq)]
pub struct Target {
    pub seat: Uuid,
    pub principal: Uuid,
    pub connection: Uuid,
    pub capability: String,
    pub resource: String,
}

#[derive(Clone, Serialize)]
pub struct Challenge {
    pub request: Uuid,
    pub registration: Uuid,
    pub generation: i64,
    pub account: Uuid,
    pub identity: Value,
    pub target: Target,
    pub valid_until: DateTime<Utc>,
    registration_digest: String,
    verifier_sha256: String,
}

impl Challenge {
    pub fn message(&self) -> Vec<u8> {
        canonical_json(&json!(["openemployee.workload.issue.v1", self]))
    }
}

/// Non-serializable, single-use proof. The adapter keeps provider credentials
/// to itself and never hands an assertion to the worker.
pub struct Permit(Challenge);

/// Carries only the scope of a completed identity check. The provider
/// transport and its credentials stay outside this object.
pub struct Dispatched(Challenge);

/// A provider confirms the exact request, even if the original process
/// exited before receiving its reply. No assertion is needed for recovery.
#[derive(FromRow, Serialize)]
pub struct Outstanding {
    pub id: Uuid,
    pub registration_id: Uuid,
    pub generation: i64,
    pub account_id: Uuid,
    pub request_sha256: String,
}

impl Outstanding {
    pub fn withdrawal_message(&self) -> Vec<u8> {
        canonical_json(&json!(["openemployee.workload.withdrawn.v1", self]))
    }
}

#[derive(FromRow)]
struct Current {
    generation: i64,
    account_id: Uuid,
    registration_digest: String,
    verifier_sha256: String,
}

async fn current(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Current>> {
    sqlx::query_as("SELECT * FROM oe_workload_enrollments WHERE registration_id=$1 AND retired_at IS NULL FOR UPDATE")
        .bind(id).fetch_optional(&mut **tx).await.map_err(db)
}

pub(super) async fn exposure(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Value>> {
    sqlx::query_scalar("SELECT jsonb_build_object(
        'generation', max(generation), 'unconfirmed', (SELECT count(*) FROM oe_workload_issuance
          WHERE registration_id=$1 AND confirmed_withdrawal_at IS NULL AND valid_until>clock_timestamp()))
        FROM oe_workload_enrollments WHERE registration_id=$1 HAVING count(*)>0")
        .bind(id).fetch_optional(&mut **tx).await.map_err(db)
}

async fn note(tx: &mut Tx<'_>, actor: Uuid, event: &str, data: Value) -> Result<()> {
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,$3)")
        .bind(actor)
        .bind(event)
        .bind(data)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

struct Reviewed {
    row: Record,
    authority: Authority,
}

impl Reviewed {
    fn allows(&self, target: &Target) -> bool {
        let active = &self.authority;
        active.seat_id == target.seat
            && active.principal_id == target.principal
            && active.grant.connection == target.connection
            && active.grant.capability == target.capability
            && active.grant.resource == target.resource
    }

    fn trusted(&self, trust: &Trust) -> bool {
        !trust.account.is_nil()
            && self.row.tenant_id == trust.tenant
            && self.row.client_id == trust.client
            && self.row.registration["identity"]["issuer"] == trust.issuer
    }
}

impl Broker<'_> {
    /// Only withheld or locally retired issues are candidates. The next
    /// batch advances as confirmed or expired requests leave the set.
    pub async fn outstanding(&self, id: Uuid) -> Result<Vec<Outstanding>> {
        sqlx::query_as("SELECT i.id,i.registration_id,i.generation,e.account_id,i.request_sha256
            FROM oe_workload_issuance i JOIN oe_workload_enrollments e USING(registration_id,generation)
            WHERE i.registration_id=$1 AND (i.state='withheld' OR e.retired_at IS NOT NULL)
            AND i.confirmed_withdrawal_at IS NULL AND i.valid_until>clock_timestamp()
            ORDER BY i.valid_until,i.id LIMIT 100")
            .bind(id).fetch_all(self.site.core.postgres()).await.map_err(db)
    }

    /// This can only narrow exposure. It remains available after lapse and
    /// checks the generation's original identity even after verifier rotation.
    pub async fn confirm_withdrawal(
        &self,
        item: &Outstanding,
        key: &VerifyingKey,
        signature: &Signature,
    ) -> Result<()> {
        key.verify_strict(&item.withdrawal_message(), signature)
            .map_err(|_| STALE)?;
        let mut tx = self.site.core.postgres().begin().await.map_err(db)?;
        let (principal, seat):(Uuid,Uuid)=sqlx::query_as("UPDATE oe_workload_issuance i
            SET confirmed_withdrawal_at=clock_timestamp()
            FROM oe_workload_enrollments e JOIN oe_workload_bindings b ON e.registration_id=b.id
            WHERE i.id=$1 AND i.registration_id=$2 AND i.generation=$3 AND i.request_sha256=$4
            AND e.registration_id=i.registration_id AND e.generation=i.generation AND e.account_id=$5
            AND e.verifier_sha256=$6 AND (i.state='withheld' OR e.retired_at IS NOT NULL)
            AND i.confirmed_withdrawal_at IS NULL AND i.valid_until>clock_timestamp()
            RETURNING (b.registration->'authority'->>'principal_id')::uuid,b.seat_id")
            .bind(item.id).bind(item.registration_id).bind(item.generation).bind(&item.request_sha256)
            .bind(item.account_id).bind(sha256(key.as_bytes())).fetch_optional(&mut *tx).await.map_err(db)?.ok_or(STALE)?;
        note(
            &mut tx,
            principal,
            "identity.workload_withdrawal_confirmed",
            json!({"id":item.registration_id,"generation":item.generation,"seat_id":seat,
                "request_id":item.id,"account_id":item.account_id}),
        )
        .await?;
        tx.commit().await.map_err(db)
    }

    async fn reviewed(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<Reviewed> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:policy',0))",
        )
        .execute(&mut **tx)
        .await
        .map_err(db)?;
        let row: Record = sqlx::query_as(
            "SELECT * FROM oe_workload_bindings
            WHERE id=$1 AND reviewed_at IS NOT NULL AND withdrawn_at IS NULL FOR UPDATE",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(STALE)?;
        let term = decision_term(&self.site.licenses, tx).await?;
        if row.status(tx, &term).await? != "reviewed" {
            return Err(STALE);
        }
        let authority =
            serde_json::from_value(row.registration["authority"].clone()).map_err(|_| STALE)?;
        Ok(Reviewed { row, authority })
    }

    /// Initial enrollment expects generation zero. A rotation must name the
    /// current generation and cannot silently move to a different account.
    pub async fn enroll(
        &self,
        id: Uuid,
        digest: &str,
        expected: i64,
        trust: &Trust,
    ) -> Result<i64> {
        let mut tx = self.site.core.postgres().begin().await.map_err(db)?;
        let approved = self.reviewed(&mut tx, id).await?;
        if !approved.trusted(trust) || approved.row.digest != digest || trust.verifier.is_weak() {
            return Err(STALE);
        }
        let previous = current(&mut tx, id).await?;
        let fingerprint = sha256(trust.verifier.as_bytes());
        if previous.as_ref().map_or(0, |r| r.generation) != expected
            || previous.is_some_and(|r| {
                r.account_id != trust.account
                    || r.verifier_sha256 == fingerprint
                    || r.registration_digest != digest
            })
        {
            return Err(STALE);
        }
        let generation = expected.checked_add(1).ok_or(STALE)?;
        sqlx::query(
            "UPDATE oe_workload_enrollments SET retired_at=clock_timestamp()
            WHERE registration_id=$1 AND retired_at IS NULL",
        )
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        let inserted = sqlx::query("INSERT INTO oe_workload_enrollments(registration_id,generation,account_id,verifier_sha256,registration_digest)
            SELECT $1,$2,$3,$4,$5 WHERE NOT EXISTS (
                SELECT FROM oe_workload_enrollments WHERE registration_id=$1 AND verifier_sha256=$4)")
            .bind(id).bind(generation).bind(trust.account).bind(fingerprint).bind(digest)
            .execute(&mut *tx).await.map_err(db)?;
        if inserted.rows_affected() != 1 {
            return Err(STALE);
        }
        note(&mut tx,approved.authority.principal_id,if expected==0 {"identity.workload_enrolled"} else {"identity.workload_rotated"},
            json!({"id":id,"seat_id":approved.row.seat_id,"principal_id":approved.authority.principal_id,
                "owner_id":approved.row.owner_id,"generation":generation,"account_id":trust.account,"digest":digest})).await?;
        self.reviewed(&mut tx, id).await?;
        tx.commit().await.map_err(db)?;
        Ok(generation)
    }

    /// Persist the exact intent before calling the adapter. Reusing a request
    /// ID after a crash never asks the issuer to repeat it.
    pub async fn issue<F: Future<Output = Option<Signature>>>(
        &self,
        id: Uuid,
        generation: i64,
        request: Uuid,
        target: Target,
        trust: &Trust,
        exchange: impl FnOnce(Challenge) -> F,
    ) -> Result<Permit> {
        let mut tx = self.site.core.postgres().begin().await.map_err(db)?;
        let approved = self.reviewed(&mut tx, id).await?;
        let enrolled = current(&mut tx, id).await?.ok_or(STALE)?;
        let verifier_sha256 = sha256(trust.verifier.as_bytes());
        if request.is_nil()
            || !approved.trusted(trust)
            || !approved.allows(&target)
            || enrolled.generation != generation
            || enrolled.account_id != trust.account
            || enrolled.registration_digest != approved.row.digest
            || enrolled.verifier_sha256 != verifier_sha256
        {
            return Err(STALE);
        }
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        let challenge = Challenge {
            request,
            registration: id,
            generation,
            account: trust.account,
            target,
            identity: approved.row.registration["identity"].clone(),
            valid_until: (now + chrono::Duration::minutes(5)).min(approved.row.expires_at),
            registration_digest: approved.row.digest,
            verifier_sha256,
        };
        let created = sqlx::query("INSERT INTO oe_workload_issuance(id,registration_id,generation,request_sha256,
            requested_at,valid_until,state) SELECT $1,$2,$3,$4,$5,$6,'pending' WHERE $6>clock_timestamp()
            ON CONFLICT DO NOTHING")
            .bind(request).bind(id).bind(generation).bind(sha256(&challenge.message())).bind(now)
            .bind(challenge.valid_until).execute(&mut *tx).await.map_err(db)?;
        if created.rows_affected() != 1 {
            return Err(STALE);
        }
        challenge
            .note(&mut tx, "identity.workload_requested")
            .await?;
        self.active(&mut tx, &challenge).await?;
        tx.commit().await.map_err(db)?;
        // No transaction, locks or static credential are passed across the exchange.
        let signed = exchange(challenge.clone()).await;
        let valid = signed.is_some_and(|signature| {
            trust
                .verifier
                .verify_strict(&challenge.message(), &signature)
                .is_ok()
        });
        if !valid
            || self
                .transition(&challenge, "pending", "issued", "identity.workload_issued")
                .await
                .is_err()
        {
            self.withhold(&challenge).await?;
            return Err(STALE);
        }
        Ok(Permit(challenge))
    }

    async fn active(&self, tx: &mut Tx<'_>, claim: &Challenge) -> Result<()> {
        let approved = self.reviewed(tx, claim.registration).await?;
        let enrolled = current(tx, claim.registration).await?.ok_or(STALE)?;
        let in_time: bool = sqlx::query_scalar("SELECT clock_timestamp() < $1")
            .bind(claim.valid_until)
            .fetch_one(&mut **tx)
            .await
            .map_err(db)?;
        if !in_time
            || !approved.allows(&claim.target)
            || approved.row.digest != claim.registration_digest
            || approved.row.registration["identity"] != claim.identity
            || enrolled.generation != claim.generation
            || enrolled.account_id != claim.account
            || enrolled.registration_digest != claim.registration_digest
            || enrolled.verifier_sha256 != claim.verifier_sha256
        {
            return Err(STALE);
        }
        Ok(())
    }

    async fn transition(&self, claim: &Challenge, from: &str, to: &str, event: &str) -> Result<()> {
        let mut tx = self.site.core.postgres().begin().await.map_err(db)?;
        self.active(&mut tx, claim).await?;
        let changed = sqlx::query(
            "UPDATE oe_workload_issuance SET state=$1 WHERE id=$2 AND state=$3
            AND registration_id=$4 AND generation=$5 AND request_sha256=$6 AND valid_until=$7
            AND confirmed_withdrawal_at IS NULL AND valid_until>clock_timestamp()",
        )
        .bind(to)
        .bind(claim.request)
        .bind(from)
        .bind(claim.registration)
        .bind(claim.generation)
        .bind(sha256(&claim.message()))
        .bind(claim.valid_until)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if changed.rows_affected() != 1 {
            return Err(STALE);
        }
        claim.note(&mut tx, event).await?;
        self.active(&mut tx, claim).await?;
        tx.commit().await.map_err(db)
    }

    async fn withhold(&self, claim: &Challenge) -> Result<()> {
        let mut tx = self.site.core.postgres().begin().await.map_err(db)?;
        let changed = sqlx::query(
            "UPDATE oe_workload_issuance SET state='withheld'
            WHERE id=$1 AND state IN ('pending','issued') AND request_sha256=$2",
        )
        .bind(claim.request)
        .bind(sha256(&claim.message()))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        if changed.rows_affected() == 1 {
            claim.note(&mut tx, "identity.workload_withheld").await?;
        }
        tx.commit().await.map_err(db)
    }

    /// Must be called immediately before the separately authorized adapter
    /// action. A changed target is not a request for alternative credentials.
    pub async fn consume(&self, permit: Permit, target: &Target) -> Result<Dispatched> {
        let claim = permit.0;
        if claim.target != *target
            || self
                .transition(&claim, "issued", "used", "identity.workload_used")
                .await
                .is_err()
        {
            self.withhold(&claim).await?;
            return Err(STALE);
        }
        Ok(Dispatched(claim))
    }

    pub async fn returned(&self, sent: Dispatched) -> Result<()> {
        // A lost grant or local withdrawal while the channel read was in
        // flight must prevent its result reaching task evidence.
        self.transition(&sent.0, "used", "used", "identity.workload_returned")
            .await
    }
}

impl Challenge {
    async fn note(&self, tx: &mut Tx<'_>, event: &str) -> Result<()> {
        note(
            tx,
            self.target.principal,
            event,
            json!({"id":self.registration,"request_id":self.request,
            "seat_id":self.target.seat,"account_id":self.account,"generation":self.generation,
            "request_sha256":sha256(&self.message()),"valid_until":self.valid_until}),
        )
        .await
    }
}
