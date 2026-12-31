//! Scoped coauthoring for one existing interview. No team membership or app
//! permission is created or borrowed by an invitation.
use crate::{api, licenses::Licenses};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use chrono::{DateTime, Utc};
use openemployee_store::{
    Store,
    onboarding::{InterviewAnswer, Topic, Workbook},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Postgres, Transaction, types::Json as DbJson};
use uuid::Uuid;

mod contributions;
mod review;
#[cfg(test)]
mod tests;
use review::{ReviewStatus, contributed, review_status};

type Tx<'a> = Transaction<'a, Postgres>;
type Result<T> = std::result::Result<T, StatusCode>;
fn db(_: sqlx::Error) -> StatusCode {
    StatusCode::SERVICE_UNAVAILABLE
}

#[derive(Clone)]
struct Site {
    core: Store,
    licenses: Licenses,
}

#[derive(FromRow)]
struct Session {
    id: Uuid,
    editor_id: Uuid,
    team_id: Uuid,
    revision: i64,
    state: DbJson<Workbook>,
}

#[derive(FromRow)]
struct Access {
    id: Option<Uuid>,
    expires_at: Option<chrono::DateTime<chrono::Utc>>,
    permission: String,
    source_bindings: Option<Value>,
    topics: Option<DbJson<Vec<Topic>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    revision: i64,
    invitation_id: Option<Uuid>,
    request_id: Uuid,
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Invite {
        participant: Uuid,
        permission: Permission,
        minutes: i32,
        topics: Option<Vec<Topic>>,
    },
    Revoke {
        invitation: Uuid,
    },
    Answer {
        answers: Vec<InterviewAnswer>,
        #[serde(default)]
        correct: bool,
    },
    Revise {
        entry: usize,
        guidance: String,
        resolve_gap: Option<usize>,
    },
    Review {
        digest: String,
        approve: bool,
        note: String,
    },
    Publish {
        digest: String,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Permission {
    Coauthor,
    SubjectExpert,
    QuestionExpert,
    Reviewer,
    Publisher,
}
impl Permission {
    fn name(self) -> &'static str {
        match self {
            Self::Coauthor => "coauthor",
            Self::SubjectExpert => "subject_expert",
            Self::QuestionExpert => "question_expert",
            Self::Reviewer => "reviewer",
            Self::Publisher => "publisher",
        }
    }
}

impl Site {
    async fn actor(&self, headers: &HeaderMap) -> Result<(Uuid, Vec<u8>)> {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|s| s.strip_prefix("Bearer "))
            .ok_or(StatusCode::UNAUTHORIZED)?;
        let human = self
            .core
            .authenticate(token)
            .await
            .map_err(|_| StatusCode::UNAUTHORIZED)?;
        Ok((human.id(), Sha256::digest(token.as_bytes()).to_vec()))
    }

    async fn begin(&self) -> Result<Tx<'static>> {
        let mut tx = self.core.postgres().begin().await.map_err(db)?;
        self.licenses
            .managed_grants_until(&mut tx)
            .await
            .map_err(api::error)?;
        Ok(tx)
    }
}

// A request can wait behind another author. Recheck the original sign-in
// inside the transaction before returning private content or accepting work.
async fn current_login(tx: &mut Tx<'_>, actor: Uuid, digest: &[u8]) -> Result<()> {
    sqlx::query(
        "SELECT 1 FROM principals p JOIN sessions s ON s.principal_id=p.id
         WHERE p.id=$1 AND p.enabled AND p.kind IN ('employee','admin') AND s.digest=$2
         AND s.revoked_at IS NULL AND s.expires_at>clock_timestamp() AND local_session_eligible(s)
         FOR SHARE OF p,s",
    )
    .bind(actor)
    .bind(digest)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?
    .ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(())
}

async fn lock_session(tx: &mut Tx<'_>, id: Uuid) -> Result<Session> {
    // If another author commits while we wait, the revision they inserted
    // is visible only to a fresh statement under READ COMMITTED.
    sqlx::query("SELECT id FROM onboarding_sessions WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
        .ok_or(StatusCode::NOT_FOUND)?;
    let session=sqlx::query_as::<_,Session>("SELECT s.id,s.editor_id,s.team_id,s.revision,r.state
        FROM onboarding_sessions s JOIN onboarding_revisions r ON r.session_id=s.id AND r.revision=s.revision
        JOIN principals e ON e.id=s.editor_id AND e.enabled AND e.kind IN ('admin','employee')
        WHERE s.id=$1 FOR SHARE OF e")
        .bind(id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(StatusCode::NOT_FOUND)?;
    let owner:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM principals WHERE id=$1 AND kind='admin')
        OR EXISTS(SELECT 1 FROM memberships WHERE team_id=$2 AND principal_id=$1 AND role='owner' FOR SHARE)")
        .bind(session.editor_id).bind(session.team_id).fetch_one(&mut **tx).await.map_err(db)?;
    if !owner || session.state.setup.team_id != session.team_id {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(session)
}

async fn permission(tx: &mut Tx<'_>, s: &Session, actor: Uuid) -> Result<Access> {
    if actor == s.editor_id {
        return Ok(Access {
            id: None,
            expires_at: None,
            permission: "editor".into(),
            source_bindings: None,
            topics: None,
        });
    }
    // lock_session serializes grants and revocations in both invitation stores.
    sqlx::query_as("SELECT i.id,i.expires_at,i.permission,i.source_bindings,i.topics FROM oe_interview_access i
        JOIN principals p ON p.id=i.participant_id AND p.enabled AND p.kind IN ('employee','admin')
        JOIN principals e ON e.id=i.granted_by AND e.id=$3
        WHERE i.session_id=$1 AND p.id=$2 AND i.expires_at>clock_timestamp() AND i.revoked_at IS NULL
        AND i.participant_revision=p.identity_revision AND i.editor_revision=e.identity_revision
        AND (i.permission<>'publisher' OR p.kind='admin') FOR SHARE OF p")
        .bind(s.id).bind(actor).bind(s.editor_id).fetch_optional(&mut **tx).await.map_err(db)?.ok_or(StatusCode::NOT_FOUND)
}

// The owner must retain the exact bindings used for research. Participants
// must independently see every source, including those not ultimately cited.
async fn accessible(
    tx: &mut Tx<'_>,
    s: &Session,
    actor: Uuid,
    pinned: Option<&Value>,
) -> Result<Value> {
    let selected = s
        .state
        .setup
        .collections
        .iter()
        .copied()
        .collect::<Vec<_>>();
    let memberships: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT c.id,m.binding FROM knowledge_collections c
        JOIN knowledge_members m ON m.collection_id=c.id
        WHERE c.id=ANY($1) AND m.principal_id=$2 AND NOT c.paused
        AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
        ORDER BY c.id FOR SHARE OF c,m",
    )
    .bind(&selected)
    .bind(actor)
    .fetch_all(&mut **tx)
    .await
    .map_err(db)?;
    let bindings = json!(memberships);
    if selected.len() != memberships.len() || pinned.is_some_and(|saved| *saved != bindings) {
        return Err(StatusCode::NOT_FOUND);
    }
    let missing:bool=sqlx::query_scalar("SELECT EXISTS(
        SELECT 1 FROM jsonb_to_recordset($1::jsonb) e(citation_id uuid,collection_id uuid,binding uuid,revision bigint,digest text,precedence_id uuid)
        WHERE NOT EXISTS(SELECT 1 FROM readable_passages p WHERE p.citation_id=e.citation_id AND p.principal_id=$2
            AND p.collection_id=e.collection_id AND p.revision=e.revision AND p.digest=e.digest
            AND (p.precedence->>'decision_id')::uuid IS NOT DISTINCT FROM e.precedence_id
            AND ($3 OR p.binding=e.binding)))")
        .bind(DbJson(&s.state.sources)).bind(actor).bind(actor!=s.editor_id)
        .fetch_one(&mut **tx).await.map_err(db)?;
    if missing {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(bindings)
}

async fn check(tx: &mut Tx<'_>, s: &Session, actor: Uuid) -> Result<Access> {
    let access = permission(tx, s, actor).await?;
    accessible(tx, s, s.editor_id, None).await?;
    if actor != s.editor_id {
        accessible(tx, s, actor, access.source_bindings.as_ref()).await?;
    }
    Ok(access)
}

async fn list(State(site): State<Site>, headers: HeaderMap) -> Result<impl IntoResponse> {
    let (actor, login) = site.actor(&headers).await?;
    let mut tx = site.begin().await?;
    // Keep unrelated team names, workbooks, titles and invitation details out of the index.
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',s.id,'permission',
        CASE WHEN s.editor_id=$1 THEN 'editor' ELSE i.permission END,'expires_at',i.expires_at,
        'topics',i.topics,'invitation_id',i.id,
        'visibility',CASE WHEN i.permission='question_expert' THEN 'selected_questions' ELSE 'whole_interview' END,
        'title',CASE WHEN s.editor_id=$1 THEN original.state#>>'{setup,brief,title}' END,
        'revision',CASE WHEN s.editor_id=$1 THEN s.revision END,
        'revocable',CASE WHEN s.editor_id=$1 THEN (
            SELECT jsonb_agg(jsonb_build_object('id',g.id,'participant',p.name,'permission',g.permission,
                'expires_at',g.expires_at,'topics',g.topics,
                'visibility',CASE WHEN g.permission='question_expert' THEN 'selected_questions' ELSE 'whole_interview' END) ORDER BY g.expires_at)
            FROM oe_interview_access g JOIN principals p ON p.id=g.participant_id
            WHERE g.session_id=s.id AND g.revoked_at IS NULL AND g.expires_at>clock_timestamp()) END)
        FROM onboarding_sessions s
        JOIN principals editor ON editor.id=s.editor_id AND editor.enabled
        JOIN principals viewer ON viewer.id=$1 AND viewer.enabled
        LEFT JOIN oe_interview_access i ON i.session_id=s.id
        AND i.participant_id=$1 AND i.revoked_at IS NULL AND i.expires_at>clock_timestamp()
        AND i.granted_by=s.editor_id AND i.participant_revision=viewer.identity_revision
        AND i.editor_revision=editor.identity_revision AND (i.permission<>'publisher' OR viewer.kind='admin')
        JOIN onboarding_revisions original ON original.session_id=s.id AND original.revision=1
        WHERE (s.editor_id=$1 OR i.id IS NOT NULL) AND (editor.kind='admin' OR EXISTS(
            SELECT 1 FROM memberships WHERE principal_id=s.editor_id AND team_id=s.team_id AND role='owner'))
        ORDER BY s.updated_at DESC,s.id LIMIT 100",
    )
    .bind(actor)
    .fetch_all(&mut *tx)
    .await
    .map_err(db)?;
    current_login(&mut tx, actor, &login).await?;
    let until = site
        .licenses
        .managed_grants_until(&mut tx)
        .await
        .map_err(api::error)?;
    let checked_at: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    tx.commit().await.map_err(db)?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(json!({"items":rows,"checked_at":checked_at,"access_until":until})),
    ))
}

async fn open(
    State(site): State<Site>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<impl IntoResponse> {
    let (actor, login) = site.actor(&headers).await?;
    let mut tx = site.begin().await?;
    let s = lock_session(&mut tx, id).await?;
    let access = check(&mut tx, &s, actor).await?;
    let mut reply = if access.permission == "question_expert" {
        contributions::questions(&s.state, &access)?
    } else {
        let events:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('seq',h.seq,'revision',h.revision,
        'actor',u.name,'event',h.event,'created_at',h.created_at,'note',CASE WHEN h.revision=$2 THEN h.note END)
        FROM oe_interview_history h JOIN principals u ON u.id=h.actor_id
        WHERE h.session_id=$1 ORDER BY h.seq DESC LIMIT 100")
        .bind(id).bind(s.revision).fetch_all(&mut *tx).await.map_err(db)?;
        let invitations: Vec<Value> = if actor == s.editor_id {
            sqlx::query_scalar("SELECT jsonb_build_object('id',i.id,'participant',p.name,'permission',i.permission,'expires_at',i.expires_at,'topics',i.topics,
                'visibility',CASE WHEN i.permission='question_expert' THEN 'selected_questions' ELSE 'whole_interview' END)
        FROM oe_interview_access i JOIN principals p ON p.id=i.participant_id WHERE i.session_id=$1
        AND i.revoked_at IS NULL AND i.expires_at>clock_timestamp() ORDER BY i.expires_at")
            .bind(id).fetch_all(&mut *tx).await.map_err(db)?
        } else {
            vec![]
        };
        let team: Vec<Value> = if actor == s.editor_id {
            sqlx::query_scalar("SELECT jsonb_build_object('name',p.name,'id',p.id)
            FROM memberships m JOIN principals p ON p.id=m.principal_id
            WHERE m.team_id=$1 AND p.enabled AND p.kind='employee' AND p.id<>$2
            AND NOT EXISTS(SELECT 1 FROM oe_interview_access i WHERE i.session_id=$3
                AND i.participant_id=p.id AND i.revoked_at IS NULL AND i.expires_at>clock_timestamp())
            ORDER BY p.name,p.id LIMIT 100")
            .bind(s.team_id).bind(actor).bind(s.id).fetch_all(&mut *tx).await.map_err(db)?
        } else {
            vec![]
        };
        let ids = s
            .state
            .sources
            .iter()
            .map(|v| v.citation_id)
            .collect::<Vec<_>>();
        let references: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('citation_id',citation_id,'title',title,
        'locator',locator,'excerpt',left(content,1600),'revision',source_revision)
        FROM readable_passages WHERE principal_id=$1 AND citation_id=ANY($2) ORDER BY citation_id",
        )
        .bind(actor)
        .bind(ids)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        if references.len() != s.state.sources.len() {
            return Err(StatusCode::NOT_FOUND);
        }
        let mut workbook = json!(s.state);
        workbook["sources"] = json!(references);
        let admin: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM principals WHERE id=$1 AND enabled AND kind='admin')",
        )
        .bind(actor)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        let review = if let Some(proposal) = s.state.draft.as_ref() {
            Some(review_status(&mut tx, &s, &proposal.role.digest()).await?)
        } else {
            None
        };
        let readiness = s.state.readiness();
        let can_review = readiness["review_ready"] == true
            && access.permission == "reviewer"
            && review.as_ref().is_some_and(|r| !r.published)
            && !contributed(&mut tx, s.id, actor).await?;
        let can_publish = readiness["review_ready"] == true
            && admin
            && matches!(access.permission.as_str(), "editor" | "publisher")
            && review.as_ref().is_some_and(ReviewStatus::ready);
        json!({"visibility":"whole_interview","workbook":workbook,
        "correctable_topics":contributions::correctable(&s.state, &access),
        "can_publish":can_publish,"can_review":can_review,"review":review,
        "readiness":readiness,"history":events,"invitations":invitations,"team":team})
    };
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'onboarding.collaboration_opened',$2)")
        .bind(actor).bind(json!({"session":id,"revision":s.revision})).execute(&mut *tx).await.map_err(db)?;
    current_login(&mut tx, actor, &login).await?;
    let limit = site
        .licenses
        .managed_grants_until(&mut tx)
        .await
        .map_err(api::error)?;
    let checked_at: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
    let access_until = access.expires_at.unwrap_or(limit).min(limit);
    if access_until <= checked_at {
        return Err(StatusCode::NOT_FOUND);
    }
    reply["id"] = json!(id);
    reply["revision"] = json!(s.revision);
    reply["permission"] = json!(access.permission);
    reply["topics"] = json!(access.topics);
    reply["invitation_id"] = json!(access.id);
    reply["expires_at"] = json!(access.expires_at);
    reply["checked_at"] = json!(checked_at);
    reply["access_until"] = json!(access_until);
    tx.commit().await.map_err(db)?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(reply)))
}

async fn invite(
    tx: &mut Tx<'_>,
    s: &Session,
    participant: Uuid,
    permission: Permission,
    minutes: i32,
    topics: Option<Vec<Topic>>,
    cutoff: DateTime<Utc>,
) -> Result<Uuid> {
    contributions::validate(permission, topics.as_deref())?;
    if participant == s.editor_id || !(1..=43200).contains(&minutes) {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let enabled: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM principals WHERE id=$1 AND enabled
        AND (kind='admin' OR (kind='employee' AND $2<>'publisher')) FOR SHARE",
    )
    .bind(participant)
    .bind(permission.name())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if enabled.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let bindings = accessible(tx, s, participant, None).await?;
    sqlx::query("WITH expired AS (
        UPDATE oe_interview_question_grants SET revoked_at=clock_timestamp()
        WHERE session_id=$1 AND participant_id=$2 AND expires_at<=clock_timestamp() AND revoked_at IS NULL)
        UPDATE oe_interview_invitations SET revoked_at=clock_timestamp()
        WHERE session_id=$1 AND participant_id=$2 AND expires_at<=clock_timestamp() AND revoked_at IS NULL")
        .bind(s.id).bind(participant).execute(&mut **tx).await.map_err(db)?;
    let id = Uuid::new_v4();
    let inserted: Option<Uuid> = sqlx::query_scalar(include_str!("collaboration/invite.sql"))
        .bind(id)
        .bind(s.id)
        .bind(participant)
        .bind(s.editor_id)
        .bind(permission.name())
        .bind(minutes)
        .bind(bindings)
        .bind(topics.map(DbJson))
        .bind(cutoff)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?;
    inserted.ok_or(StatusCode::CONFLICT)
}

async fn save_revision(
    tx: &mut Tx<'_>,
    s: &mut Session,
    request: Uuid,
    correct: bool,
) -> Result<()> {
    s.revision += 1;
    let saved=sqlx::query("INSERT INTO onboarding_revisions(session_id,revision,request_id,change_kind,profile_id,state)
        VALUES($1,$2,$3,$4,NULL,$5) ON CONFLICT DO NOTHING")
        .bind(s.id).bind(s.revision).bind(request).bind(if correct{"correct"}else{"answer"}).bind(&s.state)
        .execute(&mut **tx).await.map_err(db)?;
    if saved.rows_affected() != 1 {
        return Err(StatusCode::CONFLICT);
    }
    sqlx::query(
        "UPDATE onboarding_sessions SET revision=$2,updated_at=clock_timestamp() WHERE id=$1",
    )
    .bind(s.id)
    .bind(s.revision)
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    sqlx::query("DELETE FROM onboarding_inference WHERE session_id=$1")
        .bind(s.id)
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

fn revise(
    s: &mut Session,
    entry: usize,
    guidance: String,
    resolve_gap: Option<usize>,
) -> Result<String> {
    let (topic, resolved) = s
        .state
        .correct_guidance(entry, guidance, resolve_gap)
        .map_err(|e| match e {
            openemployee_store::Error::Denied => StatusCode::FORBIDDEN,
            openemployee_store::Error::Conflict(_) => StatusCode::CONFLICT,
            _ => StatusCode::UNPROCESSABLE_ENTITY,
        })?;
    let mut note = format!("Edited handbook: {topic:?}.");
    if let Some(question) = resolved {
        note.push_str(&format!(" Resolved: {question}"));
    }
    Ok(note)
}

fn draft<'a>(s: &'a Session, digest: &str) -> Result<&'a openemployee_domain::RolePack> {
    let draft = s.state.draft.as_ref().ok_or(StatusCode::CONFLICT)?;
    if s.state.readiness()["review_ready"] != true || draft.role.digest() != digest {
        return Err(StatusCode::CONFLICT);
    }
    Ok(&draft.role)
}

async fn publish(tx: &mut Tx<'_>, s: &Session, actor: Uuid, digest: &str) -> Result<()> {
    let role = draft(s, digest)?;
    if s.state.draft.as_ref().is_none_or(|d| !d.gaps.is_empty()) {
        return Err(StatusCode::CONFLICT);
    }
    role.validate()
        .map_err(|_| StatusCode::UNPROCESSABLE_ENTITY)?;
    let admin: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM principals WHERE id=$1 AND enabled AND kind='admin' FOR SHARE",
    )
    .bind(actor)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    if admin.is_none() {
        return Err(StatusCode::FORBIDDEN);
    }
    if !review_status(tx, s, digest).await?.ready() {
        return Err(StatusCode::CONFLICT);
    }
    let inserted = sqlx::query(
        "INSERT INTO role_versions(role,digest,pack) VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(&role.role)
    .bind(digest)
    .bind(DbJson(role))
    .execute(&mut **tx)
    .await
    .map_err(db)?;
    // The key alone is not proof that a restored or previously imported
    // version holds the approved role. Never replace another stored pack.
    if inserted.rows_affected() == 0
        && sqlx::query_scalar::<_, bool>(
            "SELECT pack=$3 FROM role_versions WHERE role=$1 AND digest=$2 FOR SHARE",
        )
        .bind(&role.role)
        .bind(digest)
        .bind(DbJson(role))
        .fetch_optional(&mut **tx)
        .await
        .map_err(db)?
            != Some(true)
    {
        return Err(StatusCode::CONFLICT);
    }
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,'role.published',$2)")
        .bind(actor)
        .bind(json!({"role":role.role,"digest":digest,"session":s.id,"revision":s.revision}))
        .execute(&mut **tx)
        .await
        .map_err(db)?;
    Ok(())
}

async fn edit(
    State(site): State<Site>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Edit>,
) -> Result<impl IntoResponse> {
    if input.request_id.is_nil() {
        return Err(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let (actor, login) = site.actor(&headers).await?;
    let mut tx = site.begin().await?;
    let mut session = lock_session(&mut tx, id).await?;
    // Removing access remains possible when the editor no longer sees a source.
    let access = if matches!(&input.action, Action::Revoke { .. }) && actor == session.editor_id {
        permission(&mut tx, &session, actor).await?
    } else {
        check(&mut tx, &session, actor).await?
    };
    // A fresh invitation for the same person must not adopt an unsent edit.
    if input.revision != session.revision || input.invitation_id != access.id {
        return Err(StatusCode::CONFLICT);
    }
    let mut grant = access.id;
    let mut message = None;
    let mut approved_digest = None;
    let event = match input.action {
        Action::Invite {
            participant,
            permission,
            minutes,
            topics,
        } if actor == session.editor_id => {
            let cutoff = site
                .licenses
                .managed_grants_until(&mut tx)
                .await
                .map_err(api::error)?;
            grant = Some(
                invite(
                    &mut tx,
                    &session,
                    participant,
                    permission,
                    minutes,
                    topics,
                    cutoff,
                )
                .await?,
            );
            "invited"
        }
        Action::Revoke { invitation } if actor == session.editor_id => {
            let changed:i64 = sqlx::query_scalar(
                "WITH full_scope AS (UPDATE oe_interview_invitations SET revoked_at=clock_timestamp()
                   WHERE id=$1 AND session_id=$2 AND revoked_at IS NULL RETURNING id),
                 limited AS (UPDATE oe_interview_question_grants SET revoked_at=clock_timestamp()
                   WHERE id=$1 AND session_id=$2 AND revoked_at IS NULL RETURNING id)
                 SELECT (SELECT count(*) FROM full_scope)+(SELECT count(*) FROM limited)",
            )
            .bind(invitation)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            if changed != 1 {
                return Err(StatusCode::NOT_FOUND);
            }
            grant = Some(invitation);
            "revoked"
        }
        Action::Answer { answers, correct }
            if matches!(
                access.permission.as_str(),
                "coauthor" | "editor" | "subject_expert" | "question_expert"
            ) =>
        {
            contributions::answer(&mut session.state, &access, answers, correct)?;
            save_revision(&mut tx, &mut session, input.request_id, correct).await?;
            if correct { "corrected" } else { "answered" }
        }
        Action::Revise {
            entry,
            guidance,
            resolve_gap,
        } if matches!(
            access.permission.as_str(),
            "coauthor" | "editor" | "subject_expert"
        ) =>
        {
            if resolve_gap.is_some() && actor != session.editor_id {
                return Err(StatusCode::FORBIDDEN);
            }
            contributions::check_guidance(&session.state, &access, entry)?;
            if access.permission == "subject_expert" && review::published(&mut tx, &session).await?
            {
                return Err(StatusCode::CONFLICT);
            }
            message = Some(revise(&mut session, entry, guidance, resolve_gap)?);
            save_revision(&mut tx, &mut session, input.request_id, true).await?;
            "corrected"
        }
        Action::Review {
            digest,
            approve,
            note,
        } if access.permission == "reviewer" => {
            draft(&session, &digest)?;
            if note.len() > 2000 || note.contains('\0') || !approve && note.trim().is_empty() {
                return Err(StatusCode::UNPROCESSABLE_ENTITY);
            }
            if contributed(&mut tx, id, actor).await? {
                return Err(StatusCode::FORBIDDEN);
            }
            if review::published(&mut tx, &session).await? {
                return Err(StatusCode::CONFLICT);
            }
            approved_digest = Some(digest);
            message = Some(note);
            if approve {
                "approved"
            } else {
                "changes_requested"
            }
        }
        Action::Publish { digest }
            if matches!(access.permission.as_str(), "publisher" | "editor") =>
        {
            publish(&mut tx, &session, actor, &digest).await?;
            approved_digest = Some(digest);
            "published"
        }
        _ => return Err(StatusCode::FORBIDDEN),
    };
    let written=sqlx::query("INSERT INTO oe_interview_history(session_id,revision,actor_id,invitation_id,
        question_grant_id,request_id,event,note,role_digest)
        SELECT $1,$2,$3,CASE WHEN q.id IS NULL THEN $4::uuid END,q.id,$5,$6,$7,$8
        FROM (VALUES(1)) AS one(n) LEFT JOIN oe_interview_question_grants q ON q.id=$4 AND q.session_id=$1
        ON CONFLICT DO NOTHING")
        .bind(id).bind(session.revision).bind(actor).bind(grant).bind(input.request_id).bind(event).bind(message).bind(&approved_digest)
        .execute(&mut *tx).await.map_err(db)?;
    if written.rows_affected() != 1 {
        return Err(StatusCode::CONFLICT);
    }
    let result = json!({"session":id,"revision":session.revision,"invitation":grant,"event":event,"digest":approved_digest});
    sqlx::query("INSERT INTO history(actor_id,event,detail) VALUES($1,$2,$3)")
        .bind(actor)
        .bind(format!("onboarding.{event}"))
        .bind(&result)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    current_login(&mut tx, actor, &login).await?;
    if event != "revoked" {
        check(&mut tx, &session, actor).await?;
    }
    // Waiting for the role or history writes can outlive an independent
    // review. Ignore only our own staged publication marker, not the checks.
    if let Some(digest) = approved_digest.as_deref().filter(|_| event == "published")
        && !review_status(&mut tx, &session, digest)
            .await?
            .approved_now()
    {
        return Err(StatusCode::CONFLICT);
    }
    site.licenses
        .require_in(&mut tx)
        .await
        .map_err(api::error)?;
    tx.commit().await.map_err(db)?;
    Ok(([(header::CACHE_CONTROL, "private, no-store")], Json(result)))
}

pub(crate) async fn mount(core: Store, licenses: Licenses) -> anyhow::Result<Router> {
    let mut tx = core.postgres().begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('oe:enterprise:schema',0))")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(include_str!("collaboration.sql"))
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Router::new()
        .route(
            "/assets/shared-interviews.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../assets/shared-interviews.js"),
                )
            }),
        )
        .route(
            "/assets/shared-interviews.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../assets/shared-interviews.css"),
                )
            }),
        )
        .route("/api/v1/enterprise/interviews", get(list))
        .route("/api/v1/enterprise/interviews/{id}", get(open).post(edit))
        .layer(DefaultBodyLimit::max(24_576))
        .with_state(Site { core, licenses }))
}
