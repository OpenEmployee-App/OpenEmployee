use openemployee_domain::{
    guest::{GuestModule, MAX_PACKAGES, valid_module_name},
    sha256,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use url::Url;
use uuid::Uuid;

use crate::{
    Error, Human, Store, checked_endpoint,
    work::{Tx, current_human, log},
};

pub use openemployee_domain::guest::PACKAGE_BYTES;

#[derive(Serialize, FromRow)]
pub struct PackagePin {
    pub id: Uuid,
    pub name: String,
    pub version: String,
    pub sha256: String,
}

pub(crate) async fn available(tx: &mut Tx<'_>, seat: Uuid) -> Result<Vec<PackagePin>, Error> {
    Ok(sqlx::query_as(
        "SELECT p.id,p.name,p.version,p.sha256 FROM workspace_packages p
        JOIN workspace_package_sources s ON s.id=p.source_id WHERE p.seat_id=$1
        AND p.approved_by IS NOT NULL AND p.revoked_at IS NULL AND s.revoked_at IS NULL
        ORDER BY p.approved_at DESC,p.id LIMIT 128",
    )
    .bind(seat)
    .fetch_all(&mut **tx)
    .await?)
}

pub(super) async fn resolve(
    tx: &mut Tx<'_>,
    seat: Uuid,
    ids: &[Uuid],
) -> Result<Vec<GuestModule>, Error> {
    if ids.len() > MAX_PACKAGES {
        return Err(Error::Invalid("package count"));
    }
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT p.name,p.sha256,p.content FROM workspace_packages p
        JOIN workspace_package_sources s ON s.id=p.source_id WHERE p.seat_id=$1 AND p.id=ANY($2)
        AND p.approved_by IS NOT NULL AND p.revoked_at IS NULL AND s.revoked_at IS NULL
        ORDER BY p.name FOR SHARE OF p,s",
    )
    .bind(seat)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    if rows.len() != ids.len() {
        return Err(Error::Denied);
    }
    Ok(rows
        .into_iter()
        .map(|(name, sha256, content)| GuestModule {
            name,
            sha256,
            content,
        })
        .collect())
}

async fn fence_revoked(tx: &mut Tx<'_>, seat: Uuid) -> Result<(), Error> {
    sqlx::query("WITH stopped AS (
        UPDATE workspace_code_jobs j SET state='fenced' WHERE j.seat_id=$1 AND j.state='queued'
        AND EXISTS(SELECT 1 FROM workspace_packages p JOIN workspace_package_sources s ON s.id=p.source_id
            WHERE p.id=ANY(j.package_ids) AND (s.revoked_at IS NOT NULL OR p.revoked_at IS NOT NULL))
        RETURNING lease_id)
        UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE id IN (SELECT lease_id FROM stopped)")
        .bind(seat).execute(&mut **tx).await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageSourceConfig {
    pub base_url: String,
    pub reviewer_id: Option<Uuid>,
}

#[derive(Serialize, FromRow)]
pub struct PackageSource {
    pub id: Uuid,
    pub base_url: String,
    pub reviewer_id: Option<Uuid>,
}

#[derive(Serialize, FromRow)]
pub struct PackageWorkspace {
    pub id: Uuid,
    pub name: String,
    pub can_stage: bool,
    pub can_register: bool,
    pub review_sources: Vec<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageRequest {
    pub source_id: Uuid,
    pub name: String,
    pub version: String,
    pub sha256: String,
}

#[derive(Serialize, FromRow)]
pub struct Package {
    pub id: Uuid,
    pub source_id: Uuid,
    pub name: String,
    pub version: String,
    pub sha256: String,
    pub bytes: i32,
    pub staged_by: Uuid,
    pub approved_by: Option<Uuid>,
    pub revoked: bool,
}

fn validate(input: &PackageRequest) -> Result<(), Error> {
    if !valid_module_name(&input.name)
        || input.version.len() > 48
        || !input.version.starts_with(|ch: char| ch.is_ascii_digit())
        || !input
            .version
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
        || input.sha256.len() != 64
        || !input
            .sha256
            .bytes()
            .all(|ch| ch.is_ascii_digit() || (b'a'..=b'f').contains(&ch))
    {
        return Err(Error::Invalid("package pin"));
    }
    Ok(())
}

async fn source_for_stage(
    tx: &mut Tx<'_>,
    human: &Human,
    seat: Uuid,
    input: &PackageRequest,
) -> Result<Url, Error> {
    validate(input)?;
    super::manage(tx, human, seat).await?;
    let base: String = sqlx::query_scalar(
        "SELECT base_url FROM workspace_package_sources
        WHERE seat_id=$1 AND id=$2 AND revoked_at IS NULL FOR SHARE",
    )
    .bind(seat)
    .bind(input.source_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let mut url = checked_endpoint(&base)?;
    url.path_segments_mut()
        .map_err(|_| Error::Invalid("package source"))?
        .pop_if_empty()
        .push(&input.name)
        .push(&input.version)
        .push(&format!("{}.py", input.name));
    Ok(url)
}

async fn access(tx: &mut Tx<'_>, human: &Human, seat: Uuid) -> Result<bool, Error> {
    let kind = current_human(tx, human).await?;
    let owner: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id
        AND m.principal_id=$2 AND m.role='owner') FROM seats s WHERE s.id=$1 FOR UPDATE OF s",
    )
    .bind(seat)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    Ok(kind == "admin" || owner)
}

impl Store {
    pub async fn package_workspaces(&self, human: &Human) -> Result<Vec<PackageWorkspace>, Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        let rows = sqlx::query_as("SELECT s.id,s.name,($2 OR m.principal_id IS NOT NULL) AS can_stage,
            $2 AS can_register,r.review_sources FROM seats s
            LEFT JOIN memberships m ON m.team_id=s.team_id AND m.role='owner' AND m.principal_id=$1
            CROSS JOIN LATERAL (SELECT ARRAY(SELECT id FROM workspace_package_sources
              WHERE seat_id=s.id AND revoked_at IS NULL AND ($2 OR reviewer_id=$1)) AS review_sources) r
            WHERE $2 OR m.principal_id IS NOT NULL OR cardinality(r.review_sources)>0
            ORDER BY s.name,s.id LIMIT 1000")
            .bind(human.id).bind(admin).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn add_package_source(
        &self,
        human: &Human,
        seat: Uuid,
        config: PackageSourceConfig,
    ) -> Result<PackageSource, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let mut base = checked_endpoint(&config.base_url)?;
        if base.as_str().len() > 1024 {
            return Err(Error::Invalid("package source"));
        }
        base.path_segments_mut()
            .map_err(|_| Error::Invalid("package source"))?
            .pop_if_empty()
            .push("");
        let source: PackageSource = sqlx::query_as(
            "INSERT INTO workspace_package_sources(id,seat_id,base_url,reviewer_id,registered_by)
            SELECT $1, s.id, $3, $4, $5 FROM seats s WHERE s.id=$2 AND ($4::uuid IS NULL OR EXISTS(
                SELECT 1 FROM principals WHERE id=$4 AND kind='employee' AND enabled))
            ON CONFLICT DO NOTHING RETURNING id,base_url,reviewer_id",
        )
        .bind(Uuid::new_v4())
        .bind(seat)
        .bind(base.as_str())
        .bind(config.reviewer_id)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict(
            "invalid seat, reviewer or duplicate source",
        ))?;
        log(
            &mut tx,
            human.id,
            None,
            "package.source_added",
            json!({"seat":seat,"source":source.id,"reviewer":source.reviewer_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(source)
    }

    pub async fn package_sources(
        &self,
        human: &Human,
        seat: Uuid,
    ) -> Result<Vec<PackageSource>, Error> {
        let mut tx = self.pool.begin().await?;
        let manager = access(&mut tx, human, seat).await?;
        let sources = sqlx::query_as(
            "SELECT id,base_url,reviewer_id FROM workspace_package_sources
            WHERE seat_id=$1 AND revoked_at IS NULL AND ($2 OR reviewer_id=$3) ORDER BY base_url",
        )
        .bind(seat)
        .bind(manager)
        .bind(human.id)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(sources)
    }

    pub async fn remove_package_source(
        &self,
        human: &Human,
        seat: Uuid,
        source: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        super::manage(&mut tx, human, seat).await?;
        sqlx::query(
            "UPDATE workspace_package_sources SET revoked_at=clock_timestamp()
            WHERE seat_id=$1 AND id=$2 AND revoked_at IS NULL RETURNING id",
        )
        .bind(seat)
        .bind(source)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        fence_revoked(&mut tx, seat).await?;
        log(
            &mut tx,
            human.id,
            None,
            "package.source_revoked",
            json!({"seat":seat,"source":source}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn package_url(
        &self,
        human: &Human,
        seat: Uuid,
        input: &PackageRequest,
    ) -> Result<Url, Error> {
        let mut tx = self.pool.begin().await?;
        let url = source_for_stage(&mut tx, human, seat, input).await?;
        tx.commit().await?;
        Ok(url)
    }

    pub async fn stage_package(
        &self,
        human: &Human,
        seat: Uuid,
        input: &PackageRequest,
        bytes: &[u8],
    ) -> Result<Package, Error> {
        if !(1..=PACKAGE_BYTES).contains(&bytes.len())
            || bytes.contains(&0)
            || sha256(bytes) != input.sha256
        {
            return Err(Error::Invalid("package content or digest"));
        }
        let content = std::str::from_utf8(bytes).map_err(|_| Error::Invalid("package encoding"))?;
        let mut tx = self.pool.begin().await?;
        source_for_stage(&mut tx, human, seat, input).await?;
        let package: Package = sqlx::query_as("INSERT INTO workspace_packages(id,seat_id,source_id,name,version,sha256,content,staged_by)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (source_id,name,version,sha256) DO UPDATE SET id=workspace_packages.id
            RETURNING id,source_id,name,version,sha256,octet_length(content) AS bytes,staged_by,approved_by,revoked_at IS NOT NULL AS revoked")
            .bind(Uuid::new_v4()).bind(seat).bind(input.source_id).bind(&input.name).bind(&input.version)
            .bind(&input.sha256).bind(content).bind(human.id).fetch_one(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "package.staged",
            json!({"seat":seat,"package":package.id,"sha256":input.sha256}),
        )
        .await?;
        tx.commit().await?;
        Ok(package)
    }

    pub async fn packages(&self, human: &Human, seat: Uuid) -> Result<Vec<Package>, Error> {
        let mut tx = self.pool.begin().await?;
        let manager = access(&mut tx, human, seat).await?;
        let packages = sqlx::query_as("SELECT p.id,p.source_id,p.name,p.version,p.sha256,octet_length(p.content) AS bytes,
            p.staged_by,p.approved_by,p.revoked_at IS NOT NULL OR s.revoked_at IS NOT NULL AS revoked
            FROM workspace_packages p JOIN workspace_package_sources s ON s.id=p.source_id
            WHERE p.seat_id=$1 AND ($2 OR (s.reviewer_id=$3 AND s.revoked_at IS NULL))
            ORDER BY p.staged_at DESC,p.id LIMIT 500")
            .bind(seat).bind(manager).bind(human.id).fetch_all(&mut *tx).await?;
        if manager {
            log(
                &mut tx,
                human.id,
                None,
                "package.catalog_inspected",
                json!({"seat":seat}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(packages)
    }

    pub async fn package_content(
        &self,
        human: &Human,
        seat: Uuid,
        id: Uuid,
    ) -> Result<String, Error> {
        let mut tx = self.pool.begin().await?;
        let manager = access(&mut tx, human, seat).await?;
        let (content, digest): (String, String) = sqlx::query_as(
            "SELECT p.content,p.sha256 FROM workspace_packages p
            JOIN workspace_package_sources s ON s.id=p.source_id WHERE p.seat_id=$1 AND p.id=$2
            AND ($3 OR (s.reviewer_id=$4 AND s.revoked_at IS NULL))",
        )
        .bind(seat)
        .bind(id)
        .bind(manager)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if sha256(content.as_bytes()) != digest {
            return Err(Error::Conflict("package integrity check failed"));
        }
        log(
            &mut tx,
            human.id,
            None,
            "package.inspected",
            json!({"seat":seat,"package":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(content)
    }

    pub async fn review_package(
        &self,
        human: &Human,
        seat: Uuid,
        id: Uuid,
        digest: &str,
        approve: bool,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let admin = current_human(&mut tx, human).await? == "admin";
        sqlx::query("SELECT id FROM seats WHERE id=$1 FOR UPDATE")
            .bind(seat)
            .execute(&mut *tx)
            .await?;
        let (content, stored, approved): (String, String, bool) = sqlx::query_as(
            "SELECT p.content,p.sha256,p.approved_by IS NOT NULL
            FROM workspace_packages p JOIN workspace_package_sources s ON s.id=p.source_id
            WHERE p.seat_id=$1 AND p.id=$2 AND ($3 OR s.reviewer_id=$4) AND s.revoked_at IS NULL
            AND p.revoked_at IS NULL FOR UPDATE OF p",
        )
        .bind(seat)
        .bind(id)
        .bind(admin)
        .bind(human.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if stored != digest || (approve && (approved || sha256(content.as_bytes()) != digest)) {
            return Err(Error::Conflict("package review is stale or invalid"));
        }
        let event = if approve {
            sqlx::query("UPDATE workspace_packages SET approved_by=$2,approved_at=clock_timestamp() WHERE id=$1")
                .bind(id).bind(human.id).execute(&mut *tx).await?;
            "package.approved"
        } else {
            sqlx::query("UPDATE workspace_packages SET revoked_at=clock_timestamp() WHERE id=$1")
                .bind(id)
                .execute(&mut *tx)
                .await?;
            fence_revoked(&mut tx, seat).await?;
            "package.revoked"
        };
        log(
            &mut tx,
            human.id,
            None,
            event,
            json!({"seat":seat,"package":id,"sha256":digest}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
