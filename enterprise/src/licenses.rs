use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::entitlement::{Claims, Invalid, Verifier};

#[cfg(test)]
mod continuity;
mod coverage;
pub use coverage::SeatCoverage;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("initialize the company before importing an entitlement")]
    NoCompany,
    #[error("the entitlement revision is older or conflicts with an installed revision")]
    Revision,
    #[error("the company has a different active or pending license")]
    Series,
    #[error("Enterprise requires a current entitlement")]
    Inactive,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Unlicensed,
    Pending,
    Active,
    Expired,
}

#[derive(Debug, Serialize)]
pub struct Status {
    pub organization_id: Uuid,
    pub state: State,
    pub effective: Option<Claims>,
    pub pending: Option<Claims>,
    // Reporting only. Authorization evaluates signed claims without scanning seats.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat_coverage: Option<SeatCoverage>,
}

#[derive(FromRow)]
struct Stored {
    license_id: Uuid,
    revision: i64,
    token: String,
}

// Work is provisional until the caller has written any required receipt.
// No signed file or customer identifier is needed to choose the event.
pub(crate) struct StagedImport {
    pub(crate) duplicate: bool,
    org: Uuid,
    claims: Vec<Claims>,
    valid_until: DateTime<Utc>,
    coverage: SeatCoverage,
}

impl StagedImport {
    pub(crate) fn finish(self) -> Result<Status, Error> {
        // Managed grant updates and audit projection can both span a boundary.
        let now = Utc::now();
        if self.valid_until <= now {
            return Err(Invalid::Expired.into());
        }
        let mut status = Licenses::compute(self.org, now, self.claims);
        status.seat_coverage = Some(self.coverage);
        Ok(status)
    }
}

#[derive(FromRow)]
struct IdentitySession {
    license_id: Option<Uuid>,
    revision: Option<i64>,
    valid_until: Option<DateTime<Utc>>,
    live: bool,
}

/// Bind a browser's in-progress login to its effective signed revision.
/// A legacy digest without this binding cannot be exchanged after upgrade.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LoginTerm(pub Uuid, pub i64);

impl From<&Claims> for LoginTerm {
    fn from(term: &Claims) -> Self {
        Self(term.license_id, i64::from(term.revision))
    }
}

impl LoginTerm {
    pub(crate) fn digest(self, purpose: &'static str, value: &str) -> String {
        let scoped = format!("oe:signin:v1:{purpose}:{}:{}:{value}", self.0, self.1);
        openemployee_domain::sha256(scoped.as_bytes())
    }
}

#[derive(Clone)]
pub struct Licenses {
    pool: PgPool,
    verifier: Verifier,
}

pub(crate) async fn managed_alert_allowed(store: openemployee_store::Store, device: Uuid) -> bool {
    let Ok(verifier) = Verifier::distribution() else {
        return false;
    };
    let grants = Licenses {
        pool: store.postgres().clone(),
        verifier,
    };
    matches!(
        grants
            .verify_identity_session(&format!("om_{device}"))
            .await,
        Ok(Some(true))
    )
}

impl Licenses {
    pub async fn open(pool: PgPool, verifier: Verifier) -> Result<Self, Error> {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS oe_entitlements (
            organization_id uuid NOT NULL REFERENCES company(id),
            license_id uuid NOT NULL, revision bigint NOT NULL,
            token text NOT NULL CHECK (length(token)<=8192),
            imported_at timestamptz NOT NULL DEFAULT clock_timestamp(),
            PRIMARY KEY (organization_id,license_id,revision))",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS oe_enterprise_identity_sessions (
                digest bytea PRIMARY KEY REFERENCES sessions(digest) ON DELETE CASCADE,
                license_id uuid NOT NULL,
                license_revision bigint NOT NULL CHECK(license_revision>0),
                valid_until timestamptz NOT NULL
            )",
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(Self { pool, verifier })
    }

    fn decode(&self, organization: Uuid, rows: Vec<Stored>) -> Result<Vec<Claims>, Error> {
        rows.into_iter()
            .map(|row| {
                let claims = self.verifier.check(&row.token, organization)?;
                if row.license_id != claims.license_id || row.revision != i64::from(claims.revision)
                {
                    return Err(Invalid::Token.into());
                }
                Ok(claims)
            })
            .collect()
    }

    fn compute(organization_id: Uuid, now: DateTime<Utc>, claims: Vec<Claims>) -> Status {
        let effective = claims
            .iter()
            .filter(|c| c.valid_from <= now)
            .max_by_key(|c| (c.license_id, c.revision))
            .cloned();
        let pending = claims
            .into_iter()
            .filter(|c| {
                c.valid_from > now
                    && effective.as_ref().is_none_or(|active| {
                        active.license_id != c.license_id || active.revision < c.revision
                    })
            })
            .min_by_key(|c| (c.valid_from, std::cmp::Reverse(c.revision)));
        let state = match (&effective, &pending) {
            (Some(c), _) if c.valid_until > now => State::Active,
            (Some(_), _) => State::Expired,
            (None, Some(_)) => State::Pending,
            _ => State::Unlicensed,
        };
        Status {
            organization_id,
            state,
            effective,
            pending,
            seat_coverage: None,
        }
    }

    #[cfg(test)]
    pub async fn seat_coverage(&self) -> Result<SeatCoverage, Error> {
        let mut db = self.pool.acquire().await?;
        SeatCoverage::read(&mut db).await
    }

    pub async fn status(&self) -> Result<Status, Error> {
        let mut connection = self.pool.acquire().await?;
        self.report_in(&mut connection).await
    }

    pub(crate) async fn report_in(&self, db: &mut PgConnection) -> Result<Status, Error> {
        let coverage = SeatCoverage::read(db).await?;
        let mut status = self.status_in(db).await?;
        status.seat_coverage = Some(coverage);
        Ok(status)
    }

    #[cfg(test)]
    async fn status_at(&self, now: DateTime<Utc>) -> Result<Status, Error> {
        let mut connection = self.pool.acquire().await?;
        let (org, claims) = self.read_claims(&mut connection).await?;
        Ok(Self::compute(org, now, claims))
    }

    async fn status_in(&self, db: &mut PgConnection) -> Result<Status, Error> {
        let (org, claims) = self.read_claims(db).await?;
        // A database wait or signature check can span a term boundary.
        Ok(Self::compute(org, Utc::now(), claims))
    }

    async fn read_claims(&self, db: &mut PgConnection) -> Result<(Uuid, Vec<Claims>), Error> {
        let org: Uuid = sqlx::query_scalar("SELECT id FROM company WHERE singleton")
            .fetch_optional(&mut *db)
            .await?
            .ok_or(Error::NoCompany)?;
        let rows: Vec<Stored> = sqlx::query_as(
            "SELECT license_id,revision,token FROM oe_entitlements WHERE organization_id=$1",
        )
        .bind(org)
        .fetch_all(db)
        .await?;
        Ok((org, self.decode(org, rows)?))
    }

    fn grant_cutoff(now: DateTime<Utc>, status: &Status, claims: &[Claims]) -> DateTime<Utc> {
        status
            .effective
            .as_ref()
            .filter(|c| c.valid_until > now)
            .map_or(now, |active| {
                claims
                    .iter()
                    .filter(|c| {
                        c.license_id == active.license_id
                            && c.revision > active.revision
                            && c.valid_from > now
                    })
                    .fold(active.valid_until, |until, renewal| {
                        until.min(renewal.valid_until)
                    })
            })
    }

    pub async fn managed_grants_until(
        &self,
        db: &mut PgConnection,
    ) -> Result<DateTime<Utc>, Error> {
        Ok(self.managed_identity_grant(db).await?.2)
    }

    /// Capture the active signed revision and its bounded grant when issuing
    /// SSO credentials. A later renewal never extends an earlier identity.
    pub async fn managed_identity_grant(
        &self,
        db: &mut PgConnection,
    ) -> Result<(Uuid, i64, DateTime<Utc>), Error> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:license',0))",
        )
        .execute(&mut *db)
        .await?;
        let (org, claims) = self.read_claims(db).await?;
        let now = Utc::now();
        let status = Self::compute(org, now, claims.clone());
        if status.state != State::Active {
            return Err(Error::Inactive);
        }
        let active = status.effective.as_ref().ok_or(Error::Inactive)?;
        let cutoff = Self::grant_cutoff(now, &status, &claims);
        Ok((active.license_id, i64::from(active.revision), cutoff))
    }

    pub async fn record_identity_session(
        &self,
        db: &mut PgConnection,
        digest: &[u8],
        license_id: Uuid,
        revision: i64,
        valid_until: DateTime<Utc>,
    ) -> Result<(), Error> {
        let saved = sqlx::query(
            "INSERT INTO oe_enterprise_identity_sessions(digest,license_id,license_revision,valid_until)
             SELECT s.digest,$2,$3,$4 FROM sessions s
             WHERE s.digest=$1 AND s.proof_kind IN ('oidc','saml')
               AND s.revoked_at IS NULL AND s.expires_at>$5 AND $4>$5",
        )
        .bind(digest)
        .bind(license_id)
        .bind(revision)
        .bind(valid_until)
        .bind(Utc::now())
        .execute(&mut *db)
        .await?;
        if saved.rows_affected() != 1 {
            return Err(Error::Inactive);
        }
        Ok(())
    }

    /// Verify a browser session against the exact signed revision captured
    /// when it was issued. Local and chat sessions remain Community-owned.
    pub async fn verify_identity_session(&self, token: &str) -> Result<Option<bool>, Error> {
        use sha2::{Digest, Sha256};
        // Device requests are proof-bound in Core. Here the original browser
        // session must also pass the normal Enterprise identity/term check.
        let digest = if let Some(device) = token.strip_prefix("om_") {
            let Ok(id) = Uuid::parse_str(device) else {
                return Ok(Some(false));
            };
            let Some(parent) = sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT s.digest FROM operator_devices d JOIN sessions s ON s.session_id=d.parent_session
                 WHERE d.id=$1 AND d.public_key IS NOT NULL AND d.expires_at>clock_timestamp() AND d.revoked_at IS NULL")
                .bind(id).fetch_optional(&self.pool).await?
            else { return Ok(Some(false)); };
            parent
        } else {
            if token.len() != 67
                || !token.starts_with("oe_")
                || !token[3..].bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Ok(None);
            }
            Sha256::digest(token.as_bytes()).to_vec()
        };
        // A deployment may default to repeatable read. The read after
        // waiting for the importer must see its committed changes.
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        // Local recovery and decision handlers must be reachable during an
        // import. Only a managed session needs to wait for the signed term.
        let stable: bool = sqlx::query_scalar(
            "SELECT pg_try_advisory_xact_lock_shared(hashtextextended('oe:enterprise:license',0))",
        )
        .fetch_one(&mut *tx)
        .await?;
        let Some(mut session) = Self::identity_session(&mut tx, &digest).await? else {
            tx.commit().await?;
            return Ok(None);
        };
        if !stable {
            sqlx::query(
                "SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:license',0))",
            )
            .execute(&mut *tx)
            .await?;
            // The first read only determined ownership. Never use its grant
            // or fall back to local access if the session disappeared.
            let Some(fresh) = Self::identity_session(&mut tx, &digest).await? else {
                tx.commit().await?;
                return Ok(Some(false));
            };
            session = fresh;
        }
        let current = self.status_in(&mut tx).await?;
        let now = Utc::now();
        let matches_term = current.state == State::Active
            && current.effective.is_some_and(|term| {
                Some(term.license_id) == session.license_id
                    && Some(i64::from(term.revision)) == session.revision
            });
        let allowed =
            session.live && session.valid_until.is_some_and(|until| until > now) && matches_term;
        tx.commit().await?;
        Ok(Some(allowed))
    }

    async fn identity_session(
        db: &mut PgConnection,
        digest: &[u8],
    ) -> Result<Option<IdentitySession>, Error> {
        // Local sessions have a NULL proof_kind. Exclude them in SQL so a
        // missing parent can never turn recovery access into a decode error.
        let row: Option<IdentitySession> = sqlx::query_as(
            "SELECT
                coalesce(a.license_id,pa.license_id) AS license_id,
                coalesce(a.license_revision,pa.license_revision) AS revision,
                coalesce(a.valid_until,pa.valid_until) AS valid_until,
                s.expires_at>clock_timestamp() AND s.revoked_at IS NULL
                AND (ps.session_id IS NULL OR
                     (ps.expires_at>clock_timestamp() AND ps.revoked_at IS NULL)) AS live
             FROM sessions s
             LEFT JOIN oe_enterprise_identity_sessions a ON a.digest=s.digest
             LEFT JOIN sessions ps ON ps.session_id=s.passkey_parent AND ps.principal_id=s.principal_id
             LEFT JOIN oe_enterprise_identity_sessions pa ON pa.digest=ps.digest
             WHERE s.digest=$1 AND (s.proof_kind IN ('oidc','saml') OR ps.proof_kind IN ('oidc','saml'))",
        )
        .bind(digest)
        .fetch_optional(db)
        .await?;
        Ok(row)
    }

    pub async fn require(&self) -> Result<Claims, Error> {
        let mut connection = self.pool.acquire().await?;
        self.require_in(&mut connection).await
    }

    pub async fn require_in(&self, db: &mut PgConnection) -> Result<Claims, Error> {
        let status = self.status_in(db).await?;
        if status.state != State::Active {
            return Err(Error::Inactive);
        }
        status.effective.ok_or(Error::Inactive)
    }

    /// Effective proof window only; never persist this as a signed entitlement.
    /// A scheduled correction may supersede the active grant before its end.
    pub(crate) async fn proof_window(&self, db: &mut PgConnection) -> Result<Claims, Error> {
        let status = self.status_in(db).await?;
        if status.state != State::Active {
            return Err(Error::Inactive);
        }
        let mut term = status.effective.ok_or(Error::Inactive)?;
        if let Some(next) = status.pending {
            term.valid_until = term.valid_until.min(next.valid_from);
        }
        Ok(term)
    }

    // The download page can supply a renewal before the current file. Fill
    // only a missing, contiguous predecessor. Never displace an overlapping
    // term (including a correction or a superseded interval).
    fn missing_predecessor(incoming: &Claims, claims: &[Claims]) -> bool {
        let mut adjacent = false;
        for term in claims
            .iter()
            .filter(|c| c.license_id == incoming.license_id)
        {
            if term.revision > incoming.revision && term.valid_from >= incoming.valid_until {
                adjacent |= term.revision - incoming.revision == 1
                    && term.valid_from == incoming.valid_until;
            } else if term.revision >= incoming.revision || term.valid_until > incoming.valid_from {
                return false;
            }
        }
        adjacent
    }

    pub async fn import(&self, token: &str) -> Result<Status, Error> {
        let mut tx = self.pool.begin().await?;
        let status = self.stage_import(&mut tx, token).await?.finish()?;
        tx.commit().await?;
        Ok(status)
    }

    pub(crate) async fn stage_import(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        token: &str,
    ) -> Result<StagedImport, Error> {
        let tx = transaction.as_mut();
        let token = token.trim();
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:license',0))")
            .execute(&mut *tx)
            .await?;
        let org: Uuid = sqlx::query_scalar("SELECT id FROM company WHERE singleton FOR UPDATE")
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NoCompany)?;
        let incoming = self.verifier.check(token, org)?;
        let valid_until = incoming.valid_until;
        let rows: Vec<Stored> = sqlx::query_as(
            "SELECT license_id,revision,token FROM oe_entitlements WHERE organization_id=$1",
        )
        .bind(org)
        .fetch_all(&mut *tx)
        .await?;
        let exact = rows.iter().any(|r| r.token == token);
        let mut claims = self.decode(org, rows)?;
        let now = Utc::now();
        if valid_until <= now {
            return Err(Invalid::Expired.into());
        }
        if !exact {
            if claims
                .iter()
                .any(|c| c.license_id != incoming.license_id && c.valid_until > now)
            {
                return Err(Error::Series);
            }
            if claims
                .iter()
                .any(|c| c.license_id == incoming.license_id && c.revision >= incoming.revision)
                && !Self::missing_predecessor(&incoming, &claims)
            {
                return Err(Error::Revision);
            }
            // A different series can replace the old series only after it expires.
            sqlx::query("DELETE FROM oe_entitlements WHERE organization_id=$1 AND license_id<>$2")
                .bind(org)
                .bind(incoming.license_id)
                .execute(&mut *tx)
                .await?;
            claims.retain(|c| c.license_id == incoming.license_id);
            sqlx::query("INSERT INTO oe_entitlements(organization_id,license_id,revision,token) VALUES ($1,$2,$3,$4)")
                .bind(org).bind(incoming.license_id).bind(i64::from(incoming.revision)).bind(token).execute(&mut *tx).await?;
            claims.push(incoming);
        }
        let status = Self::compute(org, now, claims.clone());
        let cutoff = Self::grant_cutoff(now, &status, &claims);
        // A new signed revision can shorten authorization. Extending a
        // persisted grant still requires its author to recheck the binding.
        sqlx::query("UPDATE managed_request_authorities SET expires_at=$1 WHERE expires_at>$1")
            .bind(cutoff)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE sessions SET expires_at=$1 WHERE proof_kind IN ('oidc','saml') AND expires_at>$1 AND revoked_at IS NULL")
            .bind(cutoff)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "UPDATE oe_enterprise_identity_sessions SET valid_until=least(valid_until,$1)
             WHERE valid_until>$1",
        )
        .bind(cutoff)
        .execute(&mut *tx)
        .await?;
        // The license CLI can run before the API has installed identity tables.
        if sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.oe_oidc_challenges') IS NOT NULL",
        )
        .fetch_one(&mut *tx)
        .await?
        {
            sqlx::query("UPDATE public.oe_oidc_challenges SET expires_at=$1 WHERE expires_at>$1")
                .bind(cutoff)
                .execute(&mut *tx)
                .await?;
        }
        if sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.oe_oidc_handoffs') IS NOT NULL",
        )
        .fetch_one(&mut *tx)
        .await?
        {
            sqlx::query("UPDATE public.oe_oidc_handoffs SET expires_at=$1 WHERE expires_at>$1")
                .bind(cutoff)
                .execute(&mut *tx)
                .await?;
        }
        if sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.oe_saml_challenges') IS NOT NULL",
        )
        .fetch_one(&mut *tx)
        .await?
        {
            sqlx::query("UPDATE public.oe_saml_challenges SET expires_at=$1 WHERE expires_at>$1")
                .bind(cutoff)
                .execute(&mut *tx)
                .await?;
        }
        if sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('public.oe_saml_handoffs') IS NOT NULL",
        )
        .fetch_one(&mut *tx)
        .await?
        {
            sqlx::query("UPDATE public.oe_saml_handoffs SET expires_at=$1 WHERE expires_at>$1")
                .bind(cutoff)
                .execute(&mut *tx)
                .await?;
        }
        Ok(StagedImport {
            duplicate: exact,
            org,
            claims,
            valid_until,
            coverage: SeatCoverage::read(tx).await?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::tests::{claims, issue, signer};
    use chrono::Duration;

    #[test]
    fn adjacent_renewal_has_no_gap_and_cannot_extend_an_earlier_identity_grant() {
        let org = Uuid::new_v4();
        let boundary: DateTime<Utc> = "2027-01-13T17:30:00Z".parse().unwrap();
        let tick = Duration::nanoseconds(1);
        let mut first = claims(org, boundary);
        first.valid_from = boundary - Duration::days(30);
        first.valid_until = boundary;
        let renewal = Claims {
            revision: 2,
            valid_from: boundary,
            valid_until: boundary + Duration::days(31),
            ..first.clone()
        };
        let end = renewal.valid_until;
        // The database can return the terms in either order. Test the same
        // signed intervals on both sides of each inclusive/exclusive edge.
        let (key, verifier) = signer();
        let signed = |term| verifier.check(&issue(&key, term), org).unwrap();
        for pair in [
            [signed(&first), signed(&renewal)],
            [signed(&renewal), signed(&first)],
        ] {
            for (instant, state, active, pending, cutoff) in [
                (
                    first.valid_from - tick,
                    State::Pending,
                    None,
                    Some(1),
                    first.valid_from - tick,
                ),
                (first.valid_from, State::Active, Some(1), Some(2), boundary),
                (boundary - tick, State::Active, Some(1), Some(2), boundary),
                (boundary, State::Active, Some(2), None, end),
                (boundary + tick, State::Active, Some(2), None, end),
                (end - tick, State::Active, Some(2), None, end),
                (end, State::Expired, Some(2), None, end),
            ] {
                let status = Licenses::compute(org, instant, pair.to_vec());
                assert_eq!(status.state, state, "{instant}");
                assert_eq!(
                    status.effective.as_ref().map(|c| c.revision),
                    active,
                    "{instant}"
                );
                assert_eq!(
                    status.pending.as_ref().map(|c| c.revision),
                    pending,
                    "{instant}"
                );
                assert_eq!(
                    Licenses::grant_cutoff(instant, &status, &pair),
                    cutoff,
                    "{instant}"
                );
            }
        }
        assert_eq!(
            Licenses::compute(org, boundary, vec![first]).state,
            State::Expired
        );
        assert_eq!(
            Licenses::compute(org, boundary - tick, vec![renewal]).state,
            State::Pending
        );
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn pending_import_rechecks_managed_sessions_but_not_local_recovery(pool: PgPool) {
        use sha2::{Digest, Sha256};
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        let recovery = store
            .bootstrap("Import race", "Local recovery")
            .await
            .unwrap();
        let admin = store.authenticate(&recovery).await.unwrap();
        let (signing, verifier) = signer();
        // Exercise a deployment whose default snapshot spans the entire
        // transaction, even while the import commits on another connection.
        let sessions = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .after_connect(|db, _| {
                Box::pin(async move {
                    sqlx::query(
                        "SET SESSION CHARACTERISTICS AS TRANSACTION ISOLATION LEVEL REPEATABLE READ",
                    )
                    .execute(db)
                    .await?;
                    Ok(())
                })
            })
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let licenses = Licenses::open(sessions, verifier).await.unwrap();
        let mut term = claims(licenses.status().await.unwrap().organization_id, Utc::now());
        term.valid_until = Utc::now() + Duration::seconds(5);
        licenses.import(&issue(&signing, &term)).await.unwrap();

        // Both revisions and the session remain live: only the committed
        // correction can invalidate the original binding in the last case.
        let correction = Claims {
            revision: term.revision + 1,
            valid_from: term.valid_until,
            valid_until: term.valid_until + Duration::days(30),
            ..term.clone()
        };
        let signed = issue(&signing, &correction);
        for (kind, change) in [
            (
                "oidc",
                Some("UPDATE sessions SET revoked_at=clock_timestamp() WHERE digest=$1"),
            ),
            ("saml", Some("DELETE FROM sessions WHERE digest=$1")),
            ("oidc", None),
        ] {
            let token = format!("oe_{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            let digest = Sha256::digest(token.as_bytes()).to_vec();
            let mut db = pool.acquire().await.unwrap();
            sqlx::query(
                "INSERT INTO sessions(digest,principal_id,expires_at,proof_kind)
                         VALUES($1,$2,clock_timestamp()+interval '1 hour',$3)",
            )
            .bind(&digest)
            .bind(admin.id())
            .bind(kind)
            .execute(&mut *db)
            .await
            .unwrap();
            licenses
                .record_identity_session(
                    &mut db,
                    &digest,
                    term.license_id,
                    i64::from(term.revision),
                    Utc::now() + Duration::days(1),
                )
                .await
                .unwrap();
            drop(db);
            assert_eq!(
                licenses.verify_identity_session(&token).await.unwrap(),
                Some(true)
            );
            let device: Uuid = sqlx::query_scalar(
                "INSERT INTO operator_devices(parent_session,challenge,public_key,expires_at)
                 SELECT session_id,$2,$3,expires_at FROM sessions WHERE digest=$1 RETURNING id",
            )
            .bind(&digest)
            .bind(Sha256::digest(&digest).to_vec())
            .bind(vec![4u8; 65])
            .fetch_one(&pool)
            .await
            .unwrap();
            let handle = format!("om_{device}");
            assert_eq!(
                licenses.verify_identity_session(&handle).await.unwrap(),
                Some(true)
            );
            let race = async {
                let mut gate = pool.begin().await.unwrap();
                sqlx::query(
                    "SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:license',0))",
                )
                .execute(&mut *gate)
                .await
                .unwrap();
                assert_eq!(
                    licenses.verify_identity_session(&recovery).await.unwrap(),
                    None
                );
                let (decision, ()) =
                    tokio::join!(licenses.verify_identity_session(&token), async {
                        // The shared wait follows classification of the managed session.
                        let waiting = "SELECT EXISTS(SELECT FROM pg_locks
                            WHERE NOT granted AND locktype='advisory' AND mode='ShareLock'
                            AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))";
                        while !sqlx::query_scalar::<_, bool>(waiting)
                            .fetch_one(&mut *gate)
                            .await
                            .unwrap()
                        {
                            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                        }
                        if let Some(change) = change {
                            let changed = sqlx::query(change)
                                .bind(&digest)
                                .execute(&mut *gate)
                                .await
                                .unwrap();
                            assert_eq!(changed.rows_affected(), 1);
                        } else {
                            let remaining = (term.valid_until - Utc::now()
                                + Duration::milliseconds(150))
                            .to_std()
                            .unwrap_or_default();
                            tokio::time::sleep(remaining).await;
                            let staged = licenses.stage_import(&mut gate, &signed).await.unwrap();
                            let status = staged.finish().unwrap();
                            assert_eq!(status.effective.as_ref(), Some(&correction));
                        }
                        gate.commit().await.unwrap();
                    });
                assert_eq!(decision.unwrap(), Some(false));
                assert_eq!(
                    licenses.verify_identity_session(&handle).await.unwrap(),
                    Some(false)
                );
                if change.is_none() {
                    let mut db = pool.acquire().await.unwrap();
                    let binding = Licenses::identity_session(&mut db, &digest)
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(binding.live && binding.valid_until.unwrap() > Utc::now());
                    assert_eq!(binding.revision, Some(i64::from(term.revision)));
                    assert_eq!(
                        licenses.status().await.unwrap().effective.as_ref(),
                        Some(&correction)
                    );
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(20), race)
                .await
                .expect("only the managed session should wait for the import");
        }
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn waiting_on_the_entitlement_table_does_not_extend_a_term(pool: PgPool) {
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        store
            .bootstrap("Expiry order", "Local recovery")
            .await
            .unwrap();
        let (signing, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let mut short = claims(org, Utc::now());
        short.valid_until = Utc::now() + Duration::seconds(2);
        let file = issue(&signing, &short);
        assert_eq!(licenses.import(&file).await.unwrap().state, State::Active);

        let mut blocker = pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE oe_entitlements IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        let checks = async { tokio::join!(licenses.require(), licenses.import(&file)) };
        tokio::pin!(checks);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut checks)
                .await
                .is_err()
        );
        let remaining = (short.valid_until - Utc::now()).to_std().unwrap();
        tokio::time::sleep(remaining).await;
        blocker.commit().await.unwrap();
        let (decision, import) = checks.await;
        assert!(matches!(decision, Err(Error::Inactive)));
        assert!(matches!(import, Err(Error::Invalid(Invalid::Expired))));
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn current_file_after_future_download_cannot_undo_a_correction(pool: PgPool) {
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        store
            .bootstrap("License order", "Local recovery")
            .await
            .unwrap();
        let (signing, verifier) = signer();
        let licenses = Licenses::open(pool, verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let now = Utc::now();
        let first = claims(org, now);
        let mut next = first.clone();
        next.revision = 2;
        next.valid_from = first.valid_until;
        next.valid_until = next.valid_from + Duration::days(30);
        let future = issue(&signing, &next);
        assert_eq!(
            licenses.import(&future).await.unwrap().state,
            State::Pending
        );
        assert!(matches!(licenses.require().await, Err(Error::Inactive)));
        for delta in [-1, 1] {
            let mut bad = first.clone();
            bad.valid_until += Duration::seconds(delta);
            assert!(matches!(
                licenses.import(&issue(&signing, &bad)).await,
                Err(Error::Revision)
            ));
        }
        let current = issue(&signing, &first);
        let activated = licenses.import(&current).await.unwrap();
        assert_eq!(activated.effective, Some(first.clone()));
        assert_eq!(activated.pending, Some(next.clone()));
        assert_eq!(licenses.require().await.unwrap(), first);
        let mut conflict = first.clone();
        conflict.valid_from -= Duration::hours(1);
        assert!(matches!(
            licenses.import(&issue(&signing, &conflict)).await,
            Err(Error::Revision)
        ));
        let mut corrected = first;
        corrected.revision = 3;
        corrected.valid_until = now + Duration::days(1);
        licenses.import(&issue(&signing, &corrected)).await.unwrap();
        let repeated = licenses.import(&current).await.unwrap();
        assert_eq!(repeated.effective, Some(corrected.clone()));
        assert!(repeated.pending.is_none());
        for when in [corrected.valid_until, next.valid_from] {
            assert_eq!(
                licenses.status_at(when).await.unwrap().state,
                State::Expired
            );
        }
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable Postgres"]
    async fn monthly_key_pending_multiyear_renewal_and_expiry(pool: PgPool) {
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        let recovery = store
            .bootstrap("License fixture", "Local recovery")
            .await
            .unwrap();
        let admin = store.authenticate(&recovery).await.unwrap();
        let now = Utc::now();
        let (signing, verifier) = signer();
        let licenses = Licenses::open(pool, verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let first = claims(org, now);
        let monthly = issue(&signing, &first);
        assert_eq!(
            licenses.import(&monthly).await.unwrap().state,
            State::Active
        );
        let mut renewal = first.clone();
        renewal.revision += 1;
        renewal.valid_from = first.valid_until + Duration::days(1);
        renewal.valid_until = renewal.valid_from + Duration::days(730);
        let future = issue(&signing, &renewal);
        let check = licenses.import(&future).await.unwrap();
        assert_eq!(check.effective, Some(first.clone()));
        assert_eq!(check.pending, Some(renewal.clone()));
        assert!(licenses.import("not-signed").await.is_err());
        assert!(
            licenses
                .import(&issue(&signing, &claims(Uuid::new_v4(), now)))
                .await
                .is_err()
        );
        assert_eq!(
            licenses.status_at(first.valid_until).await.unwrap().state,
            State::Expired
        );
        assert_eq!(
            licenses
                .status_at(renewal.valid_from)
                .await
                .unwrap()
                .effective,
            Some(renewal.clone())
        );
        assert_eq!(
            licenses.status_at(renewal.valid_until).await.unwrap().state,
            State::Expired
        );
        assert!(store.authenticate(&recovery).await.is_ok());
        assert!(store.is_admin(&admin).await.unwrap());
    }
}
