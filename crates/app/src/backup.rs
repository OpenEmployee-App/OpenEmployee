use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, ensure};
use openemployee_store::{Keyring, Store};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection};
use url::Url;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    database: String,
    objects: BTreeMap<String, i64>,
    credential_key: Option<String>,
}

struct ConnectionArgs {
    uri: Url,
    password: Option<String>,
}

impl ConnectionArgs {
    fn parse(input: &str) -> anyhow::Result<Self> {
        let mut uri = Url::parse(input).map_err(|_| anyhow::anyhow!("invalid PostgreSQL URL"))?;
        ensure!(
            matches!(uri.scheme(), "postgres" | "postgresql") && uri.host().is_some(),
            "backup requires a PostgreSQL URL with a host"
        );
        ensure!(
            uri.query_pairs().all(|(key, _)| matches!(
                key.as_ref(),
                "sslmode"
                    | "sslrootcert"
                    | "sslcert"
                    | "sslkey"
                    | "application_name"
                    | "connect_timeout"
            )),
            "backup URL contains unsupported connection parameters"
        );
        let password = uri
            .password()
            .map(|value| {
                percent_encoding::percent_decode_str(value)
                    .decode_utf8()
                    .map(|v| v.into_owned())
            })
            .transpose()?;
        uri.set_password(None)
            .map_err(|_| anyhow::anyhow!("invalid PostgreSQL URL"))?;
        Ok(Self { uri, password })
    }

    fn command(&self, utility: &str) -> Command {
        let mut command = Command::new(utility);
        command
            .arg("--no-password")
            .arg("--dbname")
            .arg(self.uri.as_str());
        command.stderr(Stdio::null());
        if let Some(value) = &self.password {
            command.env("PGPASSWORD", value);
        }
        command
    }
}

fn new_private_dir(path: &Path) -> anyhow::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

fn new_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

fn copy(src: &Path, dst: &Path) -> anyhow::Result<()> {
    let mut file = new_file(dst)?;
    std::io::copy(&mut File::open(src)?, &mut file)?;
    file.sync_all()?;
    Ok(())
}

fn hash(path: &Path) -> anyhow::Result<String> {
    ensure!(
        path.symlink_metadata()?.is_file(),
        "snapshot entry is not a regular file"
    );
    let mut file = File::open(path)?;
    let mut sha = Sha256::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        sha.update(&chunk[..n]);
    }
    Ok(hex::encode(sha.finalize()))
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

async fn object_inventory(db: &mut PgConnection) -> anyhow::Result<BTreeMap<String, i64>> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT sha256,byte_count FROM artifact_revisions UNION SELECT sha256,bytes FROM tool_releases",
    )
    .fetch_all(db)
    .await?;
    let mut objects = BTreeMap::new();
    for (digest, size) in rows {
        ensure!(valid_digest(&digest), "invalid artifact digest in database");
        // UNION deduplicates identical references, but not conflicting sizes.
        ensure!(
            objects.insert(digest, size).is_none(),
            "conflicting byte counts for a stored object"
        );
    }
    Ok(objects)
}

fn verify_objects(root: &Path, objects: &BTreeMap<String, i64>) -> anyhow::Result<()> {
    for (digest, size) in objects {
        ensure!(valid_digest(digest), "invalid artifact digest in backup");
        let object = root.join(digest);
        ensure!(
            hash(&object)? == *digest && object.metadata()?.len() == u64::try_from(*size)?,
            "snapshot artifact verification failed"
        );
    }
    Ok(())
}

pub async fn backup(
    url: &str,
    directory: PathBuf,
    artifacts: Option<PathBuf>,
    credential: Option<PathBuf>,
) -> anyhow::Result<()> {
    let args = ConnectionArgs::parse(url)?;
    let mut db = PgConnection::connect(url).await?;
    sqlx::query("BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut db)
        .await?;
    let ticket: String = sqlx::query_scalar("SELECT pg_export_snapshot()")
        .fetch_one(&mut db)
        .await?;
    Store::check_restored(&mut db).await?;
    let objects = object_inventory(&mut db).await?;
    let key = credential.as_deref().map(Keyring::load).transpose()?;
    let verified_key = Keyring::verify_snapshot(&mut db, key.as_ref()).await?;
    drop(key);
    ensure!(
        objects.is_empty() || artifacts.is_some(),
        "include the artifact store in the backup"
    );
    new_private_dir(&directory)?;
    let dump = directory.join("database.dump");
    let outfile = new_file(&dump)?;
    let success = tokio::task::spawn_blocking(move || {
        args.command("pg_dump")
            .arg("--format=custom")
            .arg("--exclude-table-data=public.knowledge_pending_personal_reads")
            .arg("--exclude-table-data=public.diagnostic_windows")
            .arg("--exclude-table-data=public.run_diagnostics")
            .arg("--no-owner")
            .arg("--no-privileges")
            .arg("--snapshot")
            .arg(ticket)
            .stdin(Stdio::null())
            .stdout(Stdio::from(outfile))
            .status()
    })
    .await??;
    ensure!(
        success.success(),
        "pg_dump failed; the directory does not contain a completed backup"
    );
    sqlx::query("COMMIT").execute(&mut db).await?;
    let objects_dir = directory.join("objects");
    new_private_dir(&objects_dir)?;
    if let Some(root) = artifacts {
        for (digest, size) in &objects {
            let dst = objects_dir.join(digest);
            copy(&root.join(digest), &dst)?;
            ensure!(
                hash(&dst)? == *digest && dst.metadata()?.len() == *size as u64,
                "artifact content changed or is incomplete"
            );
        }
    }
    let credential_key = if let Some(key) = credential {
        let saved = directory.join("credential-key");
        copy(&key, &saved)?;
        let copied = hash(&saved)?;
        ensure!(
            Some(&copied) == verified_key.as_ref(),
            "credential key changed during backup"
        );
        Some(copied)
    } else {
        None
    };
    File::open(&dump)?.sync_all()?;
    File::open(&objects_dir)?.sync_all()?;
    let manifest = Snapshot {
        version: 1,
        database: hash(&dump)?,
        objects,
        credential_key,
    };
    let pending = directory.join(".manifest.tmp");
    let mut file = new_file(&pending)?;
    file.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
    file.sync_all()?;
    fs::rename(pending, directory.join("manifest.json"))?;
    File::open(&directory)?.sync_all()?;
    Ok(())
}

pub async fn restore(
    url: &str,
    directory: PathBuf,
    artifacts: Option<PathBuf>,
    credential: Option<PathBuf>,
) -> anyhow::Result<()> {
    let args = ConnectionArgs::parse(url)?;
    ensure!(
        directory.metadata()?.permissions().mode() & 0o077 == 0,
        "snapshot directory must be private"
    );
    let manifest_file = File::open(directory.join("manifest.json"))?;
    ensure!(
        manifest_file.metadata()?.len() <= 32 * 1024 * 1024,
        "snapshot manifest is too large"
    );
    let manifest: Snapshot = serde_json::from_reader(manifest_file)?;
    let dump = directory.join("database.dump");
    ensure!(
        manifest.version == 1 && hash(&dump)? == manifest.database,
        "snapshot database verification failed"
    );
    let src_objects = directory.join("objects");
    verify_objects(&src_objects, &manifest.objects)?;
    let src_key = directory.join("credential-key");
    if let Some(digest) = &manifest.credential_key {
        ensure!(
            hash(&src_key)? == *digest,
            "snapshot credential key verification failed"
        );
        Keyring::load(&src_key)?;
    }
    ensure!(
        manifest.credential_key.is_none() || credential.is_some(),
        "choose a new path for the restored credential key"
    );
    ensure!(
        manifest.objects.is_empty() || artifacts.is_some(),
        "choose a new directory for the restored artifacts"
    );

    let mut db = PgConnection::connect(url).await?;
    let locked: bool = sqlx::query_scalar(
        "SELECT pg_try_advisory_lock(hashtextextended('openemployee:restore',0))",
    )
    .fetch_one(&mut db)
    .await?;
    ensure!(locked, "another restore is running");
    Store::check_restored(&mut db).await?;
    let clean: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n
        ON n.oid=c.relnamespace WHERE n.nspname='public')",
    )
    .fetch_one(&mut db)
    .await?;
    ensure!(clean, "restore requires a fresh empty target database");

    if let Some(dest) = artifacts.as_deref() {
        new_private_dir(dest)?;
        for hash in manifest.objects.keys() {
            copy(&src_objects.join(hash), &dest.join(hash))?;
        }
        File::open(dest)?.sync_all()?;
    }
    if let (Some(dst), Some(digest)) = (credential.as_deref(), manifest.credential_key.as_deref()) {
        copy(&src_key, dst)?;
        ensure!(
            hash(dst)? == digest,
            "credential key changed during restore"
        );
    }
    let infile = File::open(&dump)?;
    // A session lock alone disappears on a crash. Persist this outside the
    // pg_restore transaction, before a single imported row can be committed.
    sqlx::query("CREATE SCHEMA openemployee_restore_incomplete")
        .execute(&mut db)
        .await?;
    let success = tokio::task::spawn_blocking(move || {
        args.command("pg_restore")
            .args([
                "--no-owner",
                "--no-privileges",
                "--exit-on-error",
                "--single-transaction",
            ])
            .stdin(Stdio::from(infile))
            .stdout(Stdio::null())
            .status()
    })
    .await??;
    ensure!(
        success.success(),
        "pg_restore failed; use a fresh empty target for the next attempt"
    );
    openemployee_store::MIGRATOR
        .run(&mut db)
        .await
        .context("upgrade restored schema")?;
    pause_restored(&mut db).await?;
    finish_restore(
        &mut db,
        &manifest,
        artifacts.as_deref(),
        credential.as_deref(),
    )
    .await
}

async fn finish_restore(
    db: &mut PgConnection,
    manifest: &Snapshot,
    artifacts: Option<&Path>,
    credential: Option<&Path>,
) -> anyhow::Result<()> {
    // A partial manifest can omit a file and its digest together. Check the
    // actual destination against the imported rows before clearing the fence.
    ensure!(
        object_inventory(db).await? == manifest.objects,
        "restored object inventory does not match the backup manifest"
    );
    if !manifest.objects.is_empty() {
        verify_objects(
            artifacts.context("missing restored object store")?,
            &manifest.objects,
        )
        .context("verify restored artifacts and tool modules")?;
    }
    let restored_key = if manifest.credential_key.is_some() {
        Some(Keyring::load(
            credential.context("missing restored credential key")?,
        )?)
    } else {
        None
    };
    // Older backups hashed the supplied key without checking its assignment.
    // Commit the restore fences before checking retained credentials so even a
    // wrong-key failure cannot leave the new company live.
    let mut tx = db.begin().await?;
    let verified = Keyring::verify_snapshot(&mut tx, restored_key.as_ref())
        .await
        .context(
            "restored work is paused; verify the original operator key and use a fresh target",
        )?;
    ensure!(
        verified == manifest.credential_key,
        "restored credential key mismatch"
    );
    sqlx::query("DROP SCHEMA openemployee_restore_incomplete")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn pause_restored(db: &mut PgConnection) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    // A restored backup must not reinstate a choice withdrawn after export.
    openemployee_store::activity::reset_on_restore(&mut tx).await?;
    // Legacy snapshots include temporary copies and may predate a stop.
    // Clear both before recovery emits events. Keep history and audit intact.
    sqlx::query("TRUNCATE public.run_diagnostics, public.diagnostic_windows")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(
        "DELETE FROM slack_install_challenges;
         UPDATE slack_app_setups SET state='uncertain',changed_at=clock_timestamp()
           WHERE state='creating';",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE event_hooks SET state='paused',activated_by=NULL,revision=revision+1,
        reason='restore',changed_at=clock_timestamp() WHERE state<>'revoked'",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE knowledge_term_rules SET ended_at=clock_timestamp(),outcome='restored'
        WHERE ended_at IS NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE knowledge_corrections SET expires_at=least(expires_at,clock_timestamp())
        WHERE state='pending'",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE team_round_schedules SET state='paused',reason='restore',revision=revision+1 WHERE state='active'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE research_standbys SET result='restored',ended_at=clock_timestamp() WHERE ended_at IS NULL")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(
        "UPDATE swarm_runs SET status='paused' WHERE status IN ('queued','running');
         UPDATE swarm_children SET state='paused',lease_token=gen_random_uuid()
         WHERE state IN ('running','queued');",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE seats SET paused=true")
        .execute(&mut *tx)
        .await?;
    // A restored snapshot cannot prove that a release or reviewer still
    // has authority. Preserve the exact requirement for explicit re-review.
    sqlx::query(
        "UPDATE task_transform_requirements SET restore_hold=true WHERE superseded_at IS NULL",
    )
    .execute(&mut *tx)
    .await?;
    // Keep committed intake receipts, permanent item identities and retry
    // deadlines. Neither an old preview nor a poll begun before the backup
    // can establish the current owner on a restored deployment.
    sqlx::raw_sql(
        "DELETE FROM issue_import_reviews WHERE task_id IS NULL;
         UPDATE tracker_links SET synced_at=NULL,revision=revision+1;",
    )
    .execute(&mut *tx)
    .await?;
    // A snapshot may predate a departure, group removal, or provider reply.
    // Keep task ownership and unsettled effects; re-authorize before acting.
    sqlx::raw_sql(
        "DELETE FROM browser_sign_in_providers;
         UPDATE browser_handoffs SET human_session=NULL,fill_nonce=NULL,
         updated_at=clock_timestamp(),state=CASE WHEN submitted_at IS NULL THEN 'revoked'
         ELSE 'reconciliation' END WHERE state IN ('pending','human_active');
         UPDATE tasks SET state='needs_reconciliation',wake_on=NULL
         WHERE state='waiting' AND id IN (SELECT task_id FROM browser_handoffs WHERE state='reconciliation');"
    ).execute(&mut *tx).await?;
    sqlx::raw_sql(
        "UPDATE meeting_visits SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL AND ended_at IS NULL;
         DELETE FROM meeting_transcripts;
         UPDATE meeting_retention SET withdrawn_at=clock_timestamp() WHERE withdrawn_at IS NULL;
         UPDATE approvals a SET expires_at=least(a.expires_at,clock_timestamp())
         FROM proposals p WHERE p.id=a.proposal_id AND p.state IN ('proposed','dispatching');
         UPDATE managed_request_authorities SET expires_at=least(expires_at,clock_timestamp());
         UPDATE peer_delegations SET expires_at=least(expires_at,statement_timestamp())
             WHERE revoked_at IS NULL AND verified_at IS NULL;
         UPDATE local_employee_accounts SET revision=gen_random_uuid() WHERE closed_at IS NULL;
         UPDATE principals SET identity_revision=gen_random_uuid() WHERE kind IN ('employee','admin');
         UPDATE local_groups SET revision=revision+1;
         UPDATE local_roles SET revision=revision+1;
         UPDATE task_reply_routes SET withdrawn_at=clock_timestamp() WHERE withdrawn_at IS NULL;
         UPDATE slack_deliveries SET state=CASE WHEN state='sending' THEN 'uncertain' ELSE 'blocked' END,
             token=NULL,lease_until=NULL WHERE state IN ('queued','reserved','sending');
         UPDATE teams_deliveries SET state=CASE WHEN state='sending' THEN 'uncertain' ELSE 'blocked' END,
             token=NULL,lease_until=NULL WHERE state IN ('queued','reserved','sending');"
    ).execute(&mut *tx).await?;
    sqlx::query("UPDATE chat_cards SET state='withdrawn' WHERE state IN ('offered','accepted')")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE document_reviews SET revoked_at=clock_timestamp(),report=NULL,question='' WHERE revoked_at IS NULL")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(
        "DELETE FROM local_passkey_challenges;
         DELETE FROM local_passkey_recovery;
         DELETE FROM local_passkey_invitations;
         UPDATE local_passkey_accounts SET revision=revision+1,suspended=true;",
    )
    .execute(&mut *tx)
    .await?;
    // A backup can predate withdrawal of a recipient or a mail relay.
    // Preserve the published revision and history, never a live invitation.
    sqlx::raw_sql(
        "DELETE FROM external_delivery;
         UPDATE artifact_links SET revoked_at=coalesce(revoked_at,clock_timestamp()),
             code_hash=NULL,code_expires_at=NULL
         WHERE revoked_at IS NULL OR code_hash IS NOT NULL OR code_expires_at IS NOT NULL;",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE gateway_keys SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(
        "DELETE FROM assistant_threads WHERE expires_at<=statement_timestamp();
         DELETE FROM assistant_turns WHERE ciphertext IS NULL;",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE knowledge_collections SET paused=true,generation=generation+1 WHERE origin<>'published'")
        .execute(&mut *tx).await?;
    sqlx::query("DELETE FROM knowledge_object_rights")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_pending_personal_reads")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_oauth_flows")
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM knowledge_challenges")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE knowledge_delegations SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE task_delegations SET report=NULL,source_revision=NULL,expires_at=least(expires_at,clock_timestamp())")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE knowledge_sources SET notice_secret=NULL,notice_subscription=NULL,
        notice_source=NULL,notice_last_at=NULL,notice_revision=notice_revision+1 WHERE notice_subscription IS NOT NULL")
        .execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE knowledge_sync SET lease_id=NULL,lease_until=NULL,
        failed_at=NULL,failed_object_id=NULL,
        state=CASE WHEN state='throttled' THEN state ELSE 'restore' END",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE knowledge_identities SET revoked_at=clock_timestamp(),secret=''::bytea WHERE revoked_at IS NULL")
        .execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE knowledge_publishers SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE leases SET expires_at=clock_timestamp()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE mattermost_direct_routes SET lease_id=NULL,lease_until=NULL,failure='restore',revision=revision+1")
        .execute(&mut *tx).await?;
    // A paused seat can still receive requests. Keep the app registrations
    // but require the administrator to verify current people and destinations.
    // Mattermost has its own reviewed restart; push receivers need fresh links.
    sqlx::raw_sql(
        "UPDATE line_works_pending SET lease=NULL,sealed=NULL,status='restored' WHERE status='pending';
         DELETE FROM line_works_direct_routes;
         DELETE FROM google_chat_direct_routes;
         DELETE FROM webex_direct_routes;
         DELETE FROM zoom_chat_direct_routes;
         DELETE FROM discord_command_routes;
         DELETE FROM matrix_command_routes;
         DELETE FROM rocket_chat_routes;
         DELETE FROM cliq_command_routes;
         DELETE FROM slack_intake_routes;
         DELETE FROM slack_actor_links;
         DELETE FROM teams_intake_routes;
         DELETE FROM teams_result_routes;
         DELETE FROM teams_actor_links;",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE mail_sources SET lease=NULL,lease_until=NULL,paused=true,last_failure='restore'",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE github_pull_watches SET webhook_key=NULL,revision=revision+1,state='paused'
         WHERE state='active'",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE github_pull_reviews SET generation=generation+1,lease=NULL,lease_until=NULL,
         state='unavailable',reason='restore',evidence=NULL,next_check_at=NULL
         WHERE watch_id IN (SELECT id FROM github_pull_watches WHERE state='paused')",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE workspace_leases SET closed_at=clock_timestamp() WHERE closed_at IS NULL")
        .execute(&mut *tx)
        .await?;
    // A database backup does not include the simulator's disks. Never stop,
    // reuse or dispose a source disk from the restored installation.
    sqlx::query(
        "UPDATE workspace_archive_disposals SET state='restored',finished_at=clock_timestamp()
        WHERE state='pending'",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE workspaces w SET simulation_disk=gen_random_uuid(),archive_id=NULL,
        generation=generation+1,state='off',retry_after=NULL,idle_since=NULL,last_error=NULL
        FROM workspace_hosts h WHERE w.host=h.name AND h.provider='simulated'",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE excel_jobs SET state=CASE WHEN state='running' THEN 'unconfirmed' ELSE 'fenced' END WHERE state IN ('running','queued')")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE workspace_browser_jobs SET state='held',page=NULL WHERE state IN ('queued','matched')")
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE workspace_code_jobs SET state=CASE WHEN state='running' THEN 'uncertain' ELSE 'fenced' END
        WHERE state IN ('running','queued')")
        .execute(&mut *tx)
        .await?;
    for (table, clear) in [
        // Rotating the identities blocks access, but leaving a stale
        // invitation open would still reserve its slot and block reissue.
        (
            "public.oe_interview_invitations",
            "UPDATE public.oe_interview_invitations SET revoked_at=clock_timestamp()
             WHERE revoked_at IS NULL",
        ),
        (
            "public.oe_interview_question_grants",
            "UPDATE public.oe_interview_question_grants SET revoked_at=clock_timestamp()
             WHERE revoked_at IS NULL",
        ),
        (
            "public.oe_role_release_grants",
            "UPDATE public.oe_role_release_grants g SET withdrawn_at=clock_timestamp()
             FROM public.oe_role_rollouts r WHERE g.rollout_id=r.id AND r.applied_at IS NULL
             AND g.withdrawn_at IS NULL",
        ),
        (
            "public.oe_audit_retention",
            "UPDATE public.oe_audit_retention SET review_required=true,revision=revision+1,stream_epoch=gen_random_uuid() WHERE singleton",
        ),
        (
            "public.oe_supervision_schedules",
            "UPDATE public.oe_supervision_schedules SET enabled=false,revision=revision+1",
        ),
        // Reuse the provisioning actor for audit continuity. An empty
        // digest cannot match a SHA-256 credential supplied to the API.
        (
            "public.oe_scim_client",
            "UPDATE public.oe_scim_client SET token_hash=''",
        ),
        (
            "public.oe_oidc_challenges",
            "DELETE FROM public.oe_oidc_challenges",
        ),
        (
            "public.oe_oidc_handoffs",
            "DELETE FROM public.oe_oidc_handoffs",
        ),
        (
            "public.oe_saml_challenges",
            "DELETE FROM public.oe_saml_challenges",
        ),
        (
            "public.oe_saml_handoffs",
            "DELETE FROM public.oe_saml_handoffs",
        ),
    ] {
        let present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&mut *tx)
            .await?;
        if present {
            sqlx::query(clear).execute(&mut *tx).await?;
        }
    }
    // A restored directory must reject changes reviewed before the backup,
    // even after the operator rotates its credential. Legacy installations
    // add these columns with fresh values when their directory first opens.
    for (table, refresh) in [
        (
            "public.oe_scim_users",
            "UPDATE public.oe_scim_users SET version=gen_random_uuid()",
        ),
        (
            "public.oe_scim_groups",
            "UPDATE public.oe_scim_groups SET version=gen_random_uuid()",
        ),
    ] {
        let versioned: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_attribute
             WHERE attrelid=to_regclass($1) AND attname='version' AND NOT attisdropped)",
        )
        .bind(table)
        .fetch_one(&mut *tx)
        .await?;
        if versioned {
            sqlx::query(refresh).execute(&mut *tx).await?;
        }
    }
    tx.commit().await?;
    while Store::sweep_expired_on(db)
        .await
        .context("fence the restored task leases")?
        > 0
    {}
    Ok(())
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests;
