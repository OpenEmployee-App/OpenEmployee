use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use chrono::{DateTime, Utc};
use openemployee_domain::sha256;
use openemployee_store::Store;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection, PgPool};
use uuid::Uuid;

use crate::licenses::Licenses;

mod groups;

#[cfg(test)]
mod audit;
#[cfg(test)]
mod lifecycle;

const USER: &str = "urn:ietf:params:scim:schemas:core:2.0:User";
const LIST: &str = "urn:ietf:params:scim:api:messages:2.0:ListResponse";
const ERROR: &str = "urn:ietf:params:scim:api:messages:2.0:Error";
const PATCH: &str = "urn:ietf:params:scim:api:messages:2.0:PatchOp";

#[derive(Clone)]
pub struct Directory {
    pool: PgPool,
    licenses: Licenses,
}

#[derive(FromRow)]
struct Person {
    id: Uuid,
    external_id: String,
    user_name: String,
    display_name: String,
    enabled: bool,
    version: Uuid,
}

impl Person {
    fn resource(self, grant: DirectoryGrant) -> Value {
        json!({
            "schemas":[USER],"id":self.id,"externalId":self.external_id,"userName":self.user_name,
            "displayName":self.display_name,"active":self.enabled,
            "meta":{"resourceType":"User","version":grant.etag(self.version)}
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateUser {
    schemas: Vec<String>,
    external_id: String,
    user_name: String,
    display_name: Option<String>,
    #[serde(default = "active")]
    active: bool,
}

fn active() -> bool {
    true
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Page {
    filter: Option<String>,
    start_index: Option<i64>,
    count: Option<i64>,
}

#[derive(Deserialize)]
struct PatchUser {
    schemas: Vec<String>,
    #[serde(rename = "Operations")]
    operations: Vec<Change>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    op: String,
    path: Option<String>,
    value: Value,
}

struct ScimError(StatusCode, &'static str);

impl IntoResponse for ScimError {
    fn into_response(self) -> Response {
        scim_response(
            self.0,
            json!({"schemas":[ERROR],"status":self.0.as_u16().to_string(),"detail":self.1}),
        )
    }
}

fn scim_response(status: StatusCode, resource: Value) -> Response {
    let version = resource
        .pointer("/meta/version")
        .and_then(Value::as_str)
        .and_then(|tag| tag.parse().ok());
    let mut response = (
        status,
        [
            (header::CONTENT_TYPE, "application/scim+json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Json(resource),
    )
        .into_response();
    if let Some(version) = version {
        response.headers_mut().insert(header::ETAG, version);
    }
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DirectoryGrant {
    license_id: Uuid,
    revision: i64,
    until: DateTime<Utc>,
}

#[derive(Clone, Copy)]
struct DirectoryAccess {
    actor: Uuid,
    epoch: Uuid,
    grant: DirectoryGrant,
}

enum Operation {
    Read,
    Write,
}

async fn actor_epoch(conn: &mut PgConnection, actor: Uuid) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT identity_revision FROM principals
         WHERE id=$1 AND enabled AND kind='agent' FOR SHARE",
    )
    .bind(actor)
    .fetch_optional(conn)
    .await
}

impl DirectoryGrant {
    // A queued snapshot must be read again when the effective term changes,
    // even if the underlying membership never changed during the outage.
    fn etag(self, version: impl std::fmt::Display) -> String {
        let input = format!("oe:scim:v1:{}:{}:{version}", self.license_id, self.revision);
        format!("\"{}\"", sha256(input.as_bytes()))
    }

    async fn recheck(self, site: &Directory, conn: &mut PgConnection) -> Result<(), ScimError> {
        if self != site.grant(conn).await? {
            return Err(ScimError(
                StatusCode::CONFLICT,
                "Directory term changed during provisioning. Fetch and reconcile current state.",
            ));
        }
        Ok(())
    }
}

enum DirectoryEdit {
    Employee { enable: bool },
    Group { grants: bool },
    DeleteGroup,
}

impl DirectoryAccess {
    // Called after locking the client and target, before any business write.
    // A refusal commits only its redacted history row and its audit projection.
    async fn check_version<'a>(
        self,
        site: &Directory,
        mut tx: sqlx::Transaction<'a, sqlx::Postgres>,
        headers: &HeaderMap,
        version: impl std::fmt::Display,
        edit: DirectoryEdit,
    ) -> Result<sqlx::Transaction<'a, sqlx::Postgres>, ScimError> {
        let mut tags = headers.get_all(header::IF_MATCH).iter();
        let (event, denied) = match tags.next() {
            None => {
                let event = match edit {
                    DirectoryEdit::Employee { enable: true } => "scim.employee_version_required",
                    DirectoryEdit::Group { grants: true } => "scim.group_version_required",
                    _ => return Ok(tx),
                };
                (
                    event,
                    ScimError(
                        StatusCode::PRECONDITION_REQUIRED,
                        "Use the current resource ETag in If-Match.",
                    ),
                )
            }
            Some(v)
                if tags.next().is_none() && v.as_bytes() == self.grant.etag(version).as_bytes() =>
            {
                return Ok(tx);
            }
            _ => {
                let event = match edit {
                    DirectoryEdit::Employee { .. } => "scim.employee_version_rejected",
                    DirectoryEdit::Group { .. } => "scim.group_version_rejected",
                    DirectoryEdit::DeleteGroup => "scim.group_delete_version_rejected",
                };
                (event, stale())
            }
        };
        sqlx::query("INSERT INTO history(actor_id,event) VALUES($1,$2)")
            .bind(self.actor)
            .bind(event)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        self.grant.recheck(site, &mut tx).await?;
        tx.commit().await.map_err(db)?;
        Err(denied)
    }
}

fn stale() -> ScimError {
    ScimError(
        StatusCode::PRECONDITION_FAILED,
        "Directory resource or term changed. Fetch and reconcile current state.",
    )
}

fn db(_: sqlx::Error) -> ScimError {
    ScimError(
        StatusCode::SERVICE_UNAVAILABLE,
        "Directory storage is unavailable.",
    )
}
fn input(_: impl std::fmt::Debug) -> ScimError {
    ScimError(StatusCode::BAD_REQUEST, "Unsupported SCIM request.")
}
fn not_found() -> ScimError {
    ScimError(StatusCode::NOT_FOUND, "User not found in this directory.")
}

impl Directory {
    pub async fn open(pool: PgPool, licenses: Licenses) -> anyhow::Result<Self> {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS oe_scim_client (
            singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
            actor_id uuid NOT NULL REFERENCES principals(id),
            token_hash text NOT NULL
        );
        CREATE TABLE IF NOT EXISTS oe_scim_users (
            id uuid PRIMARY KEY REFERENCES principals(id),
            external_id text NOT NULL UNIQUE,
            user_name text NOT NULL
        );
        CREATE UNIQUE INDEX IF NOT EXISTS oe_scim_user_name ON oe_scim_users (lower(user_name));
        ALTER TABLE oe_scim_users ADD COLUMN IF NOT EXISTS version uuid NOT NULL DEFAULT gen_random_uuid();
        ",
        )
        .execute(&mut *tx)
        .await?;
        sqlx::raw_sql(groups::SCHEMA).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(Self { pool, licenses })
    }

    pub async fn rotate(&self) -> anyhow::Result<String> {
        let expected = self.licenses.require().await?;
        let token = format!(
            "oe_scim_{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        let mut tx = self.pool.begin().await?;
        let actor: Option<Uuid> =
            sqlx::query_scalar("SELECT actor_id FROM oe_scim_client WHERE singleton FOR UPDATE")
                .fetch_optional(&mut *tx)
                .await?;
        let actor = match actor {
            Some(id) => {
                anyhow::ensure!(
                    actor_epoch(&mut tx, id).await?.is_some(),
                    "Directory provisioning requires its active service identity."
                );
                id
            }
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO principals(id,name,kind) VALUES($1,'SCIM provisioning','agent')",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                id
            }
        };
        sqlx::query(
            "INSERT INTO oe_scim_client(actor_id,token_hash) VALUES($1,$2)
            ON CONFLICT(singleton) DO UPDATE SET token_hash=excluded.token_hash",
        )
        .bind(actor)
        .bind(sha256(token.as_bytes()))
        .execute(&mut *tx)
        .await?;
        // Provisioning may have held the client row across a correction,
        // expiry or scheduled activation. Never replace the verifier then.
        let (license_id, revision, _) = self.licenses.managed_identity_grant(&mut tx).await?;
        anyhow::ensure!(
            (license_id, revision) == (expected.license_id, i64::from(expected.revision)),
            "The signed term changed. Recheck provisioning before rotating the credential."
        );
        tx.commit().await?;
        Ok(token)
    }

    fn routes(self) -> Router {
        Router::new()
            .route("/api/v1/scim/v2/Users", get(list).post(create))
            .route("/api/v1/scim/v2/Users/{id}", get(retrieve).patch(change))
            .route("/api/v1/scim/v2/ServiceProviderConfig", get(features))
            .merge(groups::scim_routes())
            .layer(DefaultBodyLimit::max(65_536))
            .with_state(self)
    }

    async fn grant(&self, conn: &mut PgConnection) -> Result<DirectoryGrant, ScimError> {
        let (license_id, revision, until) = self
            .licenses
            .managed_identity_grant(conn)
            .await
            .map_err(|_| {
                ScimError(
                    StatusCode::FORBIDDEN,
                    "Directory provisioning requires a current Enterprise entitlement.",
                )
            })?;
        Ok(DirectoryGrant {
            license_id,
            revision,
            until,
        })
    }

    // Keep the same client, actor and signed term through the entire request.
    // Every roster mutation and credential rotation takes the client first.
    async fn authorize(
        &self,
        conn: &mut PgConnection,
        headers: &HeaderMap,
        operation: Operation,
    ) -> Result<DirectoryAccess, ScimError> {
        let hash = credential_hash(headers)?;
        let query = match operation {
            Operation::Read => {
                "SELECT actor_id FROM oe_scim_client WHERE singleton AND token_hash=$1 FOR SHARE"
            }
            Operation::Write => {
                "SELECT actor_id FROM oe_scim_client WHERE singleton AND token_hash=$1 FOR UPDATE"
            }
        };
        let actor = sqlx::query_scalar(query)
            .bind(hash)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?
            .ok_or_else(directory_unauthorized)?;
        let epoch = actor_epoch(conn, actor)
            .await
            .map_err(db)?
            .ok_or_else(directory_unauthorized)?;
        let grant = self.grant(conn).await?;
        Ok(DirectoryAccess {
            actor,
            epoch,
            grant,
        })
    }

    async fn authenticate(&self, headers: &HeaderMap) -> Result<DirectoryGrant, ScimError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let access = self.authorize(&mut tx, headers, Operation::Read).await?;
        tx.commit().await.map_err(db)?;
        Ok(access.grant)
    }
}

fn directory_unauthorized() -> ScimError {
    ScimError(
        StatusCode::UNAUTHORIZED,
        "A current directory credential is required.",
    )
}

fn credential_hash(headers: &HeaderMap) -> Result<String, ScimError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|v| v.len() <= 100)
        .ok_or_else(directory_unauthorized)?;
    Ok(sha256(token.as_bytes()))
}

pub async fn mount(core: Store, licenses: Licenses) -> anyhow::Result<Router> {
    let directory = Directory::open(core.postgres().clone(), licenses).await?;
    Ok(directory
        .clone()
        .routes()
        .merge(groups::admin_routes(core, directory)))
}

fn clean(text: &str, max: usize) -> bool {
    !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

fn filter(raw: Option<&str>) -> Result<(Option<String>, Option<String>), ScimError> {
    let Some(raw) = raw else {
        return Ok((None, None));
    };
    let operation = raw.split_once(" eq ").ok_or_else(|| input(()))?;
    let value: String = serde_json::from_str(operation.1).map_err(input)?;
    if !clean(&value, 256) {
        return Err(input(()));
    }
    match operation.0 {
        "userName" => Ok((Some(value), None)),
        "externalId" => Ok((None, Some(value))),
        _ => Err(input(())),
    }
}

async fn features(
    State(site): State<Directory>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    site.authenticate(&headers).await?;
    Ok(scim_response(
        StatusCode::OK,
        json!({
            "schemas":["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
            "patch":{"supported":true},"bulk":{"supported":false,"maxOperations":0,"maxPayloadSize":0},
            "filter":{"supported":true,"maxResults":100},"changePassword":{"supported":false},
            "sort":{"supported":false},"etag":{"supported":true},
            "authenticationSchemes":[{"type":"oauthbearertoken","name":"Bearer token","description":"Installation directory credential","primary":true}]
        }),
    ))
}

async fn get_user(conn: &mut PgConnection, id: Uuid) -> Result<Person, ScimError> {
    sqlx::query_as(
        "SELECT p.id,u.external_id,u.user_name,p.name AS display_name,p.enabled,u.version
        FROM oe_scim_users u JOIN principals p ON p.id=u.id WHERE p.id=$1",
    )
    .bind(id)
    .fetch_optional(conn)
    .await
    .map_err(db)?
    .ok_or_else(not_found)
}

async fn retrieve(
    State(site): State<Directory>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Response, ScimError> {
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Read).await?;
    let person = get_user(&mut tx, id).await?;
    access.grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    Ok(scim_response(StatusCode::OK, person.resource(access.grant)))
}

async fn list(
    State(site): State<Directory>,
    headers: HeaderMap,
    Query(page): Query<Page>,
) -> Result<Response, ScimError> {
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Read).await?;
    let (username, external) = filter(page.filter.as_deref())?;
    let offset = page.start_index.unwrap_or(1).max(1).saturating_sub(1);
    let count = page.count.unwrap_or(50).clamp(0, 100);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oe_scim_users WHERE
        ($1::text IS NULL OR lower(user_name)=lower($1)) AND ($2::text IS NULL OR external_id=$2)",
    )
    .bind(&username)
    .bind(&external)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    let page:Vec<Person>=sqlx::query_as("SELECT p.id,u.external_id,u.user_name,p.name AS display_name,p.enabled,u.version
        FROM oe_scim_users u JOIN principals p ON p.id=u.id WHERE
        ($1::text IS NULL OR lower(u.user_name)=lower($1)) AND ($2::text IS NULL OR u.external_id=$2)
        ORDER BY u.user_name,u.id LIMIT $3 OFFSET $4")
        .bind(&username).bind(&external).bind(count).bind(offset).fetch_all(&mut *tx).await.map_err(db)?;
    access.grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    let result: Vec<_> = page
        .into_iter()
        .map(|person| person.resource(access.grant))
        .collect();
    Ok(scim_response(
        StatusCode::OK,
        json!({"schemas":[LIST],"totalResults":total,
        "startIndex":offset+1,"itemsPerPage":result.len(),"Resources":result}),
    ))
}

async fn create(
    State(site): State<Directory>,
    headers: HeaderMap,
    Json(body): Json<CreateUser>,
) -> Result<Response, ScimError> {
    if !body.schemas.iter().any(|s| s == USER)
        || !clean(&body.external_id, 256)
        || !clean(&body.user_name, 160)
    {
        return Err(input(()));
    }
    let display = body.display_name.unwrap_or_else(|| body.user_name.clone());
    if !clean(&display, 160) {
        return Err(input(()));
    }
    let id = Uuid::new_v4();
    let mut tx = site.pool.begin().await.map_err(db)?;
    let DirectoryAccess { actor, grant, .. } =
        site.authorize(&mut tx, &headers, Operation::Write).await?;
    sqlx::query("INSERT INTO principals(id,name,kind,enabled) VALUES($1,$2,'employee',$3)")
        .bind(id)
        .bind(&display)
        .bind(body.active)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    let version: Uuid = sqlx::query_scalar(
        "INSERT INTO oe_scim_users(id,external_id,user_name)
        VALUES($1,$2,$3) ON CONFLICT DO NOTHING RETURNING version",
    )
    .bind(id)
    .bind(&body.external_id)
    .bind(&body.user_name)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or(ScimError(
        StatusCode::CONFLICT,
        "An employee with that directory identity already exists.",
    ))?;
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'scim.employee_provisioned',jsonb_build_object('id',$2::uuid))")
        .bind(actor).bind(id).execute(&mut *tx).await.map_err(db)?;
    grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    let out = Person {
        id,
        version,
        external_id: body.external_id,
        user_name: body.user_name,
        display_name: display,
        enabled: body.active,
    };
    Ok(scim_response(StatusCode::CREATED, out.resource(grant)))
}

async fn change(
    State(site): State<Directory>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(patch): Json<PatchUser>,
) -> Result<Response, ScimError> {
    if !patch.schemas.iter().any(|s| s == PATCH) || patch.operations.len() != 1 {
        return Err(input(()));
    }
    let delta = &patch.operations[0];
    if !delta.op.eq_ignore_ascii_case("replace") {
        return Err(input(()));
    }
    let enabled = match delta.path.as_deref() {
        Some(path) if path.eq_ignore_ascii_case("active") => {
            delta.value.as_bool().ok_or_else(|| input(()))?
        }
        None if delta.value.as_object().is_some_and(|v| v.len() == 1) => {
            delta.value["active"].as_bool().ok_or_else(|| input(()))?
        }
        _ => return Err(input(())),
    };
    let mut tx = site.pool.begin().await.map_err(db)?;
    let access = site.authorize(&mut tx, &headers, Operation::Write).await?;
    let DirectoryAccess { actor, grant, .. } = access;
    let mut person: Person = sqlx::query_as(
        "SELECT p.id,u.external_id,u.user_name,p.name AS display_name,p.enabled,u.version
         FROM oe_scim_users u JOIN principals p ON p.id=u.id
         WHERE u.id=$1 AND p.kind='employee' FOR UPDATE OF u,p",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    .ok_or_else(not_found)?;
    let mut tx = access
        .check_version(
            &site,
            tx,
            &headers,
            person.version,
            DirectoryEdit::Employee { enable: enabled },
        )
        .await?;
    person.version = sqlx::query_scalar(
        "UPDATE oe_scim_users SET version=gen_random_uuid() WHERE id=$1 RETURNING version",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    if !enabled || !person.enabled {
        groups::remove_employee(&mut tx, id).await?;
    }
    if enabled && !person.enabled {
        // A pre-departure add may target a group the employee never joined.
        // Rotate the directory actor's roster epoch, not every group row.
        sqlx::query(
            "UPDATE principals SET identity_revision=gen_random_uuid()
            WHERE id=$1 AND kind='agent' RETURNING id",
        )
        .bind(actor)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    }
    person.enabled = enabled;
    let changed = sqlx::query(
        "UPDATE principals p SET enabled=$2 FROM oe_scim_users u
        WHERE u.id=$1 AND p.id=u.id AND p.kind='employee'",
    )
    .bind(id)
    .bind(enabled)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    if changed.rows_affected() != 1 {
        return Err(not_found());
    }
    if !enabled {
        sqlx::query("UPDATE sessions SET revoked_at=clock_timestamp() WHERE principal_id=$1 AND revoked_at IS NULL")
            .bind(id).execute(&mut *tx).await.map_err(db)?;
    }
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'scim.employee_activation_changed',jsonb_build_object('id',$2::uuid,'active',$3::bool))")
        .bind(actor).bind(id).bind(enabled).execute(&mut *tx).await.map_err(db)?;
    grant.recheck(&site, &mut tx).await?;
    tx.commit().await.map_err(db)?;
    Ok(scim_response(StatusCode::OK, person.resource(grant)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entitlement::tests::{claims, issue, signer};

    #[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
    #[ignore = "requires a disposable Postgres cluster"]
    async fn active_entitlement_can_provision_then_deactivate_an_employee(pool: PgPool) {
        let core = Store::from_pool(pool.clone()).await.unwrap();
        let recovery = core
            .bootstrap("Directory fixture", "Recovery admin")
            .await
            .unwrap();
        let admin = core.authenticate(&recovery).await.unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let directory = Directory::open(pool.clone(), licenses.clone())
            .await
            .unwrap();
        assert!(directory.rotate().await.is_err());
        let org = licenses.status().await.unwrap().organization_id;
        let mut term = claims(org, chrono::Utc::now());
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        let token = directory.rotate().await.unwrap();
        let router = directory.clone().routes();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/api/v1/scim/v2/Users",
            listener.local_addr().unwrap()
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();

        let user = json!({"schemas":[USER],"externalId":"entra-fixture","userName":"employee@example.com","displayName":"Employee"});
        assert_eq!(
            client
                .post(&endpoint)
                .json(&user)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let created = client
            .post(&endpoint)
            .bearer_auth(&token)
            .json(&user)
            .send()
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let info: Value = created.json().await.unwrap();
        let id = Uuid::parse_str(info["id"].as_str().unwrap()).unwrap();
        let session = core.employee_session(&admin, id).await.unwrap();
        assert!(core.authenticate(&session).await.is_ok());
        let list = client
            .get(&endpoint)
            .bearer_auth(&token)
            .query(&[("filter", "externalId eq \"entra-fixture\"")])
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(list["totalResults"], 1);

        let deactivate = json!({"schemas":[PATCH],"Operations":[{"op":"Replace","path":"active","value":false}]});
        let denied = client
            .patch(format!("{endpoint}/{}", admin.id()))
            .bearer_auth(&token)
            .json(&deactivate)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
        let result = client
            .patch(format!("{endpoint}/{id}"))
            .bearer_auth(&token)
            .json(&deactivate)
            .send()
            .await
            .unwrap();
        assert_eq!(result.status(), StatusCode::OK);
        assert!(core.authenticate(&session).await.is_err());
        assert!(core.authenticate(&recovery).await.is_ok());
        let queued = result.headers()["etag"].clone();
        let read = || client.get(format!("{endpoint}/{id}")).bearer_auth(&token);
        let reactivate = || {
            client.patch(format!("{endpoint}/{id}")).bearer_auth(&token)
                .json(&json!({"schemas":[PATCH],"Operations":[{"op":"replace","path":"active","value":true}]}))
        };
        let mut pending = term.clone();
        pending.revision += 1;
        pending.valid_from = term.valid_until;
        pending.valid_until = term.valid_until + chrono::Duration::days(30);
        licenses.import(&issue(&issuer, &pending)).await.unwrap();
        assert_eq!(read().send().await.unwrap().headers()["etag"], queued);
        term.revision = pending.revision + 1;
        term.valid_until = chrono::Utc::now() + chrono::Duration::hours(2);
        licenses.import(&issue(&issuer, &term)).await.unwrap();
        assert_eq!(
            reactivate()
                .header("If-Match", queued.clone())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::PRECONDITION_FAILED
        );
        let current = read().send().await.unwrap();
        assert_ne!(current.headers()["etag"], queued);
        let tag = current.headers()["etag"].clone();
        assert_eq!(current.json::<Value>().await.unwrap()["active"], false);
        assert_eq!(
            reactivate()
                .header("If-Match", tag)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert!(core.authenticate(&session).await.is_err());
        assert!(core.authenticate(&recovery).await.is_ok());
        sqlx::query("DELETE FROM oe_entitlements")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            client
                .post(&endpoint)
                .bearer_auth(&token)
                .json(&user)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert!(core.authenticate(&recovery).await.is_ok());
        server.abort();
    }
}
