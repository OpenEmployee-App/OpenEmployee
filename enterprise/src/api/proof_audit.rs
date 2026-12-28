//! Audit gaps in otherwise continuous proof, not routine telemetry.
use super::reports::Tx;
use axum::http::StatusCode;
use openemployee_domain::{
    controls::{ReviewProof, WorkspaceProof},
    sha256,
};
use sqlx::Acquire;
use uuid::Uuid;

const UNAVAILABLE: StatusCode = StatusCode::SERVICE_UNAVAILABLE;

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Device(&'a ReviewProof),
    Host(&'a WorkspaceProof),
}

impl Source<'_> {
    async fn actor(self, tx: &mut Tx<'_>, company: Uuid) -> Result<Uuid, sqlx::Error> {
        let (kind, provider, tenant, key) = match self {
            Self::Device(r) => ("device", &r.provider, &r.tenant, &r.public_key),
            Self::Host(r) => ("host", &r.provider, &r.tenant, &r.public_key),
        };
        let identity = serde_json::json!(["posture-v1", company, kind, provider, tenant, key]);
        let fingerprint = sha256(identity.to_string().as_bytes());
        // Reserve first so concurrent reports cannot leave orphan principals.
        let fresh: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO oe_posture_reporters(fingerprint,actor_id) VALUES($1,gen_random_uuid())
             ON CONFLICT (fingerprint) DO NOTHING RETURNING actor_id",
        )
        .bind(&fingerprint)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(id) = fresh {
            sqlx::query("INSERT INTO principals(id,name,kind,enabled) VALUES($1,$2,'agent',false)")
                .bind(id)
                .bind(format!("Managed {kind} evidence source"))
                .execute(&mut **tx)
                .await?;
            return Ok(id);
        }
        sqlx::query_scalar(
            "SELECT p.id FROM oe_posture_reporters r JOIN principals p ON p.id=r.actor_id
             WHERE r.fingerprint=$1 AND p.kind='agent' AND NOT p.enabled
               AND NOT EXISTS (SELECT FROM seats WHERE principal_id=p.id)
             FOR SHARE OF p,r",
        )
        .bind(fingerprint)
        .fetch_one(&mut **tx)
        .await
    }

    async fn record(self, tx: &mut Tx<'_>, actor: Uuid, accepted: bool) -> Result<(), StatusCode> {
        let event = match (self, accepted) {
            (Self::Device(_), true) => "posture.renewed_after_lapse",
            (Self::Device(_), false) => "posture.renewal_withheld",
            (Self::Host(_), true) => "workspace_host.renewed_after_lapse",
            (Self::Host(_), false) => "workspace_host.renewal_withheld",
        };
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,$2)")
            .bind(actor)
            .bind(event)
            .execute(&mut **tx)
            .await
            .map_err(|_| UNAVAILABLE)?;
        Ok(())
    }
}

#[cfg(test)]
pub(super) async fn only_reporter(pool: &sqlx::PgPool) -> Uuid {
    let rows: Vec<Uuid> = sqlx::query_scalar(
        "SELECT p.id FROM oe_posture_reporters r JOIN principals p ON p.id=r.actor_id
         WHERE NOT p.enabled AND p.kind='agent'
         AND NOT EXISTS (SELECT FROM memberships WHERE principal_id=p.id)
         AND NOT EXISTS (SELECT FROM sessions WHERE principal_id=p.id)
         AND NOT EXISTS (SELECT FROM seats WHERE principal_id=p.id)
         AND NOT EXISTS (SELECT FROM local_role_people WHERE principal_id=p.id)
         AND NOT EXISTS (SELECT FROM history h WHERE h.actor_id=p.id
             AND (h.task_id IS NOT NULL OR h.detail <> '{}'::jsonb))",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    rows[0]
}

// Only call after binding and admission of a positive renewal. Its old
// proof is already expired if the audit projection fails. Crossing the
// deadline while writing the audit must not leave a success receipt.
pub(super) async fn finish(
    tx: &mut Tx<'_>,
    company: Uuid,
    renewal: Option<Source<'_>>,
    check: impl AsyncFnOnce(&mut Tx<'_>) -> Result<bool, StatusCode>,
) -> Result<bool, StatusCode> {
    let Some(source) = renewal else {
        return check(tx).await;
    };
    let actor = source.actor(tx, company).await.map_err(|_| UNAVAILABLE)?;
    let mut pending = tx.begin().await.map_err(|_| UNAVAILABLE)?;
    source.record(&mut pending, actor, true).await?;
    if check(&mut pending).await? {
        pending.commit().await.map_err(|_| UNAVAILABLE)?;
        Ok(true)
    } else {
        pending.rollback().await.map_err(|_| UNAVAILABLE)?;
        source.record(tx, actor, false).await?;
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    async fn identify(pool: &PgPool, company: Uuid, source: Source<'_>) -> Uuid {
        let mut tx = pool.begin().await.unwrap();
        let actor = source.actor(&mut tx, company).await.unwrap();
        tx.commit().await.unwrap();
        actor
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires disposable PostgreSQL"]
    async fn concurrent_observations_share_a_disabled_identity_only_within_the_same_issuer(
        pool: PgPool,
    ) {
        // This checks identity allocation, not the signature verifier.
        sqlx::raw_sql(include_str!("proof_audit.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let store = openemployee_store::Store::from_pool(pool.clone())
            .await
            .unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let company: Uuid = sqlx::query_scalar("SELECT id FROM company")
            .fetch_one(&pool)
            .await
            .unwrap();
        let rule = ReviewProof {
            provider: "health".into(),
            tenant: "north".into(),
            public_key: "a".repeat(43),
            capabilities: ["fixture.record.put".into()].into(),
        };
        let initial = Source::Device(&rule);
        let (first, second) = tokio::join!(
            identify(&pool, company, initial),
            identify(&pool, company, initial)
        );
        assert_eq!(first, second);
        assert_eq!(only_reporter(&pool).await, first);
        assert!(store.employee_session(&admin, first).await.is_err());
        assert!(store.recovery_session(first).await.is_err());
        sqlx::raw_sql(include_str!("proof_audit.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let mut rescope = rule.clone();
        rescope.capabilities.insert("calendar.create".into());
        assert_eq!(
            identify(&pool, company, Source::Device(&rescope)).await,
            first
        );
        let mut identities = std::collections::HashSet::from([first]);
        for other in [
            ReviewProof {
                provider: "new-provider".into(),
                ..rule.clone()
            },
            ReviewProof {
                tenant: "south".into(),
                ..rule.clone()
            },
            ReviewProof {
                public_key: "b".repeat(43),
                ..rule.clone()
            },
        ] {
            assert!(identities.insert(identify(&pool, company, Source::Device(&other)).await));
        }
        let host = WorkspaceProof {
            provider: rule.provider.clone(),
            tenant: rule.tenant.clone(),
            public_key: rule.public_key.clone(),
            hosts: Default::default(),
        };
        assert!(identities.insert(identify(&pool, company, Source::Host(&host)).await));
        assert!(identities.insert(identify(&pool, Uuid::new_v4(), initial).await));
        let accounts: (i64,i64,i64,i64) = sqlx::query_as(
            "SELECT count(*),count(*) FILTER(WHERE p.enabled OR p.kind<>'agent'),
                (SELECT count(*) FROM seats s JOIN oe_posture_reporters r ON r.actor_id=s.principal_id),
                (SELECT count(*) FROM sessions s JOIN oe_posture_reporters r ON r.actor_id=s.principal_id)
             FROM principals p JOIN oe_posture_reporters r ON p.id=r.actor_id"
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(accounts, (6, 0, 0, 0));
        assert_eq!(
            store.directory(&admin).await.unwrap().len(),
            fixture.seats.len()
        );
    }
}
