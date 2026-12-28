use std::sync::Arc;

use anyhow::{Context, ensure};
use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use openemployee_domain::transform::{
    FUEL, MAX_MEMORY_BYTES, MAX_MODULE_BYTES, MAX_TABLE_ELEMENTS, TransformInput, TransformKind,
};
use openemployee_store::{LedgerPermit, ModuleRelease, StagedModule, Store, TransformCheck};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;
use wasmi::{
    Config, Engine, ExternType, Linker, Module, Store as WasmStore, StoreLimits,
    StoreLimitsBuilder, ValType,
};

use crate::{
    api::{ApiError, actor},
    artifacts::{Artifacts, BlobStore},
};

struct Transform {
    engine: Engine,
    module: Module,
}

impl Transform {
    fn new(bytes: &[u8]) -> anyhow::Result<Self> {
        ensure!(
            bytes.starts_with(b"\0asm") && bytes.len() <= MAX_MODULE_BYTES,
            "expected a bounded WebAssembly binary"
        );
        let mut config = Config::default();
        // Wasmi instantiates and starts together. Reject start functions during validation.
        config.consume_fuel(true).allow_start_fn(false);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes)?;
        ensure!(
            module.imports().next().is_none(),
            "tool modules cannot import host functions"
        );
        let Some(ExternType::Func(signature)) = module.get_export("transform") else {
            anyhow::bail!("tool module must export transform");
        };
        ensure!(
            signature.params() == [ValType::I64] && signature.results() == [ValType::I64],
            "transform must accept and return one i64"
        );
        Ok(Self { engine, module })
    }

    fn run(&self, kind: TransformKind, input: &TransformInput) -> anyhow::Result<i64> {
        let values = input.values_for(kind)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(MAX_MEMORY_BYTES)
            .table_elements(MAX_TABLE_ELEMENTS)
            .instances(1)
            .memories(1)
            .tables(1)
            .trap_on_grow_failure(true)
            .build();
        let mut store = WasmStore::new(&self.engine, limits);
        store.limiter(|limiter| limiter);
        store.set_fuel(FUEL)?;
        let instance = Linker::<StoreLimits>::new(&self.engine)
            .instantiate_and_start(&mut store, &self.module)?;
        let call = instance.get_typed_func::<i64, i64>(&store, "transform")?;
        // One fresh instance and one fuel allowance for the entire input,
        // including all rows. Never return a partial or wrapped total.
        let mut total = 0i64;
        for value in values {
            let output = call.call(&mut store, *value)?;
            total = total.checked_add(output).context("ledger total overflow")?;
        }
        Ok(total)
    }
}

fn disabled() -> ApiError {
    ApiError::BadInput("The private artifact store is required for tool modules.")
}

fn files(files: Artifacts) -> Result<Arc<BlobStore>, ApiError> {
    files.0.ok_or_else(disabled)
}

pub async fn stage(
    State(store): State<Store>,
    Extension(placement): Extension<Artifacts>,
    headers: HeaderMap,
    Query(release): Query<ModuleRelease>,
    bytes: Bytes,
) -> Result<(StatusCode, Json<StagedModule>), ApiError> {
    let human = actor(&store, &headers).await?;
    if !store.is_admin(&human).await? {
        return Err(openemployee_store::Error::Denied.into());
    }
    let files = files(placement)?;
    let count = bytes.len();
    let data = tokio::task::spawn_blocking(move || -> anyhow::Result<Bytes> {
        Transform::new(&bytes)?;
        Ok(bytes)
    })
    .await
    .map_err(|_| ApiError::BadInput("The module validator could not run."))?
    .map_err(|_| ApiError::BadInput("The module must be an import-free WebAssembly transform."))?;
    let hash = files.write(&data).await.map_err(|_| disabled())?;
    let out = store
        .stage_module(&human, &release, &hash, count as i64)
        .await?;
    Ok((StatusCode::CREATED, Json(out)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approve {
    release: ModuleRelease,
    expected_sha256: String,
    checks: Vec<TransformCheck>,
}

pub async fn approve(
    State(store): State<Store>,
    Extension(placement): Extension<Artifacts>,
    headers: HeaderMap,
    Json(input): Json<Approve>,
) -> Result<StatusCode, ApiError> {
    let human = actor(&store, &headers).await?;
    let module = store.staged_module(&human, &input.release).await?;
    if module.sha256 != input.expected_sha256
        || module.revoked
        || module.approved
        || input.checks.is_empty()
        || input.checks.len() > 32
    {
        return Err(openemployee_store::Error::Conflict("module or replay cases changed").into());
    }
    let bytes = files(placement)?
        .read(&module.sha256, module.bytes)
        .await
        .map_err(|_| disabled())?;
    let checks = input.checks.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let machine = Transform::new(&bytes)?;
        for check in checks {
            ensure!(
                machine.run(module.input, &check.input)? == check.expected,
                "transform failed replay"
            );
        }
        Ok(())
    })
    .await
    .map_err(|_| ApiError::BadInput("The module runner could not start."))?
    .map_err(|_| ApiError::BadInput("The module failed its bounded replay."))?;
    store
        .activate_module(&human, &input.release, &module.sha256, input.checks)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn revoke(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(release): Json<ModuleRelease>,
) -> Result<StatusCode, ApiError> {
    store
        .revoke_module(&actor(&store, &headers).await?, &release)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn requirements(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let data = store
        .transform_requirements(&actor(&store, &headers).await?, task)
        .await?;
    Ok(([("cache-control", "private, no-store")], Json(data)))
}

pub async fn require(
    State(store): State<Store>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<openemployee_store::RequireTransform>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let id = store
        .require_transform(&actor(&store, &headers).await?, task, input)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id}))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Invoke {
    name: String,
    input: InvocationInput,
    expected_role_digest: Option<String>,
}

// References are valid for one task invocation only. Saved approval cases
// still take inline synthetic data and cannot cause a file read.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum InvocationInput {
    Direct(TransformInput),
    Selected { artifact: SelectedArtifact },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectedArtifact {
    revision_id: Uuid,
    expected_sha256: String,
}

async fn read_ledger(files: &BlobStore, permit: &LedgerPermit) -> Result<Vec<u8>, ApiError> {
    let file = permit.file();
    files
        .read(&file.sha256, file.byte_count)
        .await
        .map_err(|_| {
            openemployee_store::Error::Conflict("the selected ledger could not be verified").into()
        })
}

async fn record_ledger(
    store: &Store,
    files: &BlobStore,
    permit: LedgerPermit,
) -> Result<Value, ApiError> {
    store.recheck_ledger(&permit).await?;
    read_ledger(files, &permit).await?;
    let file = permit.file();
    let evidence = json!({"revision_id":file.id,"sha256":file.sha256});
    store.record_ledger(permit).await?;
    Ok(evidence)
}

pub async fn transform(
    State(store): State<Store>,
    Extension(placement): Extension<Artifacts>,
    Path(task): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<Invoke>,
) -> Result<Json<Value>, ApiError> {
    let human = actor(&store, &headers).await?;
    let permit = store.select_transform(&human, task, &request.name).await?;
    let module = permit.module();
    let expected = request.expected_role_digest.as_deref();
    if (expected.is_some() || !module.input.is_integer())
        && expected != Some(module.release.role_digest.as_str())
    {
        return Err(openemployee_store::Error::Conflict("confirm the current role digest").into());
    }
    let files = files(placement)?;
    let (input, selected) = match request.input {
        InvocationInput::Direct(input) => (input, None),
        InvocationInput::Selected { artifact } => {
            let permit = store
                .select_ledger(
                    &human,
                    task,
                    module,
                    artifact.revision_id,
                    &artifact.expected_sha256,
                )
                .await?;
            let data = read_ledger(&files, &permit).await?;
            let input = serde_json::from_slice::<TransformInput>(&data).map_err(|_| {
                ApiError::BadInput("Expected a JSON ledger of signed minor-unit amounts.")
            })?;
            (input, Some(permit))
        }
    };
    input
        .values_for(module.input)
        .map_err(|_| ApiError::BadInput("The input does not match the reviewed transform."))?;
    let bytes = files
        .read(&module.sha256, module.bytes)
        .await
        .map_err(|_| disabled())?;
    store.recheck_transform(&permit).await?;
    if let Some(ledger) = &selected {
        store.recheck_ledger(ledger).await?;
    }
    let kind = module.input;
    let value = tokio::task::spawn_blocking(move || -> anyhow::Result<i64> {
        Transform::new(&bytes)?
            .run(kind, &input)
            .context("bounded transform failed")
    })
    .await
    .map_err(|_| ApiError::BadInput("Module runner failed."))?
    .map_err(|_| {
        ApiError::BadInput("The calculation overflowed, trapped or exceeded its limits.")
    })?;
    let mut response = json!({"value":value,"sha256":module.sha256});
    if let Some(permit) = selected {
        response["artifact"] = record_ledger(&store, &files, permit).await?;
    } else {
        store.record_transform(permit).await?;
    }
    Ok(Json(response))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod ledger;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod lifecycle;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod requirements;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests {
    use super::*;

    #[test]
    fn ledger_rejects_intermediate_overflow_and_shares_one_fuel_allowance() {
        let compile = |body: &str| {
            let bytes = wat::parse_str(format!(
                r#"(module (func (export "transform") (param i64) (result i64) {body}))"#
            ))
            .unwrap();
            Transform::new(&bytes).unwrap()
        };
        let run = |module: &Transform, amounts_minor| {
            module.run(
                TransformKind::LedgerSumV1,
                &TransformInput::Ledger { amounts_minor },
            )
        };
        let identity = compile("local.get 0");
        assert_eq!(run(&identity, vec![i64::MAX, i64::MIN]).unwrap(), -1);
        assert!(run(&identity, vec![i64::MAX, 1, -1]).is_err());
        assert!(run(&identity, vec![i64::MIN, -1, 1]).is_err());
        assert_eq!(run(&identity, vec![3; 256]).unwrap(), 768);

        let expensive = compile(
            "(local i32) i32.const 1500 local.set 1
             (loop local.get 1 i32.const 1 i32.sub local.tee 1 br_if 0) local.get 0",
        );
        assert_eq!(run(&expensive, vec![3]).unwrap(), 3);
        assert!(run(&expensive, vec![3; 256]).is_err());
        assert_eq!(run(&expensive, vec![5]).unwrap(), 5);
    }

    #[test]
    fn rejects_start_functions_before_instantiation() {
        let bytes = wat::parse_str(
            r#"(module
                (func $init)
                (start $init)
                (func (export "transform") (param i64) (result i64) local.get 0))"#,
        )
        .unwrap();
        assert!(Transform::new(&bytes).is_err());
    }

    #[test]
    fn pure_transform_runs_and_host_imports_and_unbounded_loops_fail() {
        let pure=wat::parse_str("(module (func (export \"transform\") (param i64) (result i64) local.get 0 i64.const 2 i64.mul))").unwrap();
        let run = |bytes: &[u8], n| {
            Transform::new(bytes)
                .unwrap()
                .run(TransformKind::Integer, &TransformInput::Integer(n))
        };
        assert_eq!(run(&pure, 21).unwrap(), 42);
        let import=wat::parse_str("(module (import \"env\" \"ambient\" (func)) (func (export \"transform\") (param i64) (result i64) local.get 0))").unwrap();
        assert!(Transform::new(&import).is_err());
        let infinite=wat::parse_str("(module (func (export \"transform\") (param i64) (result i64) (loop br 0) unreachable))").unwrap();
        assert!(run(&infinite, 0).is_err());
        let large=wat::parse_str("(module (memory 1024) (func (export \"transform\") (param i64) (result i64) local.get 0))").unwrap();
        assert!(run(&large, 0).is_err());
    }

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn staged_module_needs_exact_review_and_revocation_blocks_invocation(pool: sqlx::PgPool) {
        use openemployee_domain::{RolePack, ToolModule, sha256};
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&fixture.admin_token).await.unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            format!("Bearer {}", fixture.admin_token).parse().unwrap(),
        );
        let root = std::env::temp_dir().join(format!("oe-module-fixture-{}", Uuid::new_v4()));
        let blobs = Artifacts(Some(Arc::new(BlobStore::open(&root).unwrap())));
        let bytes=wat::parse_str("(module (func (export \"transform\") (param i64) (result i64) local.get 0 i64.const 1 i64.add))").unwrap();
        let digest = sha256(&bytes);
        let mut role: RolePack =
            serde_json::from_str(include_str!("../../../fixtures/roles/billing.json")).unwrap();
        let original = role.digest();
        role.capabilities.push("compute.transform".into());
        role.tool_modules.push(ToolModule {
            name: "next".into(),
            sha256: digest.clone(),
            input: TransformKind::Integer,
            capabilities: vec!["compute.transform".into()],
        });
        let version = store.publish_role(&admin, role.clone()).await.unwrap();
        let seat = fixture.seats[0];
        let task = store
            .submit(&admin, seat, "Fixture transform", json!({}), "transform")
            .await
            .unwrap();
        let release = ModuleRelease {
            role: role.role.clone(),
            role_digest: version,
            name: "next".into(),
        };
        let (_, status) = stage(
            State(store.clone()),
            Extension(blobs.clone()),
            headers.clone(),
            Query(release.clone()),
            Bytes::from(bytes),
        )
        .await
        .ok()
        .unwrap();
        assert!(!status.approved);
        let run = || {
            transform(
                State(store.clone()),
                Extension(blobs.clone()),
                Path(task.id),
                headers.clone(),
                Json(Invoke {
                    name: "next".into(),
                    input: InvocationInput::Direct(TransformInput::Integer(4)),
                    expected_role_digest: None,
                }),
            )
        };
        assert!(run().await.is_err());
        let confirm = |expected_hash: String, expected| {
            approve(
                State(store.clone()),
                Extension(blobs.clone()),
                headers.clone(),
                Json(Approve {
                    release: release.clone(),
                    expected_sha256: expected_hash,
                    checks: vec![TransformCheck {
                        input: TransformInput::Integer(4),
                        expected,
                    }],
                }),
            )
        };
        assert!(confirm("0".repeat(64), 5).await.is_err());
        assert!(confirm(digest.clone(), 6).await.is_err());
        assert!(confirm(digest, 5).await.is_ok());
        let pin = |from| {
            store.pin_role(
                &admin,
                seat,
                openemployee_store::RolePin {
                    expected_digest: from,
                    digest: release.role_digest.clone(),
                },
            )
        };
        pin(original).await.unwrap();
        assert_eq!(run().await.ok().unwrap().0["value"], 5);

        // Seed only the legacy state that can no longer be created through
        // the API: an approved, pinned module with an empty binding.
        role.tool_modules[0].capabilities.clear();
        let legacy = store.publish_role(&admin, role).await.unwrap();
        sqlx::query("INSERT INTO tool_releases(role,role_digest,name,sha256,bytes,staged_by,approved_by,replay)
            SELECT role,$1,name,sha256,bytes,staged_by,approved_by,replay
            FROM tool_releases WHERE role=$2 AND role_digest=$3 AND name=$4")
            .bind(&legacy).bind(&release.role).bind(&release.role_digest).bind(&release.name)
            .execute(&pool).await.unwrap();
        let old = ModuleRelease {
            role_digest: legacy.clone(),
            ..release.clone()
        };
        assert!(matches!(
            store.staged_module(&admin, &old).await,
            Err(openemployee_store::Error::Conflict(_))
        ));
        assert!(matches!(
            store
                .pin_role(
                    &admin,
                    seat,
                    openemployee_store::RolePin {
                        expected_digest: release.role_digest.clone(),
                        digest: legacy.clone()
                    }
                )
                .await,
            Err(openemployee_store::Error::Conflict(_))
        ));
        sqlx::query("UPDATE seats SET role_digest=$1 WHERE id=$2")
            .bind(&legacy)
            .bind(seat)
            .execute(&pool)
            .await
            .unwrap();
        assert!(matches!(
            run().await,
            Err(ApiError::Store(openemployee_store::Error::Conflict(_)))
        ));
        pin(legacy).await.unwrap();
        assert_eq!(run().await.ok().unwrap().0["value"], 5);
        store.revoke_module(&admin, &release).await.unwrap();
        assert!(run().await.is_err());
        tokio::fs::remove_dir_all(root).await.unwrap();
    }
}
