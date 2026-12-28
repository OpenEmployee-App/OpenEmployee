use openemployee_domain::{
    RolePack, ToolModule,
    transform::{self, TransformInput, TransformKind},
    valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    jobs::lock_task,
    work::{Tx, can_review, current_human, log},
};

mod ledger;
pub use ledger::LedgerPermit;
mod permit;
pub use permit::TransformPermit;
pub(crate) mod requirements;
pub use requirements::{RequireTransform, RequiredTransform, TransformRequirements};

fn resources() -> serde_json::Value {
    json!({"memory_bytes":transform::MAX_MEMORY_BYTES,"table_elements":transform::MAX_TABLE_ELEMENTS,
           "fuel":transform::FUEL,"instances":1,"max_module_bytes":transform::MAX_MODULE_BYTES,
           "ledger_rows":transform::MAX_LEDGER_ROWS,"ledger_bytes":transform::MAX_LEDGER_BYTES,
           "host_imports":false,"start_function":false})
}

pub(crate) async fn reviewed_replay(
    tx: &mut Tx<'_>,
    role: &str,
    digest: &str,
    name: &str,
    sha: &str,
    kind: TransformKind,
) -> Result<(), Error> {
    let replay: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT replay FROM tool_releases WHERE role=$1 AND role_digest=$2 AND name=$3
         AND sha256=$4 AND approved_by IS NOT NULL AND revoked_at IS NULL FOR SHARE",
    )
    .bind(role)
    .bind(digest)
    .bind(name)
    .bind(sha)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let current = replay
        .and_then(|value| serde_json::from_value::<Vec<(TransformInput, i64)>>(value).ok())
        .is_some_and(|cases| {
            (1..=32).contains(&cases.len())
                && cases
                    .iter()
                    .all(|(input, _)| input.values_for(kind).is_ok())
        });
    if !current {
        return Err(Error::Conflict(
            "the module needs an approved, current typed replay",
        ));
    }
    Ok(())
}

#[derive(Deserialize, Serialize, FromRow, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModuleRelease {
    pub role: String,
    pub role_digest: String,
    pub name: String,
}

#[derive(Serialize, FromRow, PartialEq, Eq)]
pub struct StagedModule {
    #[sqlx(flatten)]
    pub release: ModuleRelease,
    pub sha256: String,
    pub bytes: i64,
    pub approved: bool,
    pub revoked: bool,
    #[sqlx(skip)]
    #[serde(skip_serializing_if = "TransformKind::is_integer")]
    pub input: TransformKind,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformCheck {
    pub input: TransformInput,
    pub expected: i64,
}

impl ModuleRelease {
    fn valid(&self) -> bool {
        valid_id(&self.role)
            && valid_id(&self.name)
            && self.role_digest.len() == 64
            && self
                .role_digest
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    }
}

pub(crate) fn transform_bound(pack: &RolePack, module: &ToolModule) -> bool {
    module.capabilities == ["compute.transform"]
        && pack
            .capabilities
            .iter()
            .any(|cap| cap == "compute.transform")
}

// The reviewed role digest commits to the exact module name, bytes and
// binding. Check old releases too: empty bindings used to pass staging.
async fn verify_binding(
    tx: &mut Tx<'_>,
    release: &ModuleRelease,
    sha: &str,
) -> Result<TransformKind, Error> {
    let pack: Json<RolePack> =
        sqlx::query_scalar("SELECT pack FROM role_versions WHERE role=$1 AND digest=$2 FOR SHARE")
            .bind(&release.role)
            .bind(&release.role_digest)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    if pack.role != release.role || pack.digest() != release.role_digest {
        return Err(Error::Conflict("the published module role changed"));
    }
    pack.tool_modules
        .iter()
        .find(|module| {
            module.name == release.name && module.sha256 == sha && transform_bound(&pack, module)
        })
        .map(|module| module.input)
        .ok_or(Error::Conflict(
            "the published role must bind these exact module bytes to compute.transform",
        ))
}

impl Store {
    pub async fn stage_module(
        &self,
        human: &Human,
        release: &ModuleRelease,
        sha: &str,
        bytes: i64,
    ) -> Result<StagedModule, Error> {
        if !release.valid() || !(8..=transform::MAX_MODULE_BYTES as i64).contains(&bytes) {
            return Err(Error::Invalid("tool release"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let input = verify_binding(&mut tx, release, sha).await?;
        let mut staged: StagedModule=sqlx::query_as("INSERT INTO tool_releases(role,role_digest,name,sha256,bytes,staged_by)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(role,role_digest,name) DO UPDATE SET sha256=tool_releases.sha256
            WHERE tool_releases.sha256=excluded.sha256 AND tool_releases.bytes=excluded.bytes
            RETURNING role,role_digest,name,sha256,bytes,approved_by IS NOT NULL AS approved,revoked_at IS NOT NULL AS revoked")
            .bind(&release.role).bind(&release.role_digest).bind(&release.name).bind(sha).bind(bytes).bind(human.id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("staged module bytes differ"))?;
        staged.input = input;
        log(
            &mut tx,
            human.id,
            None,
            "module.staged",
            json!({"role":release.role,"version":release.role_digest,
            "name":release.name,"sha256":sha,"input":input,"capabilities":["compute.transform"],
            "bytes":bytes,"resources":resources()}),
        )
        .await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(staged)
    }

    pub async fn staged_module(
        &self,
        human: &Human,
        release: &ModuleRelease,
    ) -> Result<StagedModule, Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let mut item: StagedModule=sqlx::query_as("SELECT role,role_digest,name,sha256,bytes,approved_by IS NOT NULL AS approved,revoked_at IS NOT NULL AS revoked
            FROM tool_releases WHERE role=$1 AND role_digest=$2 AND name=$3")
            .bind(&release.role).bind(&release.role_digest).bind(&release.name).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        item.input = verify_binding(&mut tx, release, &item.sha256).await?;
        tx.commit().await?;
        Ok(item)
    }

    pub async fn activate_module(
        &self,
        human: &Human,
        release: &ModuleRelease,
        sha: &str,
        replay: Vec<TransformCheck>,
    ) -> Result<(), Error> {
        if replay.is_empty() || replay.len() > 32 {
            return Err(Error::Invalid("transform replay cases"));
        }
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let input = verify_binding(&mut tx, release, sha).await?;
        for check in &replay {
            check.input.values_for(input)?;
        }
        let replay = serde_json::to_value(
            replay
                .iter()
                .map(|check| json!([check.input, check.expected]))
                .collect::<Vec<_>>(),
        )?;
        let updated=sqlx::query("UPDATE tool_releases SET approved_by=$5,replay=$6
            WHERE role=$1 AND role_digest=$2 AND name=$3 AND sha256=$4 AND revoked_at IS NULL AND approved_by IS NULL")
            .bind(&release.role).bind(&release.role_digest).bind(&release.name)
            .bind(sha).bind(human.id).bind(&replay).execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            return Err(Error::Conflict(
                "tool approval is stale, revoked, or already recorded",
            ));
        }
        log(&mut tx,human.id,None,"module.replayed",json!({"role":release.role,"version":release.role_digest,
                "name":release.name,"sha256":sha,"input":input,"resources":resources(),
                "cases":replay.as_array().map(Vec::len),
                "replay_sha256":openemployee_domain::sha256(&openemployee_domain::canonical_json(&replay))})).await?;
        log(
            &mut tx,
            human.id,
            None,
            "module.approved",
            json!({"role":release.role,"version":release.role_digest,"name":release.name,
                "sha256":sha,"capabilities":["compute.transform"],"input":input}),
        )
        .await?;
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn revoke_module(&self, human: &Human, release: &ModuleRelease) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let updated = sqlx::query(
            "UPDATE tool_releases SET revoked_at=clock_timestamp()
            WHERE role=$1 AND role_digest=$2 AND name=$3 AND revoked_at IS NULL",
        )
        .bind(&release.role)
        .bind(&release.role_digest)
        .bind(&release.name)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(Error::NotFound);
        }
        log(
            &mut tx,
            human.id,
            None,
            "module.revoked",
            json!({"role":release.role,"version":release.role_digest,"name":release.name}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn module_for_task(
        &self,
        human: &Human,
        task: Uuid,
        name: &str,
    ) -> Result<StagedModule, Error> {
        let mut tx = self.pool.begin().await?;
        let (_, module) = task_module(&mut tx, human, task, name).await?;
        tx.commit().await?;
        Ok(module)
    }
}

async fn task_module(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
    name: &str,
) -> Result<(crate::jobs::TaskLock, StagedModule), Error> {
    current_human(tx, human).await?;
    let item = lock_task(tx, task).await?;
    if !can_review(tx, human.id, item.team_id).await? {
        return Err(Error::NotFound);
    }
    let mut module: StagedModule=sqlx::query_as("SELECT r.role,r.role_digest,r.name,r.sha256,r.bytes,true AS approved,false AS revoked
            FROM tool_releases r JOIN seats s ON s.role=r.role AND s.role_digest=r.role_digest
            JOIN principals p ON p.id=s.principal_id
            WHERE s.id=$1 AND NOT s.paused AND NOT s.release_pending AND p.enabled AND r.name=$2 AND r.approved_by IS NOT NULL
              AND r.revoked_at IS NULL FOR SHARE OF r,p")
            .bind(item.seat_id).bind(name).fetch_optional(&mut **tx).await?.ok_or(Error::NotFound)?;
    module.input = verify_binding(tx, &module.release, &module.sha256).await?;
    reviewed_replay(
        tx,
        &module.release.role,
        &module.release.role_digest,
        name,
        &module.sha256,
        module.input,
    )
    .await?;
    permit::check_authority(tx, human).await?;
    if !can_review(tx, human.id, item.team_id).await? {
        return Err(Error::NotFound);
    }
    Ok((item, module))
}
