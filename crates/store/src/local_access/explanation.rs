//! A snapshot for the signed-in person. Never use it to authorize work.
use super::{Permission, access};
use crate::{Error, Human, Store, work::current_human};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};

#[cfg(test)]
mod tests;

#[derive(FromRow, Serialize)]
struct Path {
    #[serde(skip)]
    permission: Json<Permission>,
    #[serde(skip)]
    total: i64,
    role: String,
    group: Option<String>,
    expires_at: Option<DateTime<Utc>>,
}

#[derive(FromRow)]
struct Snapshot {
    checked_at: DateTime<Utc>,
    independently_verified: bool,
    operator_content: bool,
    allow_export: bool,
}

impl Store {
    pub async fn personal_access(&self, human: &Human) -> Result<Value, Error> {
        let session = human.session.ok_or(Error::Denied)?;
        let mut tx = self.pool.begin().await?;
        // Use the same permission decision and change lock as the operation.
        // The administrator shortcut must not run the directory inspector.
        let actor = access(&mut tx, human).await?;
        let snapshot = sqlx::query_as::<_, Snapshot>(
            "SELECT statement_timestamp() AS checked_at,operator_content,allow_export,
                    EXISTS (SELECT 1 FROM verified_employee_sessions
                             WHERE principal_id=$1 AND session_id=$2) AS independently_verified
             FROM query_history_policy WHERE singleton FOR SHARE",
        )
        .bind(human.id())
        .bind(session)
        .fetch_one(&mut *tx)
        .await?;
        let paths = if actor.admin {
            Vec::new()
        } else {
            sqlx::query_as::<_, Path>(
                "WITH assigned AS (
                   SELECT role_id,NULL::text AS group_label FROM local_role_people
                    WHERE principal_id=$1
                   UNION ALL
                   SELECT b.role_id,g.label FROM local_group_members m
                    JOIN local_groups g ON g.id=m.group_id AND g.enabled
                    JOIN local_role_groups b ON b.group_id=g.id
                    WHERE m.principal_id=$1
                 ), ranked AS (
                   SELECT to_jsonb(p.code) AS permission,r.label AS role,
                          a.group_label AS \"group\",r.expires_at,
                          count(*) OVER (PARTITION BY p.code) AS total,
                          row_number() OVER (PARTITION BY p.code ORDER BY
                            r.expires_at DESC NULLS FIRST,r.label,a.group_label NULLS FIRST,r.id) AS n
                     FROM assigned a JOIN local_roles r ON r.id=a.role_id AND r.enabled
                     CROSS JOIN LATERAL unnest(r.permissions) p(code)
                     WHERE r.expires_at IS NULL OR r.expires_at>$2
                 ) SELECT * FROM ranked WHERE n<=5 ORDER BY permission,n",
            )
            .bind(human.id())
            .bind(snapshot.checked_at)
            .fetch_all(&mut *tx)
            .await?
        };
        let mut permissions = Vec::new();
        for code in Permission::ALL {
            let granted = actor.permits(code);
            let sources: Vec<_> = paths.iter().filter(|p| p.permission.0 == code).collect();
            // A deadline can pass between reading the effective view and
            // resolving the explanation, even with the change lock held.
            if !actor.admin && granted == sources.is_empty() {
                return Err(Error::Conflict("Access changed. Refresh the explanation."));
            }
            let mut blocked_by = Vec::new();
            if granted
                && matches!(
                    code,
                    Permission::ReadQueryContent | Permission::ExportQueries
                )
            {
                if !actor.permits(Permission::ReadQueryHistory) {
                    blocked_by.push("requires_query_history");
                }
                if code == Permission::ReadQueryContent && !snapshot.operator_content {
                    blocked_by.push("operator_content_disabled");
                }
                if code == Permission::ExportQueries && !snapshot.allow_export {
                    blocked_by.push("export_disabled");
                }
            }
            permissions.push(json!({
                "permission":code,"granted":granted,"blocked_by":blocked_by,
                "source_count":sources.first().map_or(0, |p| p.total),"sources":sources
            }));
        }
        current_human(&mut tx, human).await?;
        tx.commit().await?;
        Ok(json!({
            "checked_at":snapshot.checked_at,"admin":actor.admin,
            "independently_verified":snapshot.independently_verified,"permissions":permissions,
        }))
    }
}
