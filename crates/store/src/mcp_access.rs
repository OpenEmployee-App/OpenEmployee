//! Enable approved MCP scopes on one employee. The server definition and
//! the team's binding templates remain independent of the employee's grants.
use crate::{
    Error, Human, Store, live, releases,
    work::{Tx, current_human, log},
};
use chrono::{DateTime, Utc};
use openemployee_domain::{
    Grant, RolePack, canonical_json, controls::CompanyControls, integrations::Operation, sha256,
    valid_id, valid_resource,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub after: Option<Uuid>,
    pub limit: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub connection_id: Uuid,
    pub name: String,
    pub expected_revision: String,
    pub enabled_bindings: Vec<Uuid>,
}

#[derive(Serialize)]
pub struct Page {
    pub items: Vec<Tool>,
    pub next_after: Option<Uuid>,
}

#[derive(Serialize)]
pub struct Tool {
    pub connection_id: Uuid,
    pub label: String,
    pub name: String,
    pub revision: String,
    pub require_release_signoff: bool,
    pub bindings: Vec<Scope>,
}

#[derive(Serialize)]
pub struct Scope {
    pub id: Uuid,
    pub capability: String,
    pub resource: String,
    pub include_children: bool,
    pub require_review: bool,
    pub expires_at: Option<DateTime<Utc>>,
    pub restricted_arguments: Vec<String>,
    pub enabled: bool,
    pub can_enable: bool,
    #[serde(skip)]
    source: Binding,
}

#[derive(FromRow)]
struct Employee {
    id: Uuid,
    team_id: Uuid,
    control_revision: i64,
    role: String,
    role_digest: String,
    pack: Json<RolePack>,
    mode: String,
}

#[derive(FromRow)]
struct Binding {
    id: Uuid,
    connection_id: Uuid,
    label: String,
    capability: String,
    grant_spec: Json<Grant>,
    definition: Json<Operation>,
    grant_id: Option<Uuid>,
}

const STALE: Error = Error::Conflict("MCP access changed. Refresh the employee and review again.");

async fn employee(
    tx: &mut Tx<'_>,
    who: &Human,
    seat: Uuid,
    edit: bool,
) -> Result<(Employee, bool), Error> {
    let admin = current_human(tx, who).await? == "admin";
    let lock = if edit {
        "FOR UPDATE OF s"
    } else {
        "FOR SHARE OF s"
    };
    let row: Employee = sqlx::QueryBuilder::new(
        "SELECT s.id,s.team_id,s.control_revision,s.role,s.role_digest,r.pack,s.mode
         FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
         WHERE s.mode<>'replay' AND s.id=",
    )
    .push_bind(seat)
    .push(" AND (")
    .push_bind(admin)
    .push(" OR EXISTS (SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=")
    .push_bind(who.id())
    .push(" AND m.role='owner' FOR SHARE OF m)) ")
    .push(lock)
    .build_query_as()
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    // Read the principal after the seat lock: a concurrent retirement may
    // have completed while this transaction waited.
    if sqlx::query(
        "SELECT 1 FROM principals p JOIN seats s ON s.principal_id=p.id
        WHERE s.id=$1 AND p.enabled AND p.kind='agent' FOR SHARE OF p",
    )
    .bind(seat)
    .fetch_optional(&mut **tx)
    .await?
    .is_none()
    {
        return Err(Error::NotFound);
    }
    if row.pack.role != row.role
        || row.pack.digest() != row.role_digest
        || row.pack.validate().is_err()
    {
        return Err(STALE);
    }
    Ok((row, admin))
}

impl Employee {
    async fn page(
        &self,
        tx: &mut Tx<'_>,
        rules: &CompanyControls,
        query: Query,
    ) -> Result<Page, Error> {
        let limit = query.limit.unwrap_or(5).clamp(1, 20) as usize;
        let allowed: Vec<_> = self
            .pack
            .capabilities
            .iter()
            .map(String::as_str)
            .filter(|cap| rules.allows_effect(cap))
            .collect();
        let denied: Vec<_> = rules
            .deny_model_sources
            .iter()
            .map(String::as_str)
            .collect();
        let mut after = query.after;
        let mut items = Vec::new();
        let mut visible = 0;
        let mut last = None;
        loop {
            // Hide denied templates before paging, but retain assignments
            // so an owner can still remove blocked access.
            let servers: Vec<Uuid> = sqlx::query_scalar(
                "SELECT c.id FROM connections c
                 WHERE c.enabled AND c.provider='mcp'
                   AND (c.team_id IS NULL OR c.team_id=$1)
                   AND ($2::uuid IS NULL OR c.id>$2)
                   AND EXISTS (
                       SELECT 1 FROM eligible_bindings b
                       WHERE b.connection_id=c.id AND b.team_id=$1 AND b.enabled
                         AND (b.grant_spec->>'expires_at' IS NULL OR
                              (b.grant_spec->>'expires_at')::timestamptz>clock_timestamp())
                         AND ((b.capability=ANY($3)
                               AND ('connection.' || replace(c.id::text,'-','')) <> ALL($4))
                              OR EXISTS (SELECT 1 FROM grants g
                                         WHERE g.seat_id=$5 AND g.binding_id=b.id
                                           AND g.revoked_at IS NULL)))
                 ORDER BY c.id LIMIT $6",
            )
            .bind(self.team_id)
            .bind(after)
            .bind(&allowed)
            .bind(&denied)
            .bind(self.id)
            .bind(limit as i64 + 1)
            .fetch_all(&mut **tx)
            .await?;

            // A server can disappear during operation and scope validation.
            // Emit a cursor only when another visible server actually exists.
            for tool in self.tools(tx, rules, &servers).await? {
                if last != Some(tool.connection_id) {
                    if visible == limit {
                        return Ok(Page {
                            items,
                            next_after: last,
                        });
                    }
                    visible += 1;
                    last = Some(tool.connection_id);
                }
                items.push(tool);
            }
            if servers.len() <= limit {
                return Ok(Page {
                    items,
                    next_after: None,
                });
            }
            after = servers.last().copied();
        }
    }

    // Page by server, never through a tool's scopes. Two capabilities on
    // one server can be aliases for the very same MCP tool.
    async fn tools(
        &self,
        tx: &mut Tx<'_>,
        rules: &CompanyControls,
        servers: &[Uuid],
    ) -> Result<Vec<Tool>, Error> {
        let rows: Vec<Binding> = sqlx::query_as(
            "SELECT b.id,c.id connection_id,c.label,b.capability,b.grant_spec,o.definition,g.id grant_id
             FROM eligible_bindings b JOIN connections c ON c.id=b.connection_id
             JOIN operations o ON o.connection_id=c.id AND o.capability=b.capability
             LEFT JOIN grants g ON g.binding_id=b.id AND g.seat_id=$1 AND g.revoked_at IS NULL
             WHERE b.team_id=$2 AND (c.team_id IS NULL OR c.team_id=$2)
               AND c.id=ANY($3) AND c.provider='mcp' AND c.enabled AND b.enabled
               AND (g.id IS NOT NULL OR b.capability=ANY($4))
               AND b.grant_spec->>'connection'=c.id::text AND b.grant_spec->>'capability'=b.capability
               AND (g.id IS NULL OR g.grant_spec=b.grant_spec)
             ORDER BY c.id,b.id FOR SHARE OF b,c,o")
            .bind(self.id).bind(self.team_id).bind(servers).bind(&self.pack.capabilities)
            .fetch_all(&mut **tx).await?;
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await?;
        let mut tools = BTreeMap::<(Uuid, String), Tool>::new();
        for row in rows {
            let g = &row.grant_spec.0;
            let op = &row.definition.0;
            let Some(mcp) = &op.mcp else { continue };
            if g.expires_at.is_some_and(|end| end <= now)
                || !valid_resource(&g.resource)
                || op.capability != row.capability
                || op.validate().is_err()
                || !live::valid_provider_grant("mcp", g)
                || Store::validate_binding("mcp", op, g).is_err()
            {
                continue;
            }
            let can_enable = self.pack.capabilities.contains(&row.capability)
                && rules.allows_effect(&row.capability)
                && rules.allows_source(&format!("connection.{}", row.connection_id.simple()));
            if !can_enable && row.grant_id.is_none() {
                continue;
            }
            let entry = tools
                .entry((row.connection_id, mcp.name.clone()))
                .or_insert_with(|| Tool {
                    connection_id: row.connection_id,
                    label: row.label.clone(),
                    name: mcp.name.clone(),
                    revision: String::new(),
                    require_release_signoff: rules.require_release_signoff,
                    bindings: vec![],
                });
            entry.bindings.push(Scope {
                id: row.id,
                capability: row.capability.clone(),
                resource: g.resource.clone(),
                include_children: g.include_children,
                expires_at: g.expires_at,
                enabled: row.grant_id.is_some(),
                restricted_arguments: g.arguments.keys().cloned().collect(),
                require_review: self.mode == "supervised"
                    || g.require_review
                    || rules.require_review.contains(&g.capability),
                can_enable,
                source: row,
            });
        }
        for tool in tools.values_mut() {
            let pinned: Vec<_> = tool
                .bindings
                .iter()
                .map(|b| {
                    (
                        b.id,
                        b.source.grant_id,
                        &b.source.grant_spec.0,
                        &b.source.definition.0,
                    )
                })
                .collect();
            tool.revision = sha256(&canonical_json(&json!([
                "seat-mcp.v1",
                self.id,
                self.team_id,
                self.control_revision,
                self.role_digest,
                tool.connection_id,
                tool.label,
                tool.name,
                rules,
                pinned
            ])));
        }
        Ok(tools.into_values().collect())
    }
}

impl Store {
    pub async fn mcp_tools(&self, who: &Human, seat: Uuid, query: Query) -> Result<Page, Error> {
        let mut tx = self.pool.begin().await?;
        let (employee, admin) = employee(&mut tx, who, seat, false).await?;
        let rules = live::controls(&mut tx).await?;
        let page = employee.page(&mut tx, &rules, query).await?;
        if admin {
            let bindings: Vec<_> = page
                .items
                .iter()
                .flat_map(|t| t.bindings.iter().map(|b| b.id))
                .collect();
            log(
                &mut tx,
                who.id(),
                None,
                "admin.mcp_tools_inspected",
                json!({"seat_id":seat,"bindings":bindings}),
            )
            .await?;
        }
        current_human(&mut tx, who).await?;
        tx.commit().await?;
        Ok(page)
    }

    pub async fn set_mcp_tools(
        &self,
        who: &Human,
        seat: Uuid,
        change: Change,
    ) -> Result<(), Error> {
        let selected: BTreeSet<_> = change.enabled_bindings.iter().copied().collect();
        if selected.len() != change.enabled_bindings.len()
            || selected.len() > 128
            || !valid_id(&change.name)
            || change.expected_revision.len() != 64
            || !change
                .expected_revision
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(Error::Invalid("MCP tool selection"));
        }
        let mut tx = self
            .pool
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let (employee, _) = employee(&mut tx, who, seat, true).await?;
        let rules = live::controls(&mut tx).await?;
        let tool = employee
            .tools(&mut tx, &rules, &[change.connection_id])
            .await?
            .into_iter()
            .find(|t| t.name == change.name)
            .ok_or(STALE)?;
        if tool.revision != change.expected_revision {
            return Err(STALE);
        }
        let current: BTreeSet<_> = tool
            .bindings
            .iter()
            .filter(|b| b.enabled)
            .map(|b| b.id)
            .collect();
        let remove: Vec<_> = current.difference(&selected).copied().collect();
        let add: Vec<_> = selected.difference(&current).copied().collect();
        if selected.iter().any(|id| {
            !tool
                .bindings
                .iter()
                .any(|b| b.id == *id && (b.enabled || b.can_enable))
        }) {
            return Err(Error::Denied);
        }
        if add.is_empty() && remove.is_empty() {
            current_human(&mut tx, who).await?;
            tx.commit().await?;
            return Ok(());
        }
        // Reductions apply even while a tool is initializing. Never equip a
        // running task with new authority half-way through its execution.
        if !add.is_empty() && !releases::at_checkpoint(&mut tx, seat).await? {
            return Err(Error::Conflict(
                "Wait for this employee's work to reach a safe checkpoint before adding access.",
            ));
        }
        let revoked = sqlx::query(
            "UPDATE grants SET revoked_at=clock_timestamp()
            WHERE seat_id=$1 AND binding_id=ANY($2) AND revoked_at IS NULL",
        )
        .bind(seat)
        .bind(&remove)
        .execute(&mut *tx)
        .await?;
        if revoked.rows_affected() != remove.len() as u64 {
            return Err(STALE);
        }
        if !add.is_empty() {
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM grants g JOIN eligible_bindings b ON b.id=g.binding_id
                JOIN connections c ON c.id=b.connection_id WHERE g.seat_id=$1 AND g.revoked_at IS NULL
                AND b.enabled AND c.enabled AND (b.grant_spec->>'expires_at' IS NULL
                    OR (b.grant_spec->>'expires_at')::timestamptz>clock_timestamp())")
                .bind(seat).fetch_one(&mut *tx).await?;
            if count + add.len() as i64 > 128 {
                return Err(Error::Conflict(
                    "This employee can have at most 128 active bindings.",
                ));
            }
            sqlx::query(
                "INSERT INTO grants(id,seat_id,binding_id,grant_spec)
                SELECT gen_random_uuid(),$1,id,grant_spec FROM eligible_bindings WHERE id=ANY($2)",
            )
            .bind(seat)
            .bind(&add)
            .execute(&mut *tx)
            .await?;
        }
        let signoff = !add.is_empty() && rules.require_release_signoff;
        sqlx::query(
            "UPDATE seats SET policy_revision=policy_revision+1,paused=paused OR $2,
            release_pending=release_pending OR $2 WHERE id=$1",
        )
        .bind(seat)
        .bind(signoff)
        .execute(&mut *tx)
        .await?;
        releases::invalidate_proposed(&mut tx, seat).await?;
        log(&mut tx,who.id(),None,"seat.mcp_tool_changed",
            json!({"seat_id":seat,"connection_id":tool.connection_id,"added":add,"removed":remove,"signoff":signoff})).await?;
        current_human(&mut tx, who).await?;
        let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut *tx)
            .await?;
        if tool
            .bindings
            .iter()
            .any(|b| selected.contains(&b.id) && b.expires_at.is_some_and(|end| end <= now))
        {
            return Err(STALE);
        }
        tx.commit().await?;
        Ok(())
    }
}
