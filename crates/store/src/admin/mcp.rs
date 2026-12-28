//! Local readback of configured MCP servers, not remote discovery or authority.
use super::{Error, Human, Store, Tx, admin, checked_endpoint, log};
use chrono::{DateTime, Utc};
use openemployee_domain::integrations::{Operation, Verification};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(FromRow)]
struct Server {
    id: Uuid,
    label: String,
    endpoint: String,
    team_id: Option<Uuid>,
    team_label: Option<String>,
    enabled: bool,
    tool_count: i64,
}

impl Server {
    fn summary(&self) -> Value {
        let origin = checked_endpoint(&self.endpoint)
            .ok()
            .map(|url| url.origin().ascii_serialization());
        json!({"id":self.id, "label":self.label, "origin":origin,
            "team_id":self.team_id, "team_label":self.team_label,
            "enabled":self.enabled, "tool_count":self.tool_count})
    }
}

async fn tools(tx: &mut Tx<'_>, id: Uuid) -> Result<Vec<Value>, Error> {
    let rows: Vec<(String, Json<Operation>)> = sqlx::query_as(
        "SELECT capability,definition FROM operations WHERE connection_id=$1 ORDER BY capability",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    rows.into_iter().map(|(capability, Json(op))| {
        op.validate()?;
        let tool = op.mcp.filter(|_| capability==op.capability)
            .ok_or(Error::Conflict("MCP operation needs review"))?;
        let (verification, match_argument, record) = match op.verification {
            Verification::Receipt { .. } => ("receipt",None,None),
            Verification::ResponseMatch {argument, ..} => ("response_match",Some(argument),None),
            Verification::McpRecord {resource_field, receipt_field, fields} => ("mcp_record",None,Some(json!({
                "resource_field":resource_field,"receipt_field":receipt_field,"fields":fields
            }))),
            _ => return Err(Error::Conflict("MCP verification needs review")),
        };
        let arguments: Vec<_> = op.arguments.iter().map(|(name, arg)| {
            json!({"name":name,"kind":arg.kind,"required":arg.required,"allowed_count":arg.allowed.len()})
        }).collect();
        let mut summary=json!({"capability":capability,"name":tool.name,"protocol_version":tool.protocol_version,
            "resource_argument":tool.resource_argument,"resource_depth":op.resource_depth,
            "verification":verification,"match_argument":match_argument,"arguments":arguments});
        if let Some(record)=record {summary["record"]=record;}
        Ok(summary)
    }).collect()
}

#[derive(FromRow, Serialize)]
struct Binding {
    id: Uuid,
    team_id: Uuid,
    team_label: String,
    capability: String,
    resource: String,
    include_children: bool,
    require_review: bool,
    expires_at: Option<DateTime<Utc>>,
    enabled: bool,
    active: bool,
    restricted_arguments: Vec<String>,
}

async fn detail(
    tx: &mut Tx<'_>,
    server: &Server,
    after: Option<Uuid>,
    limit: usize,
) -> Result<Value, Error> {
    if let Some(cursor) = after {
        sqlx::query("SELECT 1 FROM eligible_bindings WHERE connection_id=$1 AND id=$2")
            .bind(server.id)
            .bind(cursor)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?;
    }
    let tools = tools(tx, server.id).await?;
    // Restriction names are useful for a review; the values themselves may
    // contain customer data. Never return the grant document.
    let mut items: Vec<Binding> = sqlx::query_as(
        "SELECT b.id,b.team_id,t.label AS team_label,b.capability,b.enabled,
            b.grant_spec->>'resource' AS resource,
            coalesce((b.grant_spec->>'include_children')::boolean,false) AS include_children,
            coalesce((b.grant_spec->>'require_review')::boolean,false) AS require_review,
            (b.grant_spec->>'expires_at')::timestamptz AS expires_at,
            (b.enabled AND c.enabled AND (c.team_id IS NULL OR c.team_id=b.team_id)
                AND b.grant_spec->>'connection'=c.id::text AND b.grant_spec->>'capability'=b.capability
                AND (b.grant_spec->>'expires_at' IS NULL OR (b.grant_spec->>'expires_at')::timestamptz>clock_timestamp())) AS active,
            ARRAY(SELECT jsonb_object_keys(b.grant_spec->'arguments') ORDER BY 1) AS restricted_arguments
         FROM eligible_bindings b JOIN connections c ON c.id=b.connection_id
         JOIN teams t ON t.id=b.team_id
         WHERE c.id=$1 AND c.provider='mcp' AND ($2::uuid IS NULL OR b.id>$2)
         ORDER BY b.id LIMIT $3 FOR SHARE OF b"
    ).bind(server.id).bind(after).bind((limit+1) as i64).fetch_all(&mut **tx).await?;
    let next_after = (items.len() > limit).then(|| items[limit - 1].id);
    items.truncate(limit);
    Ok(json!({"server":server.summary(),"tools":tools,"items":items,"next_after":next_after}))
}

impl Store {
    /// Without a connection the cursor pages servers; otherwise it pages
    /// bindings for only that server. Cursor IDs must belong to that list.
    pub async fn mcp_servers(
        &self,
        who: &Human,
        connection_id: Option<Uuid>,
        after: Option<Uuid>,
        limit: u32,
    ) -> Result<Value, Error> {
        let mut tx = self.pool.begin().await?;
        admin(&mut tx, who).await?;
        if !(1..=100).contains(&limit) {
            return Err(Error::Invalid("MCP page size must be between 1 and 100"));
        }
        let limit = limit as usize;
        let server_cursor = after.filter(|_| connection_id.is_none());
        if let Some(cursor) = server_cursor {
            sqlx::query("SELECT 1 FROM connections WHERE provider='mcp' AND id=$1")
                .bind(cursor)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
        }
        let mut servers: Vec<Server> = sqlx::query_as(
            "SELECT c.id,c.label,c.endpoint,c.team_id,t.label AS team_label,c.enabled,
                (SELECT count(*) FROM operations o WHERE o.connection_id=c.id) AS tool_count
             FROM connections c LEFT JOIN teams t ON t.id=c.team_id
             WHERE c.provider='mcp' AND ($1::uuid IS NULL OR c.id=$1)
                AND ($2::uuid IS NULL OR c.id>$2)
             ORDER BY c.id LIMIT $3 FOR SHARE OF c",
        )
        .bind(connection_id)
        .bind(server_cursor)
        .bind((limit + 1) as i64)
        .fetch_all(&mut *tx)
        .await?;
        let result = if connection_id.is_some() {
            let server = servers.first().ok_or(Error::NotFound)?;
            detail(&mut tx, server, after, limit).await?
        } else {
            let next_after = (servers.len() > limit).then(|| servers[limit - 1].id);
            servers.truncate(limit);
            let items: Vec<_> = servers.iter().map(Server::summary).collect();
            json!({"items":items,"next_after":next_after})
        };
        log(
            &mut tx,
            who.id,
            None,
            "admin.mcp_inspected",
            json!({"connection_id":connection_id}),
        )
        .await?;
        // A slow page or journal write can outlive the originating session.
        admin(&mut tx, who).await?;
        tx.commit().await?;
        Ok(result)
    }
}
