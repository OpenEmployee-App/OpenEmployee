use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, put},
};
use chrono::{DateTime, Utc};
use openemployee_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use std::collections::BTreeSet;
use uuid::Uuid;

use super::{
    Directory, DirectoryAccess, DirectoryEdit, DirectoryGrant, LIST, Operation, PATCH, Page,
    ScimError, clean, db, input, scim_response,
};

pub(super) const SCHEMA: &str = include_str!("groups.sql");
#[cfg(test)]
mod authority;
const GROUP: &str = "urn:ietf:params:scim:schemas:core:2.0:Group";
const MAX_MEMBERS: i64 = 5000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewGroup {
    schemas: Vec<String>,
    external_id: String,
    display_name: String,
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    value: Uuid,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(FromRow)]
struct Group {
    id: Uuid,
    external_id: String,
    display_name: String,
    version: Uuid,
}

impl Group {
    fn roster_version(&self, epoch: Uuid) -> String {
        format!("group:{epoch}:{}", self.version)
    }

    fn resource(&self, grant: DirectoryGrant, epoch: Uuid) -> Value {
        json!({"schemas":[GROUP],"id":self.id,"externalId":self.external_id,
            "displayName":self.display_name,"meta":{"resourceType":"Group","version":grant.etag(self.roster_version(epoch))}})
    }
}

#[derive(Deserialize)]
struct Patch {
    schemas: Vec<String>,
    #[serde(rename = "Operations")]
    operations: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    op: String,
    path: String,
    value: Option<Value>,
}

fn missing() -> ScimError {
    ScimError(StatusCode::NOT_FOUND, "Group not found in this directory.")
}

pub(super) fn scim_routes() -> Router<Directory> {
    Router::new()
        .route("/api/v1/scim/v2/Groups", get(list).post(create))
        .route(
            "/api/v1/scim/v2/Groups/{id}",
            get(get_one).patch(change).delete(delete),
        )
}

#[derive(Clone)]
struct Controls {
    core: Store,
    site: Directory,
}

pub(super) fn admin_routes(core: Store, site: Directory) -> Router {
    Router::new()
        .route(
            "/api/v1/enterprise/seats/{seat}/request-groups/{group}",
            put(bind).delete(unbind),
        )
        .with_state(Controls { core, site })
}

async fn group(conn: &mut PgConnection, id: Uuid, lock: bool) -> Result<Group, ScimError> {
    let query = if lock {
        "SELECT id,external_id,display_name,version FROM oe_scim_groups WHERE id=$1 FOR UPDATE"
    } else {
        "SELECT id,external_id,display_name,version FROM oe_scim_groups WHERE id=$1"
    };
    sqlx::query_as(query)
        .bind(id)
        .fetch_optional(conn)
        .await
        .map_err(db)?
        .ok_or_else(missing)
}

async fn resource(
    conn: &mut PgConnection,
    record: &Group,
    access: DirectoryAccess,
) -> Result<Value, ScimError> {
    let members: Vec<Uuid> = sqlx::query_scalar(
        "SELECT employee_id FROM oe_scim_group_members WHERE group_id=$1 ORDER BY employee_id",
    )
    .bind(record.id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db)?;
    let mut result = record.resource(access.grant, access.epoch);
    result["members"] = json!(
        members
            .iter()
            .map(|id| json!({"value":id,"type":"User"}))
            .collect::<Vec<_>>()
    );
    Ok(result)
}

async fn get_one(
    State(site): State<Directory>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Read).await?;
    let row = group(&mut tx, id, false).await?;
    let view = resource(&mut tx, &row, access).await?;
    access.grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    Ok(scim_response(StatusCode::OK, view))
}

async fn list(
    State(site): State<Directory>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Read).await?;
    let (mut external_id, mut display_name) = (None, None);
    if let Some(filter) = page.filter {
        let (key, raw) = filter.split_once(" eq ").ok_or_else(|| input(()))?;
        let value: String = serde_json::from_str(raw).map_err(input)?;
        if !clean(&value, 256) {
            return Err(input(()));
        }
        match key {
            "externalId" => external_id = Some(value),
            "displayName" => display_name = Some(value),
            _ => return Err(input(())),
        }
    }
    let start = page.start_index.unwrap_or(1).max(1);
    let count = page.count.unwrap_or(50).clamp(0, 100);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oe_scim_groups
        WHERE ($1::text IS NULL OR external_id=$1) AND ($2::text IS NULL OR display_name=$2)",
    )
    .bind(&external_id)
    .bind(&display_name)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let groups: Vec<Group> = sqlx::query_as(
        "SELECT id,external_id,display_name,version FROM oe_scim_groups
        WHERE ($1::text IS NULL OR external_id=$1) AND ($2::text IS NULL OR display_name=$2)
        ORDER BY id OFFSET $3 LIMIT $4",
    )
    .bind(external_id)
    .bind(display_name)
    .bind(start - 1)
    .bind(count)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    access.grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    let resources = groups
        .iter()
        .map(|row| row.resource(access.grant, access.epoch))
        .collect::<Vec<_>>();
    Ok(scim_response(
        StatusCode::OK,
        json!({
            "schemas":[LIST],"totalResults":total,"startIndex":start,"itemsPerPage":resources.len(),"Resources":resources
        }),
    ))
}

fn checked_members(members: Vec<Member>) -> Result<Vec<Uuid>, ScimError> {
    if members.len() > MAX_MEMBERS as usize
        || members.iter().any(|m| {
            m.value.is_nil()
                || m.kind
                    .as_deref()
                    .is_some_and(|kind| !kind.eq_ignore_ascii_case("user"))
        })
    {
        return Err(input(()));
    }
    Ok(members
        .into_iter()
        .map(|m| m.value)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}

async fn add_members(
    conn: &mut PgConnection,
    group: Uuid,
    members: Vec<Uuid>,
) -> Result<(), ScimError> {
    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oe_scim_users u JOIN principals p ON p.id=u.id AND p.kind='employee'
         WHERE u.id=ANY($1) AND p.enabled",
    )
    .bind(&members)
    .fetch_one(&mut *conn)
    .await
    .map_err(db)?;
    if found != members.len() as i64 {
        return Err(input(()));
    }
    sqlx::query(
        "INSERT INTO oe_scim_group_members(group_id,employee_id)
        SELECT $1,id FROM unnest($2::uuid[]) AS incoming(id) ON CONFLICT DO NOTHING",
    )
    .bind(group)
    .bind(members)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM oe_scim_group_members WHERE group_id=$1")
            .bind(group)
            .fetch_one(conn)
            .await
            .map_err(db)?;
    if count > MAX_MEMBERS {
        return Err(input(()));
    }
    Ok(())
}

pub(super) async fn remove_employee(
    conn: &mut PgConnection,
    person: Uuid,
) -> Result<(), ScimError> {
    // An active user on a later employment cycle must be added again by the
    // directory. Rotate the group tag so previously prepared patches fail.
    sqlx::query("WITH removed AS (
        DELETE FROM oe_scim_group_members WHERE employee_id=$1 RETURNING group_id)
        UPDATE oe_scim_groups SET version=gen_random_uuid() WHERE id IN (SELECT group_id FROM removed)")
        .bind(person).execute(&mut *conn).await.map_err(db)?;
    sqlx::query(
        "DELETE FROM managed_request_members m USING oe_scim_groups g
        WHERE m.authority_id=g.id AND m.principal_id=$1",
    )
    .bind(person)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

// A directory grant can be one of several independent ways to request
// work. End only consents whose employee lost the LAST path to that seat.
// Remember affected pairs before a cascade removes the membership records.
struct PriorAccess {
    people: Vec<Uuid>,
    seats: Vec<Uuid>,
}

impl PriorAccess {
    async fn lock(conn: &mut PgConnection, group: Uuid) -> Result<Self, ScimError> {
        let seats: Vec<Uuid> =
            sqlx::query_scalar("SELECT seat_id FROM managed_request_seats WHERE authority_id=$1")
                .bind(group)
                .fetch_all(&mut *conn)
                .await
                .map_err(db)?;
        let people = if seats.is_empty() {
            Vec::new()
        } else {
            // Personal grants and intake take a shared principal lock.
            sqlx::query_scalar("SELECT p.id FROM managed_request_members m JOIN principals p ON p.id=m.principal_id
                WHERE m.authority_id=$1 ORDER BY p.id FOR UPDATE OF p")
                .bind(group).fetch_all(conn).await.map_err(db)?
        };
        Ok(Self { people, seats })
    }

    async fn end_lost(&self, conn: &mut PgConnection) -> Result<(), ScimError> {
        if self.people.is_empty() {
            return Ok(());
        }
        sqlx::query("WITH ended AS (
            UPDATE knowledge_delegations d SET revoked_at=clock_timestamp()
            FROM seats s WHERE d.seat_id=s.id AND d.revoked_at IS NULL
              AND d.employee_id=ANY($1) AND d.seat_id=ANY($2)
              AND NOT s.company_requests AND NOT seat_request_granted(s.id,d.employee_id)
            RETURNING d.id)
            UPDATE task_delegations SET report=NULL,source_revision=NULL,
                expires_at=least(expires_at,clock_timestamp()) WHERE grant_id IN (SELECT id FROM ended)")
            .bind(&self.people).bind(&self.seats).execute(conn).await.map_err(db)?;
        Ok(())
    }
}

async fn reconcile_grants(
    conn: &mut PgConnection,
    group: Uuid,
    until: DateTime<Utc>,
    renew: bool,
) -> Result<(), ScimError> {
    sqlx::query(
        "INSERT INTO managed_request_authorities(id,expires_at) VALUES($1,$2)
        ON CONFLICT(id) DO UPDATE SET expires_at=CASE WHEN $3 THEN excluded.expires_at
            ELSE LEAST(managed_request_authorities.expires_at,excluded.expires_at) END",
    )
    .bind(group)
    .bind(until)
    .bind(renew)
    .execute(&mut *conn)
    .await
    .map_err(db)?;
    sqlx::query("DELETE FROM managed_request_members m WHERE m.authority_id=$1
        AND NOT EXISTS(SELECT 1 FROM oe_scim_group_members s WHERE s.group_id=$1 AND s.employee_id=m.principal_id)")
        .bind(group).execute(&mut *conn).await.map_err(db)?;
    sqlx::query("INSERT INTO managed_request_members(authority_id,principal_id)
        SELECT group_id,employee_id FROM oe_scim_group_members WHERE group_id=$1 ON CONFLICT DO NOTHING")
        .bind(group)
        .execute(conn)
        .await
        .map_err(db)?;
    Ok(())
}

async fn audit(
    conn: &mut PgConnection,
    actor: Uuid,
    event: &str,
    id: Uuid,
    seat: Option<Uuid>,
) -> Result<(), ScimError> {
    sqlx::query(
        "INSERT INTO history(actor_id,event,detail)
        VALUES($1,$2,jsonb_build_object('group_id',$3::uuid,'seat_id',$4::uuid))",
    )
    .bind(actor)
    .bind(event)
    .bind(id)
    .bind(seat)
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(())
}

async fn create(
    State(site): State<Directory>,
    headers: HeaderMap,
    Json(body): Json<NewGroup>,
) -> Result<Response, ScimError> {
    if !body.schemas.iter().any(|s| s == GROUP)
        || !clean(&body.external_id, 256)
        || !clean(&body.display_name, 160)
    {
        return Err(input(()));
    }
    let members = checked_members(body.members)?;
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Write).await?;
    let DirectoryAccess { actor, grant, .. } = access;
    let id = Uuid::new_v4();
    let created: Option<Group> = sqlx::query_as(
        "INSERT INTO oe_scim_groups(id,external_id,display_name)
        VALUES($1,$2,$3) ON CONFLICT(external_id) DO NOTHING RETURNING id,external_id,display_name,version",
    )
    .bind(id)
    .bind(body.external_id)
    .bind(body.display_name)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let created = created.ok_or(ScimError(
        StatusCode::CONFLICT,
        "A group with that external ID already exists.",
    ))?;
    add_members(&mut tx, id, members).await?;
    audit(&mut tx, actor, "scim.group_created", id, None).await?;
    let view = resource(&mut tx, &created, access).await?;
    grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    Ok(scim_response(StatusCode::CREATED, view))
}

async fn apply(
    conn: &mut PgConnection,
    group: &mut Group,
    change: Change,
) -> Result<(), ScimError> {
    let op = change.op.to_ascii_lowercase();
    match (op.as_str(), change.path.as_str()) {
        ("replace", "displayName") => {
            let name = change
                .value
                .as_ref()
                .and_then(Value::as_str)
                .filter(|value| clean(value, 160))
                .ok_or_else(|| input(()))?;
            sqlx::query("UPDATE oe_scim_groups SET display_name=$2 WHERE id=$1")
                .bind(group.id)
                .bind(name)
                .execute(conn)
                .await
                .map_err(db)?;
            group.display_name = name.into();
        }
        ("add" | "replace", "members") => {
            let value = change.value.ok_or_else(|| input(()))?;
            let members = checked_members(serde_json::from_value(value).map_err(input)?)?;
            if op == "replace" {
                sqlx::query("DELETE FROM oe_scim_group_members WHERE group_id=$1")
                    .bind(group.id)
                    .execute(&mut *conn)
                    .await
                    .map_err(db)?;
            }
            add_members(conn, group.id, members).await?;
        }
        ("remove", "members") => {
            let members = checked_members(
                serde_json::from_value(change.value.ok_or_else(|| input(()))?).map_err(input)?,
            )?;
            sqlx::query(
                "DELETE FROM oe_scim_group_members WHERE group_id=$1 AND employee_id=ANY($2)",
            )
            .bind(group.id)
            .bind(members)
            .execute(conn)
            .await
            .map_err(db)?;
        }
        ("remove", path) if change.value.is_none() => {
            let id: Uuid = serde_json::from_str(
                path.strip_prefix("members[value eq ")
                    .and_then(|sub| sub.strip_suffix(']'))
                    .ok_or_else(|| input(()))?,
            )
            .map_err(input)?;
            sqlx::query("DELETE FROM oe_scim_group_members WHERE group_id=$1 AND employee_id=$2")
                .bind(group.id)
                .bind(id)
                .execute(conn)
                .await
                .map_err(db)?;
        }
        _ => return Err(input(())),
    }
    Ok(())
}

async fn change(
    State(site): State<Directory>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Patch>,
) -> Result<Response, ScimError> {
    if !body.schemas.iter().any(|s| s == PATCH) || !(1..=100).contains(&body.operations.len()) {
        return Err(input(()));
    }
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Write).await?;
    let DirectoryAccess {
        actor,
        grant,
        epoch,
    } = access;
    let mut row = group(&mut tx, id, true).await?;
    let grants = body.operations.iter().any(|op| {
        op.path == "members"
            && (op.op.eq_ignore_ascii_case("add") || op.op.eq_ignore_ascii_case("replace"))
    });
    let snapshot = body
        .operations
        .iter()
        .any(|op| op.path == "members" && op.op.eq_ignore_ascii_case("replace"));
    let mut tx = access
        .check_version(
            &site,
            tx,
            &headers,
            row.roster_version(epoch),
            DirectoryEdit::Group { grants },
        )
        .await?;
    let prior = PriorAccess::lock(&mut tx, id).await?;
    if snapshot {
        prior.end_lost(&mut tx).await?;
    }
    for update in body.operations {
        apply(&mut tx, &mut row, update).await?;
    }
    row.version = sqlx::query_scalar(
        "UPDATE oe_scim_groups SET version=gen_random_uuid() WHERE id=$1 RETURNING version",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    reconcile_grants(&mut tx, id, grant.until, snapshot).await?;
    prior.end_lost(&mut tx).await?;
    audit(&mut tx, actor, "scim.group_changed", id, None).await?;
    let view = resource(&mut tx, &row, access).await?;
    grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    Ok(scim_response(StatusCode::OK, view))
}

async fn delete(
    State(site): State<Directory>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<StatusCode, ScimError> {
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Write).await?;
    let DirectoryAccess {
        actor,
        grant,
        epoch,
    } = access;
    let current = group(&mut tx, id, true).await?;
    let mut tx = access
        .check_version(
            &site,
            tx,
            &headers,
            current.roster_version(epoch),
            DirectoryEdit::DeleteGroup,
        )
        .await?;
    let prior = PriorAccess::lock(&mut tx, id).await?;
    sqlx::query("DELETE FROM managed_request_authorities WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    sqlx::query("DELETE FROM oe_scim_groups WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    prior.end_lost(&mut tx).await?;
    audit(&mut tx, actor, "scim.group_deleted", id, None).await?;
    grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    Ok(StatusCode::NO_CONTENT)
}

impl Controls {
    async fn update(
        &self,
        headers: &HeaderMap,
        seat: Uuid,
        id: Uuid,
        bound: bool,
    ) -> Result<(), StatusCode> {
        let actor = crate::api::admin(&self.core, headers).await?;
        let mut tx = self.site.pool.begin().await.map_err(|e| db(e).0)?;
        let kind: Option<String> =
            sqlx::query_scalar("SELECT kind FROM principals WHERE enabled AND id=$1 FOR SHARE")
                .bind(actor.id())
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| db(e).0)?;
        if kind.as_deref() != Some("admin") {
            return Err(StatusCode::FORBIDDEN);
        }
        // Use the same lock order as SCIM when reconciling an admin binding.
        sqlx::query("SELECT singleton FROM oe_scim_client WHERE singleton FOR UPDATE")
            .execute(&mut *tx)
            .await
            .map_err(|e| db(e).0)?;
        let grant = self.site.grant(&mut tx).await.map_err(|e| e.0)?;
        group(&mut tx, id, true).await.map_err(|e| e.0)?;
        let prior = PriorAccess::lock(&mut tx, id).await.map_err(|e| e.0)?;
        if bound {
            prior.end_lost(&mut tx).await.map_err(|e| e.0)?;
        }
        reconcile_grants(&mut tx, id, grant.until, bound)
            .await
            .map_err(|e| e.0)?;
        if bound {
            let inserted=sqlx::query("INSERT INTO managed_request_seats(authority_id,seat_id)
                SELECT $1,s.id FROM seats s JOIN principals p ON p.id=s.principal_id
                WHERE s.id=$2 AND p.enabled ON CONFLICT(seat_id,authority_id) DO UPDATE SET seat_id=excluded.seat_id")
                .bind(id).bind(seat).execute(&mut *tx).await.map_err(|e| db(e).0)?;
            if inserted.rows_affected() != 1 {
                return Err(StatusCode::NOT_FOUND);
            }
        } else {
            sqlx::query("DELETE FROM managed_request_seats WHERE authority_id=$1 AND seat_id=$2")
                .bind(id)
                .bind(seat)
                .execute(&mut *tx)
                .await
                .map_err(|e| db(e).0)?;
        }
        prior.end_lost(&mut tx).await.map_err(|e| e.0)?;
        audit(
            &mut tx,
            actor.id(),
            if bound {
                "scim.group_bound"
            } else {
                "scim.group_unbound"
            },
            id,
            Some(seat),
        )
        .await
        .map_err(|e| e.0)?;
        grant.recheck(&self.site, &mut tx).await.map_err(|e| e.0)?;
        tx.commit().await.map_err(|e| db(e).0)?;
        Ok(())
    }
}

async fn bind(
    State(site): State<Controls>,
    Path((seat, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    site.update(&headers, seat, id, true).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unbind(
    State(site): State<Controls>,
    Path((seat, id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, StatusCode> {
    site.update(&headers, seat, id, false).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entitlement::tests::{claims, issue, signer},
        licenses::Licenses,
        scim::USER,
    };
    use openemployee_store::Error;

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn group_access_is_scoped_reconciled_and_expires_without_affecting_manual_access(
        pool: sqlx::PgPool,
    ) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let fixture = core.seed_fixture().await.unwrap();
        let admin = core.authenticate(&fixture.admin_token).await.unwrap();
        let seat = fixture.seats[0];
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        let original = claims(org, Utc::now());
        licenses.import(&issue(&issuer, &original)).await.unwrap();
        let site = Directory::open(pool.clone(), licenses.clone())
            .await
            .unwrap();
        let provision = site.rotate().await.unwrap();
        let routes = site
            .clone()
            .routes()
            .merge(admin_routes(core.clone(), site));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let root = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();

        let employee = http
            .post(format!("{root}/api/v1/scim/v2/Users"))
            .bearer_auth(&provision)
            .json(&json!({
                "schemas":[USER],"externalId":"requester-1","userName":"requester@example.com"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(employee.status(), StatusCode::CREATED);
        let user: Value = employee.json().await.unwrap();
        let person: Uuid = serde_json::from_value(user["id"].clone()).unwrap();
        let employee = core
            .authenticate(&core.employee_session(&admin, person).await.unwrap())
            .await
            .unwrap();
        let manual = core.add_employee(&admin, "Local requester").await.unwrap();
        core.set_requester(&admin, seat, manual.id, true)
            .await
            .unwrap();
        let manual = core
            .authenticate(&core.employee_session(&admin, manual.id).await.unwrap())
            .await
            .unwrap();
        let groups = format!("{root}/api/v1/scim/v2/Groups");
        let create = |member| {
            http.post(&groups).bearer_auth(&provision).json(&json!({
                "schemas":[GROUP],"externalId":"directory-finance","displayName":"Finance requests",
                "members":[{"value":member,"type":"User"}]
            }))
        };
        assert_eq!(
            create(admin.id()).send().await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
        let created = create(person).send().await.unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let initial = created.headers()["etag"].clone();
        let body: Value = created.json().await.unwrap();
        assert_eq!(body["meta"]["version"], initial.to_str().unwrap());
        let id: Uuid = serde_json::from_value(body["id"].clone()).unwrap();
        assert_eq!(body["members"][0]["value"], json!(person));
        let list: Value = http
            .get(&groups)
            .bearer_auth(&provision)
            .query(&[("filter", "externalId eq \"directory-finance\"")])
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(list["totalResults"], 1);

        let group_url = format!("{groups}/{id}");
        let bind_url = format!("{root}/api/v1/enterprise/seats/{seat}/request-groups/{id}");
        let bind = || http.put(&bind_url).bearer_auth(&fixture.admin_token);
        assert!(matches!(
            core.submit(&employee, seat, "Before approval", json!({}), "before-bind")
                .await,
            Err(Error::Denied)
        ));
        assert_eq!(
            http.put(&bind_url)
                .bearer_auth(&provision)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            bind().send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        let first = core
            .submit(&employee, seat, "With group", json!({}), "group-request")
            .await
            .unwrap();
        assert!(matches!(
            core.submit(
                &employee,
                fixture.seats[1],
                "Unbound seat",
                json!({}),
                "wrong-seat"
            )
            .await,
            Err(Error::Denied)
        ));

        let patch = |change: Value| {
            http.patch(&group_url)
                .bearer_auth(&provision)
                .json(&json!({"schemas":[PATCH],"Operations":[change]}))
        };
        let remove = json!({"op":"remove","path":format!("members[value eq \"{person}\"]")});
        let removed = patch(remove).send().await.unwrap();
        assert_eq!(removed.status(), StatusCode::OK);
        assert!(matches!(
            core.submit(&employee, seat, "Removed", json!({}), "removed")
                .await,
            Err(Error::Denied)
        ));
        // Revoking new assignment does not erase already accepted work.
        assert_eq!(
            core.detail(&employee, first.id).await.unwrap().task.id,
            first.id
        );
        let add = json!({"op":"add","path":"members","value":[{"value":person}]});
        // An add prepared against an earlier membership snapshot must not
        // silently restore a removed employee.
        let stale = patch(add.clone())
            .header("If-Match", initial.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::PRECONDITION_FAILED);
        assert_eq!(
            patch(add.clone()).send().await.unwrap().status(),
            StatusCode::PRECONDITION_REQUIRED
        );
        assert!(matches!(
            core.submit(&employee, seat, "Late event", json!({}), "late")
                .await,
            Err(Error::Denied)
        ));
        let fresh = removed.headers()["etag"].clone();
        assert_ne!(initial, fresh);
        let current = patch(add.clone())
            .header("If-Match", fresh)
            .send()
            .await
            .unwrap();
        assert_eq!(current.status(), StatusCode::OK);
        let before_disable = current.headers()["etag"].clone();
        assert!(
            core.submit(&employee, seat, "Re-added", json!({}), "readded")
                .await
                .is_ok()
        );
        let active = |active: bool| {
            http.patch(format!("{root}/api/v1/scim/v2/Users/{person}"))
                .bearer_auth(&provision)
                .json(&json!({"schemas":[PATCH],"Operations":[{"op":"Replace","path":"active","value":active}]}))
        };
        let disabled = active(false).send().await.unwrap();
        assert_eq!(disabled.status(), StatusCode::OK);
        let departed = disabled.headers()["etag"].clone();
        let group_after = http
            .get(&group_url)
            .bearer_auth(&provision)
            .send()
            .await
            .unwrap();
        let group_tag = group_after.headers()["etag"].clone();
        assert_ne!(group_tag, before_disable);
        assert_eq!(
            group_after.json::<Value>().await.unwrap()["members"],
            json!([])
        );
        assert_eq!(
            patch(add.clone())
                .header("If-Match", group_tag.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            active(true).send().await.unwrap().status(),
            StatusCode::PRECONDITION_REQUIRED
        );
        assert_eq!(
            active(true)
                .header("If-Match", user["meta"]["version"].as_str().unwrap())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(
            active(true)
                .header("If-Match", departed)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert!(matches!(
            core.detail(&employee, first.id).await,
            Err(Error::Denied)
        ));
        let employee = core
            .authenticate(&core.employee_session(&admin, person).await.unwrap())
            .await
            .unwrap();
        assert_eq!(
            patch(add.clone())
                .header("If-Match", before_disable)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::PRECONDITION_FAILED
        );
        assert!(matches!(
            core.submit(&employee, seat, "Reactivated", json!({}), "reactivated")
                .await,
            Err(Error::Denied)
        ));
        assert_eq!(
            patch(add.clone())
                .header("If-Match", group_tag)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::PRECONDITION_FAILED
        );
        let reopened = http
            .get(&group_url)
            .bearer_auth(&provision)
            .send()
            .await
            .unwrap();
        assert_eq!(
            patch(add)
                .header("If-Match", reopened.headers()["etag"].clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        let mut shorter = original.clone();
        shorter.revision += 1;
        shorter.valid_until = Utc::now() + chrono::Duration::hours(2);
        licenses.import(&issue(&issuer, &shorter)).await.unwrap();
        let end: chrono::DateTime<Utc> =
            sqlx::query_scalar("SELECT expires_at FROM managed_request_authorities WHERE id=$1")
                .bind(id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(end.timestamp(), shorter.valid_until.timestamp());
        // A queued sync read the group before the interruption. Nothing
        // edits the group during the outage, but its authority ends.
        let read = || http.get(&group_url).bearer_auth(&provision);
        let queued = read().send().await.unwrap().headers()["etag"].clone();
        sqlx::query("UPDATE managed_request_authorities SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1")
            .bind(id).execute(&pool).await.unwrap();
        assert!(matches!(
            core.submit(&employee, seat, "Expired grant", json!({}), "expired")
                .await,
            Err(Error::Denied)
        ));
        assert!(
            core.submit(&manual, seat, "Local authority", json!({}), "manual")
                .await
                .is_ok()
        );
        let mut renewed = original;
        renewed.revision = shorter.revision + 1;
        licenses.import(&issue(&issuer, &renewed)).await.unwrap();
        let snapshot = json!({"op":"replace","path":"members","value":[{"value":person}]});
        assert_eq!(
            patch(snapshot.clone())
                .header("If-Match", queued.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::PRECONDITION_FAILED
        );
        assert!(matches!(
            core.submit(&employee, seat, "Delayed sync", json!({}), "delayed-sync")
                .await,
            Err(Error::Denied)
        ));
        assert!(
            core.submit(&manual, seat, "Still local", json!({}), "local-renewal")
                .await
                .is_ok()
        );
        let current = read().send().await.unwrap().headers()["etag"].clone();
        assert_ne!(queued, current);
        assert_eq!(
            patch(json!({"op":"add","path":"members","value":[{"value":person}]}))
                .header("If-Match", current)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let renamed = patch(json!({"op":"replace","path":"displayName","value":"Renamed team"}))
            .send()
            .await
            .unwrap();
        assert_eq!(renamed.status(), StatusCode::OK);
        assert!(matches!(
            core.submit(
                &employee,
                seat,
                "Needs recheck",
                json!({}),
                "before-refresh"
            )
            .await,
            Err(Error::Denied)
        ));
        assert_eq!(
            bind().send().await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert!(
            core.submit(&employee, seat, "Reconciled grant", json!({}), "renewal")
                .await
                .is_ok()
        );
        assert_eq!(
            patch(snapshot)
                .header("If-Match", renamed.headers()["etag"].clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );

        assert_eq!(
            http.delete(&group_url)
                .bearer_auth(&provision)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        assert!(matches!(
            core.submit(&employee, seat, "Deleted group", json!({}), "deleted")
                .await,
            Err(Error::Denied)
        ));
        server.abort();
    }
}
