//! Authenticate protected records within the exact database snapshot being copied.
use super::{Error, Keyring};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::HashSet;
use uuid::Uuid;

#[cfg(test)]
mod tests;

// Optional columns allow old installations to be backed up before migration.
// Keep this inventory beside the credential contexts, including extension data.
const SEALED: &[(&str, &str, &str, &str)] = &[
    ("model_profiles", "id", "secret", "model"),
    (
        "external_delivery",
        "id",
        "secret",
        "extension/artifact.email",
    ),
    (
        "slack_ingress",
        "connection_id",
        "signing_secret",
        "extension/slack.ingress",
    ),
    (
        "slack_app_setups",
        "id",
        "client_secret",
        "extension/slack.oauth",
    ),
    (
        "tracker_notifications",
        "connection_id",
        "signing_secret",
        "extension/tracker.notification",
    ),
    (
        "mail_sources",
        "id",
        "cursor_sealed",
        "extension/mail.cursor",
    ),
    (
        "knowledge_sources",
        "connection_id",
        "index_secret",
        "extension/knowledge.index",
    ),
    (
        "knowledge_identities",
        "id",
        "secret",
        "extension/knowledge.identity",
    ),
    (
        "knowledge_sync",
        "scan_id",
        "cursor_secret",
        "extension/knowledge.scan",
    ),
    (
        "knowledge_sources",
        "notice_subscription",
        "notice_secret",
        "extension/knowledge.notice",
    ),
    (
        "knowledge_oauth_apps",
        "registration",
        "client_secret",
        "extension/reader.client",
    ),
    (
        "knowledge_oauth_flows",
        "id",
        "verifier",
        "extension/reader.verifier",
    ),
    (
        "knowledge_oauth_flows",
        "id",
        "staged_access",
        "extension/reader.pending_access",
    ),
    (
        "knowledge_oauth_flows",
        "id",
        "staged_refresh",
        "extension/reader.pending_refresh",
    ),
    (
        "knowledge_oauth_grants",
        "identity_id",
        "refresh_secret",
        "extension/reader.refresh",
    ),
    (
        "task_delegations",
        "task_id",
        "report",
        "extension/knowledge.report",
    ),
    (
        "github_pull_watches",
        "id",
        "webhook_key",
        "extension/github.pull.watch",
    ),
    (
        "event_hooks",
        "id",
        "signing_seed",
        "extension/hook.signing",
    ),
    (
        "assistant_turns",
        "reservation_id",
        "ciphertext",
        "extension/assistant.turn",
    ),
    ("line_works_pending", "id", "sealed", "line-works-pending"),
    (
        "meeting_transcripts",
        "id",
        "ciphertext",
        "extension/meeting.transcript",
    ),
    (
        "meeting_moments",
        "id",
        "ciphertext",
        "extension/meeting.moment",
    ),
    (
        "oe_audit_destinations",
        "id",
        "secret",
        "extension/enterprise.audit",
    ),
    (
        "oe_oidc_settings",
        "id",
        "secret",
        "extension/enterprise.oidc",
    ),
];

impl Keyring {
    /// Verify in the caller's backup transaction. Return only the loaded
    /// key's digest so the copied file can be checked before publication.
    pub async fn verify_snapshot(
        db: &mut PgConnection,
        key: Option<&Self>,
    ) -> Result<Option<String>, Error> {
        let columns: HashSet<(String, String)> = sqlx::query_as(
            "SELECT table_name::text,column_name::text FROM information_schema.columns
             WHERE table_schema='public'",
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .collect();
        let has =
            |table: &str, field: &str| columns.contains(&(table.to_owned(), field.to_owned()));
        let mut sources = vec![];
        // All SQL identifiers and context names come from this module, never records.
        for &(table, id, field, scope) in SEALED {
            if has(table, field) {
                let erased = if table == "knowledge_identities" {
                    // A failed refresh erases the expired token without revoking the identity.
                    " AND (octet_length(secret)>0 OR (revoked_at IS NULL AND expires_at>statement_timestamp()))"
                } else {
                    ""
                };
                sources.push(format!(
                    "SELECT {id},{field},'{scope}'::text FROM public.{table} WHERE {field} IS NOT NULL{erased}"
                ));
            }
        }
        // Some dedicated receivers use different contexts from ordinary connectors.
        // Check their registration rows, since a provider name alone is not a binding.
        let mut contexts = vec![];
        for (table, scope) in [
            ("webex_ingress", "'webex-bot'"),
            ("zoom_chat_ingress", "'zoom-chat-webhook'"),
            ("line_works_ingress", "'line-works-receiver'"),
            ("mattermost_ingress", "'mattermost/' || digest"),
        ] {
            if has(table, "connection_id") {
                contexts.push(format!(
                    "(SELECT {scope} FROM public.{table} WHERE connection_id=c.id)"
                ));
            }
        }
        contexts.push("'connector'".to_owned());
        sources.push(format!(
            "SELECT id,secret,coalesce({}) FROM public.connections c WHERE secret IS NOT NULL",
            contexts.join(",")
        ));

        // A single sampled row could hide mixed keys. Bound the amount of
        // ciphertext in memory even with an extensive assistant history.
        let sql = format!(
            "DECLARE oe_snapshot_keys NO SCROLL CURSOR FOR {}",
            sources.join(" UNION ALL ")
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *db)
            .await?;
        loop {
            let rows: Vec<(Uuid, Vec<u8>, String)> =
                sqlx::query_as("FETCH 128 FROM oe_snapshot_keys")
                    .fetch_all(&mut *db)
                    .await?;
            if rows.is_empty() {
                break;
            }
            let key = key.ok_or(Error::Conflict("include the operator-held credential key"))?;
            for (id, bytes, scope) in rows {
                key.open(&scope, id, &bytes).map_err(|_| {
                    Error::Conflict("operator key does not authenticate backup data")
                })?;
            }
        }
        sqlx::query("CLOSE oe_snapshot_keys").execute(db).await?;
        Ok(key.map(|ring| hex::encode(Sha256::digest(ring.0.as_ref()))))
    }
}
