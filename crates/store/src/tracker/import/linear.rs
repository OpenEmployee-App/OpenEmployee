//! A Linear issue address is local to an organization. Only a verified,
// single-team reader may introduce an upstream assignment.
use super::issue_prefix;
use crate::{
    Error, Human, OperationAccess, Store, TrackerFailure, checked_endpoint,
    live::controls,
    work::{Tx, current_human, log},
};
use openemployee_domain::presets::linear_issue_read;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

pub mod mapping;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub local_team: Uuid,
    pub workspace_id: Uuid,
    pub reader_id: Uuid,
    pub team_id: Uuid,
    pub team_key: String,
}

#[derive(sqlx::FromRow, Serialize)]
pub struct Reader {
    pub id: Uuid,
    label: String,
    local_team: Uuid,
    team: String,
    bound: bool,
    waiting: bool,
    #[serde(skip)]
    endpoint: String,
}

impl Scope {
    pub fn valid(&self) -> bool {
        ![
            self.local_team,
            self.workspace_id,
            self.reader_id,
            self.team_id,
        ]
        .iter()
        .any(Uuid::is_nil)
            && super::valid_prefix(&self.team_key)
            && self.reader_id != self.team_id
            && self.workspace_id != self.team_id
            && self.reader_id != self.workspace_id
    }

    pub fn allows(&self, key: &str) -> bool {
        self.valid() && issue_prefix(key) == Some(self.team_key.as_str())
    }
}

pub(crate) fn endpoint(text: &str) -> bool {
    let Ok(url) = checked_endpoint(text) else {
        return false;
    };
    url.path() == "/"
        && url.origin().ascii_serialization() == text.strip_suffix('/').unwrap_or(text)
        && (matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))
            || (url.host_str() == Some("api.linear.app") && url.port().is_none()))
}

pub(crate) async fn binding(tx: &mut Tx<'_>, id: Uuid) -> Result<Option<Scope>, Error> {
    let row: Option<(sqlx::types::Json<Scope>, bool)> = sqlx::query_as(
        "SELECT jsonb_build_object('local_team',s.local_team,'workspace_id',s.workspace_id,
                'reader_id',s.reader_id,'team_id',s.team_id,'team_key',s.team_key),
                s.retired_at IS NULL AND c.enabled AND c.provider='linear' AND c.secret IS NOT NULL
                  AND c.team_id IS NOT DISTINCT FROM s.local_team
         FROM linear_assignment_scopes s JOIN connections c ON c.id=s.connection_id
         WHERE s.connection_id=$1 FOR SHARE OF s,c",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        None => Ok(None),
        Some((scope, true)) if scope.valid() => Ok(Some(scope.0)),
        _ => Err(Error::Denied),
    }
}

// The admin supplies expected identifiers before the authenticated read.
// No transaction or database lock is held through that call.
async fn approved(
    tx: &mut Tx<'_>,
    who: &Human,
    connection: Uuid,
    scope: &Scope,
) -> Result<OperationAccess, Error> {
    if who.session.is_none() || current_human(tx, who).await? != "admin" {
        return Err(Error::Denied);
    }
    if !scope.valid() {
        return Err(Error::Invalid(
            "Linear workspace, reader and team identifiers",
        ));
    }
    let access: OperationAccess = sqlx::query_as(
        "SELECT c.id,c.provider,c.endpoint,c.secret,o.definition AS operation
         FROM connections c JOIN operations o ON o.connection_id=c.id
         WHERE c.id=$1 AND c.provider='linear' AND c.enabled AND c.team_id=$2
           AND c.secret IS NOT NULL AND o.capability=$3 FOR UPDATE OF c FOR SHARE OF o",
    )
    .bind(connection)
    .bind(scope.local_team)
    .bind(super::super::CAP)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let policy = controls(tx).await?;
    if !endpoint(&access.endpoint)
        || *access.operation != linear_issue_read()
        || !policy.allows_source(&format!("connection.{}", connection.simple()))
        || !policy.allows_effect(super::super::CAP)
        || policy.require_review.contains(super::super::CAP)
    {
        return Err(Error::Denied);
    }
    super::ready(tx, connection).await?;
    match binding(tx, connection).await? {
        Some(saved) if saved != *scope => {
            return Err(Error::Conflict(
                "This Linear connection already has a different assignment scope.",
            ));
        }
        None if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM tracker_links WHERE connection_id=$1)",
        )
        .bind(connection)
        .fetch_one(&mut **tx)
        .await? =>
        {
            return Err(Error::Conflict(
                "Use a new Linear connection without existing issue links.",
            ));
        }
        _ => {}
    }
    Ok(access)
}

pub struct Setup {
    connection: OperationAccess,
    expected: Scope,
    actor: Uuid,
}
impl Setup {
    pub fn read(&self) -> (&OperationAccess, &Scope) {
        (&self.connection, &self.expected)
    }
}

impl Store {
    /// A selection is not a grant. The broker rechecks the preset, policy and
    /// current credential on both sides of the authenticated Linear read.
    pub async fn linear_readers(
        &self,
        who: &Human,
        connection: Option<Uuid>,
        mut after: Option<Uuid>,
        limit: u32,
    ) -> Result<(Vec<Reader>, Option<Uuid>), Error> {
        let mut tx = self.pool.begin().await?;
        if who.session.is_none() || current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        if !(1..=100).contains(&limit) || (connection.is_some() && after.is_some()) {
            return Err(Error::Invalid("Linear connection page"));
        }
        let policy = controls(&mut tx).await?;
        let cap = super::super::CAP;
        if !policy.allows_effect(cap) || policy.require_review.contains(cap) {
            return Ok((vec![], None));
        }
        let limit = limit as usize;
        let mut items = Vec::new();
        // Filter locally before taking the output cursor. A disallowed reader
        // must not leak its ID or hide a later eligible connection.
        loop {
            let rows: Vec<Reader> = sqlx::query_as(
                "SELECT c.id,c.label,c.endpoint,t.id AS local_team,t.label AS team,
                        s.connection_id IS NOT NULL AS bound,
                        coalesce(c.tracker_retry_at>clock_timestamp(),false) AS waiting
                 FROM connections c JOIN teams t ON t.id=c.team_id
                 JOIN operations o ON o.connection_id=c.id AND o.capability=$1 AND o.definition=$2
                 LEFT JOIN linear_assignment_scopes s ON s.connection_id=c.id
                 WHERE c.provider='linear' AND c.enabled AND c.secret IS NOT NULL
                   AND ($3::uuid IS NULL OR c.id=$3) AND ($4::uuid IS NULL OR c.id>$4)
                   AND ((s.connection_id IS NOT NULL AND s.retired_at IS NULL AND s.local_team=t.id)
                     OR (s.connection_id IS NULL AND NOT EXISTS
                         (SELECT FROM tracker_links l WHERE l.connection_id=c.id)))
                 ORDER BY c.id LIMIT 101 FOR SHARE OF c,o,t",
            )
            .bind(cap)
            .bind(sqlx::types::Json(linear_issue_read()))
            .bind(connection)
            .bind(after)
            .fetch_all(&mut *tx)
            .await?;
            let end = rows.len() < 101;
            after = rows.last().map(|r| r.id);
            items.extend(rows.into_iter().filter(|r| {
                endpoint(&r.endpoint)
                    && policy.allows_source(&format!("connection.{}", r.id.simple()))
            }));
            if end || items.len() > limit {
                break;
            }
        }
        let next = (items.len() > limit).then(|| items[limit - 1].id);
        items.truncate(limit);
        log(
            &mut tx,
            who.id(),
            None,
            "admin.linear_readers_inspected",
            json!({"count":items.len()}),
        )
        .await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok((items, next))
    }

    pub async fn linear_scope_failed(
        &self,
        setup: Setup,
        reason: TrackerFailure,
        retry: Option<i32>,
    ) -> Result<(), Error> {
        self.delay_issue_reads(setup.connection.id, reason, retry)
            .await
    }

    pub async fn prepare_linear_scope(
        &self,
        who: &Human,
        id: Uuid,
        expected: Scope,
    ) -> Result<Setup, Error> {
        let mut tx = self.pool.begin().await?;
        let connection = approved(&mut tx, who, id, &expected).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "tracker.linear_scope_check",
            json!({"connection_id":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(Setup {
            connection,
            expected,
            actor: who.id(),
        })
    }

    pub async fn save_linear_scope(&self, who: &Human, setup: Setup) -> Result<Scope, Error> {
        let Setup {
            connection,
            expected,
            actor,
        } = setup;
        let mut tx = self.pool.begin().await?;
        if who.id() != actor
            || approved(&mut tx, who, connection.id, &expected).await? != connection
        {
            return Err(Error::Denied);
        }
        let inserted = sqlx::query(
            "INSERT INTO linear_assignment_scopes(
                connection_id,local_team,workspace_id,reader_id,team_id,team_key,verified_by)
             VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
        )
        .bind(connection.id)
        .bind(expected.local_team)
        .bind(expected.workspace_id)
        .bind(expected.reader_id)
        .bind(expected.team_id)
        .bind(&expected.team_key)
        .bind(actor)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() == 1 {
            log(
                &mut tx,
                actor,
                None,
                "tracker.linear_scope_enabled",
                json!({"connection_id":connection.id, "binding":expected}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(expected)
    }

    pub async fn linear_scope(&self, who: &Human, id: Uuid) -> Result<Scope, Error> {
        let mut tx = self.pool.begin().await?;
        if who.session.is_none() || current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        let saved = binding(&mut tx, id).await?.ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok(saved)
    }
}
