//! Repository-scoped PR policy and security review. A watch grants no write tool.
use crate::{
    DeliveryPolicy, Error, Human, Keyring, MergePolicy, ModelAccess, OperationAccess, Store,
    live::controls,
    work::{Tx, current_human, log},
};
use openemployee_domain::{
    canonical_json,
    guest::{branch_name, git_object},
    presets::{Preset, github},
    sha256, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;
use zeroize::Zeroizing;

mod backfill;
mod queue;
mod reports;
mod webhook;
pub use backfill::{Backfill, Page};
pub use queue::{
    Inspection, Outcome, Reading, SecurityResult, SecurityReviewPermit, SecurityReviewPreparation,
};

const CAPABILITY: &str = "governance.pull.review";
const HOOK: &str = "github.pull.watch";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Configure {
    pub seat_id: Uuid,
    pub connection: Uuid,
    pub repository_id: String,
    pub target: String,
    pub ci_config_sha256: String,
    pub minimum_approvals: u16,
    pub github: github::Policy,
    #[serde(skip_serializing)]
    pub webhook_secret: String,
}

#[derive(FromRow)]
struct Watch {
    seat_id: Uuid,
    team_id: Uuid,
    connection_id: Uuid,
    repository: String,
    repository_id: String,
    revision: i64,
    target: String,
    ci_config_sha256: String,
    minimum_approvals: i32,
    github: Json<github::Policy>,
    webhook_key: Option<Vec<u8>>,
    authorized: bool,
    paused: bool,
}

impl Watch {
    fn policy(&self, number: i32) -> DeliveryPolicy {
        DeliveryPolicy {
            connection: self.connection_id,
            change: number.to_string(),
            repository: self.repository.clone(),
            target: self.target.clone(),
            ci_config_sha256: self.ci_config_sha256.clone(),
            minimum_approvals: self.minimum_approvals as u16,
            merge: MergePolicy::Human,
            github: Some(self.github.0.clone()),
            gitlab: None,
            deploy_to: None,
            remote_agent: None,
        }
    }
}

async fn interactive(tx: &mut Tx<'_>, who: &Human) -> Result<bool, Error> {
    let admin = current_human(tx, who).await? == "admin";
    sqlx::query(
        "SELECT 1 FROM sessions WHERE session_id=$1 AND principal_id=$2
        AND revoked_at IS NULL AND expires_at>clock_timestamp() FOR SHARE",
    )
    .bind(who.session)
    .bind(who.id())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    Ok(admin)
}

async fn permitted(tx: &mut Tx<'_>, connection: Uuid) -> Result<bool, Error> {
    Ok(allows(&controls(tx).await?, connection))
}

async fn endpoint(
    tx: &mut Tx<'_>,
    connection: Uuid,
    team: Uuid,
) -> Result<(OperationAccess, String), Error> {
    let access: OperationAccess = sqlx::query_as(
        "SELECT c.id,c.endpoint,c.provider,c.secret,o.definition AS operation
        FROM connections c JOIN operations o ON o.connection_id=c.id
        WHERE c.id=$1 AND c.provider='github.delivery' AND c.enabled AND c.secret IS NOT NULL
          AND (c.team_id IS NULL OR c.team_id=$2) AND o.capability='development.change.read'
        FOR SHARE OF c,o",
    )
    .bind(connection)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    let url = crate::checked_endpoint(&access.endpoint)?;
    let repository = github::repository(url.path())
        .ok_or(Error::Denied)?
        .to_owned();
    if access.operation.0 != Preset::GithubDelivery.operations()[0]
        || !permitted(tx, connection).await?
    {
        return Err(Error::Denied);
    }
    Ok((access, repository))
}

async fn locked(tx: &mut Tx<'_>, id: Uuid) -> Result<Watch, Error> {
    let watch: Watch = sqlx::query_as(
        "SELECT w.*,a.authorized,a.paused FROM github_pull_watches w
        JOIN github_pull_authority a ON a.id=w.id
        JOIN seats s ON s.id=w.seat_id AND s.principal_id=w.principal_id AND s.role_digest=w.role_digest
        JOIN principals employee ON employee.id=s.principal_id AND employee.enabled
        JOIN principals owner ON owner.id=w.approved_by AND owner.enabled AND owner.kind='admin'
        JOIN connections c ON c.id=w.connection_id AND c.enabled
        WHERE w.id=$1 AND w.state='active' AND s.policy_revision=w.policy_revision
        FOR SHARE OF w,s,employee,owner,c",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::Denied)?;
    if !watch.authorized || !permitted(tx, watch.connection_id).await? {
        return Err(Error::Denied);
    }
    Ok(watch)
}

async fn views(
    tx: &mut Tx<'_>,
    who: &Human,
    admin: bool,
    id: Option<Uuid>,
) -> Result<Vec<Value>, Error> {
    let rows: Vec<Value> = sqlx::query_scalar("SELECT jsonb_build_object(
            'id',w.id,'revision',w.revision,'seat_id',w.seat_id,'seat_name',a.seat_name,
            'connection',w.connection_id,'repository',w.repository,'repository_id',w.repository_id,
            'target',w.target,'ci_config_sha256',w.ci_config_sha256,'minimum_approvals',w.minimum_approvals,
            'github',w.github,'created_at',w.created_at,'state',CASE
              WHEN w.state='active' AND (NOT a.authorized OR a.paused) THEN 'paused' ELSE w.state END)
         FROM github_pull_watches w JOIN github_pull_authority a ON a.id=w.id
         WHERE ($1::uuid IS NULL OR w.id=$1) AND ($2 OR EXISTS (
            SELECT 1 FROM memberships m WHERE m.team_id=w.team_id AND m.principal_id=$3 AND m.role IN ('owner','reviewer')))
         ORDER BY w.created_at DESC,w.id DESC LIMIT 1000")
        .bind(id).bind(admin).bind(who.id()).fetch_all(&mut **tx).await?;
    let rules = controls(tx).await?;
    let mut rows = rows;
    for row in &mut rows {
        let connection: Uuid = serde_json::from_value(row["connection"].clone())?;
        if row["state"] == "active" && !allows(&rules, connection) {
            row["state"] = json!("paused");
        }
    }
    Ok(rows)
}

fn enabled(rules: &openemployee_domain::controls::CompanyControls) -> bool {
    [CAPABILITY, "development.change.read"]
        .into_iter()
        .all(|name| rules.allows_effect(name) && !rules.require_review.contains(name))
}

// None disables the queue. An empty exclusion list allows every authorized watch.
pub(crate) fn queue_exclusions(
    rules: &openemployee_domain::controls::CompanyControls,
) -> Option<Vec<&str>> {
    enabled(rules).then(|| {
        rules
            .deny_model_sources
            .iter()
            .map(String::as_str)
            .collect()
    })
}

fn allows(rules: &openemployee_domain::controls::CompanyControls, connection: Uuid) -> bool {
    enabled(rules) && rules.allows_source(&format!("connection.{}", connection.simple()))
}

impl Store {
    pub async fn configure_pull_watch(
        &self,
        who: &Human,
        mut input: Configure,
        request: &str,
        key: &Keyring,
    ) -> Result<(Value, bool), Error> {
        let secret = Zeroizing::new(std::mem::take(&mut input.webhook_secret));
        if !valid_id(request)
            || !github::node_id(&input.repository_id)
            || !branch_name(&input.target)
            || !input.github.valid()
            || !(1..=100).contains(&input.minimum_approvals)
            || input.ci_config_sha256.len() != 64
            || !git_object(&input.ci_config_sha256)
            || !(32..=256).contains(&secret.len())
            || !secret.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(Error::Invalid("repository watch policy or signing key"));
        }
        let mut tx = self.postgres().begin().await?;
        if !interactive(&mut tx, who).await? {
            return Err(Error::Denied);
        }
        let (team,principal,role,revision):(Uuid,Uuid,String,i64)=sqlx::query_as(
            "SELECT s.team_id,s.principal_id,s.role_digest,s.policy_revision FROM seats s
            JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            JOIN principals p ON p.id=s.principal_id
            WHERE s.id=$1 AND s.mode IN ('supervised','autonomous') AND p.enabled
              AND NOT s.paused AND NOT s.release_pending AND r.pack->'capabilities' ? $2 FOR SHARE OF s,p")
            .bind(input.seat_id).bind(CAPABILITY).fetch_optional(&mut *tx).await?.ok_or(Error::Denied)?;
        let (_, repository) = endpoint(&mut tx, input.connection, team).await?;
        let digest = sha256(&canonical_json(&json!([
            input,
            principal,
            role,
            revision,
            sha256(secret.as_bytes())
        ])));
        let id = Uuid::new_v4();
        let encrypted = key.seal_extension(HOOK, id, &secret)?;
        let inserted=sqlx::query("INSERT INTO github_pull_watches(id,seat_id,team_id,principal_id,role_digest,
             policy_revision,approved_by,connection_id,repository,repository_id,target,ci_config_sha256,
             minimum_approvals,github,webhook_key,request_key,request_digest)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17) ON CONFLICT DO NOTHING")
             .bind(id).bind(input.seat_id).bind(team).bind(principal).bind(role).bind(revision).bind(who.id())
             .bind(input.connection).bind(repository).bind(input.repository_id).bind(input.target).bind(input.ci_config_sha256)
             .bind(i32::from(input.minimum_approvals)).bind(Json(input.github)).bind(encrypted).bind(request).bind(&digest)
             .execute(&mut *tx).await?.rows_affected()==1;
        let id = if inserted {
            log(
                &mut tx,
                who.id(),
                None,
                "github.watch_granted",
                json!({"watch":id,"seat":input.seat_id}),
            )
            .await?;
            id
        } else {
            sqlx::query_scalar(
                "SELECT id FROM github_pull_watches WHERE approved_by=$1 AND request_key=$2
                AND request_digest=$3 AND state='active' FOR SHARE",
            )
            .bind(who.id())
            .bind(request)
            .bind(digest)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("this watch or request key already exists"))?
        };
        let watch = views(&mut tx, who, true, Some(id))
            .await?
            .pop()
            .ok_or(Error::NotFound)?;
        tx.commit().await?;
        Ok((watch, inserted))
    }

    pub async fn revoke_pull_watch(
        &self,
        who: &Human,
        id: Uuid,
        revision: i64,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        if !interactive(&mut tx, who).await? {
            return Err(Error::Denied);
        }
        sqlx::query(
            "UPDATE github_pull_watches SET state='revoked',webhook_key=NULL,revision=revision+1
            WHERE id=$1 AND revision=$2 AND state<>'revoked' RETURNING id",
        )
        .bind(id)
        .bind(revision)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("watch changed"))?;
        sqlx::query("UPDATE github_pull_reviews SET generation=generation+1,lease=NULL,lease_until=NULL,
            next_check_at=NULL,state='unavailable',reason='revoked',evidence=NULL WHERE watch_id=$1")
            .bind(id).execute(&mut *tx).await?;
        log(
            &mut tx,
            who.id(),
            None,
            "github.watch_revoked",
            json!({"watch":id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn pull_reviews(
        &self,
        who: &Human,
        id: Uuid,
        before: Option<i32>,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = interactive(&mut tx, who).await?;
        let watch = views(&mut tx, who, admin, Some(id))
            .await?
            .pop()
            .ok_or(Error::NotFound)?;
        let active = watch["state"] == "active";
        let source_allowed = controls(&mut tx).await?.allows_source("github.pull.diff");
        // Reviewing a pull request does not itself grant access to team spend.
        let costs = admin || sqlx::query(
            "SELECT m.team_id FROM memberships m JOIN github_pull_watches w ON w.team_id=m.team_id
             WHERE w.id=$1 AND m.principal_id=$2 AND m.role='owner' FOR SHARE OF m"
        ).bind(id).bind(who.id()).fetch_optional(&mut *tx).await?.is_some();
        let mut rows: Vec<Value> = sqlx::query_scalar(include_str!("reports.sql"))
            .bind(id)
            .bind(before)
            .bind(active)
            .bind(costs)
            .bind(source_allowed)
            .fetch_all(&mut *tx)
            .await?;
        let next = (rows.len() > 50).then(|| rows[49]["number"].clone());
        rows.truncate(50);
        for row in &mut rows {
            reports::check_shape(&mut row["security"]);
        }
        if admin {
            log(
                &mut tx,
                who.id(),
                None,
                "admin.pull_reviews_inspected",
                json!({"watch":id}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(json!({"watch":watch,"items":rows,"next":next}))
    }
    pub async fn pull_watches(&self, who: &Human) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = interactive(&mut tx, who).await?;
        let items = views(&mut tx, who, admin, None).await?;
        let mut seats: Vec<Value> = Vec::new();
        let mut connections = Vec::new();
        if admin {
            seats=sqlx::query_scalar("SELECT jsonb_build_object('id',s.id,'name',s.name,'team_id',s.team_id,'paused',s.paused)
                FROM seats s JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
                JOIN principals p ON p.id=s.principal_id
                WHERE s.mode IN ('supervised','autonomous') AND p.enabled AND NOT s.release_pending
                AND r.pack->'capabilities' ? $1 ORDER BY s.name,s.id LIMIT 1000")
                .bind(CAPABILITY).fetch_all(&mut *tx).await?;
            let sites: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
                "SELECT id,label,endpoint,team_id FROM connections WHERE provider='github.delivery'
                 AND enabled AND secret IS NOT NULL ORDER BY label,id LIMIT 1000",
            )
            .fetch_all(&mut *tx)
            .await?;
            for (id, label, site, team_id) in sites {
                if let Some(repository) = github::repository(crate::checked_endpoint(&site)?.path())
                {
                    connections.push(
                        json!({"id":id,"label":label,"team_id":team_id,"repository":repository}),
                    );
                }
            }
            log(
                &mut tx,
                who.id(),
                None,
                "admin.pull_watches_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(json!({"admin":admin,"items":items,"seats":seats,"connections":connections}))
    }
}
