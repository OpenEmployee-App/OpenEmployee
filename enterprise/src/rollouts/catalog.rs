use super::{Releases, refusal, unavailable};
use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Page {
    before: Option<Uuid>,
    limit: Option<i64>,
    #[serde(default)]
    q: String,
}

const RECENT: &str = "
  SELECT to_jsonb(r) || jsonb_build_object(
      'review_required',r.applied_at IS NULL AND NOT EXISTS (
          SELECT 1 FROM oe_role_release_grants g WHERE g.rollout_id=r.id
            AND g.license_id=$3 AND g.license_revision=$4 AND g.withdrawn_at IS NULL),
      'seats',
      (SELECT count(*) FROM oe_role_rollout_seats s WHERE s.rollout_id=r.id))
  FROM oe_role_rollouts r
  WHERE ($1::uuid IS NULL OR (r.approved_at,r.id) <
      (SELECT approved_at,id FROM oe_role_rollouts WHERE id=$1))
  ORDER BY r.approved_at DESC,r.id DESC LIMIT $2";

const CHOICES: &str = "
  SELECT jsonb_build_object('id',s.id,'name',s.name,'team',t.label,'role',s.role,
      'digest',s.role_digest,'initial',s.release_pending,'policy_revision',s.policy_revision,
      'versions',coalesce((SELECT jsonb_agg(to_jsonb(v) ORDER BY v.created_at DESC,v.digest)
          FROM (SELECT digest,created_at,pack->>'title' AS title FROM role_versions
                WHERE role=s.role AND digest<>s.role_digest AND NOT s.release_pending
                ORDER BY created_at DESC,digest LIMIT 20) v),'[]'))
  FROM seats s JOIN teams t ON t.id=s.team_id JOIN principals p ON p.id=s.principal_id
  WHERE p.enabled AND ($1::uuid IS NULL OR s.id<$1)
    AND ($3='' OR strpos(lower(s.name),lower($3))>0 OR strpos(lower(s.role),lower($3))>0
         OR strpos(lower(t.label),lower($3))>0)
  ORDER BY s.id DESC LIMIT $2";

pub(super) async fn list(
    State(site): State<Releases>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    respond(site, headers, page, false).await
}

pub(super) async fn choices(
    State(site): State<Releases>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    respond(site, headers, page, true).await
}

async fn respond(
    site: Releases,
    headers: HeaderMap,
    page: Page,
    choices: bool,
) -> Result<Json<Value>, StatusCode> {
    let (viewed, denied, withheld) = if choices {
        (
            "admin.release_options_viewed",
            "admin.release_options_denied",
            "admin.release_options_withheld",
        )
    } else {
        (
            "admin.rollouts_viewed",
            "admin.rollouts_denied",
            "admin.rollouts_withheld",
        )
    };
    let mut access = site.admit(&headers, denied, withheld).await?;
    if page.q.len() > 160 || (!choices && !page.q.is_empty()) {
        return refusal(access.tx, access.caller, denied, StatusCode::BAD_REQUEST).await;
    }
    let limit = page.limit.unwrap_or(20).clamp(1, 100);
    let mut query = sqlx::query_scalar(if choices { CHOICES } else { RECENT })
        .bind(page.before)
        .bind(limit + 1);
    if choices {
        query = query.bind(page.q.trim());
    } else {
        query = query
            .bind(access.term.license_id)
            .bind(i64::from(access.term.revision));
    }
    let mut items: Vec<Value> = query
        .fetch_all(&mut *access.tx)
        .await
        .map_err(unavailable)?;
    let before = if items.len() > limit as usize {
        items.pop();
        items.last().map(|r| &r["id"])
    } else {
        None
    };
    site.finish_read(
        access,
        viewed,
        withheld,
        Json(json!({"items":items,"next_before":before})),
    )
    .await
}
