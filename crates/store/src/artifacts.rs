use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

use crate::{
    Error, Human, Store,
    jobs::{lock_task, text_ok},
    work::{Tx, current_human, log},
};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublishAudience {
    Team,
    Requester,
}
impl PublishAudience {
    fn as_str(self) -> &'static str {
        match self {
            Self::Team => "team",
            Self::Requester => "requester",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub task: Uuid,
    pub label: String,
    pub prior: Option<Uuid>,
    #[serde(default = "draft_days")]
    pub days: i32,
}
fn draft_days() -> i32 {
    30
}

#[derive(FromRow, Serialize, PartialEq, Eq)]
pub struct ArtifactRevision {
    pub id: Uuid,
    pub artifact_id: Uuid,
    pub task_id: Uuid,
    pub seat_id: Uuid,
    pub label: String,
    pub prior_revision: Option<Uuid>,
    pub sha256: String,
    pub byte_count: i64,
    pub audience: String,
    pub expires_at: DateTime<Utc>,
}

/// Request-local authority for one immutable file. Never serialize this into
/// a URL, send it to a client or substitute a newer revision.
pub struct ArtifactDelivery {
    pub(crate) version: ArtifactRevision,
    pub(crate) viewer: Viewer,
}

pub(crate) enum Viewer {
    Human {
        actor: Human,
        grant: FileGrant,
    },
    Recipient {
        link: Uuid,
        challenge: i32,
        address: String,
    },
}

#[derive(Serialize, PartialEq, Eq)]
pub(crate) enum FileGrant {
    Administrator,
    Requester,
    Team(Uuid),
}

impl ArtifactDelivery {
    pub fn revision(&self) -> &ArtifactRevision {
        &self.version
    }

    /// A comparison value only, never an authorization credential.
    pub fn grant_tag(&self) -> String {
        let fields = match &self.viewer {
            Viewer::Human { actor, grant } => json!([
                "file-grant.v1",
                actor.id,
                actor.session,
                grant,
                self.version
            ]),
            Viewer::Recipient {
                link,
                challenge,
                address,
            } => json!(["recipient-grant.v1", link, challenge, address, self.version]),
        };
        openemployee_domain::sha256(&openemployee_domain::canonical_json(&fields))
    }
}

macro_rules! revision_query {
    ($tail:literal) => {
        concat!("SELECT r.id,r.artifact_id,a.task_id,a.seat_id,a.label,r.prior_revision,
    r.sha256,r.byte_count,r.audience,r.expires_at FROM artifact_revisions r JOIN artifacts a ON a.id=r.artifact_id", $tail)
    };
}

pub(crate) async fn load(tx: &mut Tx<'_>, id: Uuid) -> Result<ArtifactRevision, Error> {
    sqlx::query_as(revision_query!(
        " WHERE r.id=$1 AND r.expires_at>clock_timestamp()"
    ))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)
}

// Call after taking the task and any publication locks. Keep the membership
// stable until commit and check session time after the last possible wait.
async fn file_access(tx: &mut Tx<'_>, human: &Human, team: Uuid) -> Result<FileAccess, Error> {
    let membership: Option<(String, Uuid)> = sqlx::query_as(
        "SELECT role,assignment_id FROM memberships WHERE team_id=$1 AND principal_id=$2 FOR SHARE",
    )
    .bind(team)
    .bind(human.id)
    .fetch_optional(&mut **tx)
    .await?;
    let admin = current_human(tx, human).await? == "admin";
    Ok(FileAccess {
        admin,
        review: admin
            || membership
                .as_ref()
                .is_some_and(|(role, _)| matches!(role.as_str(), "owner" | "reviewer")),
        assignment: membership.map(|(_, id)| id),
    })
}

struct FileAccess {
    admin: bool,
    review: bool,
    assignment: Option<Uuid>,
}

impl FileAccess {
    fn grant(&self, audience: &str, requester: bool) -> Option<FileGrant> {
        if audience == "requester" && requester {
            return Some(FileGrant::Requester);
        }
        if !matches!(audience, "team" | "requester") && !(audience == "draft" && self.review) {
            return None;
        }
        if self.admin {
            Some(FileGrant::Administrator)
        } else {
            self.assignment.map(FileGrant::Team)
        }
    }
}

pub(crate) async fn require_file_review(
    tx: &mut Tx<'_>,
    human: &Human,
    team: Uuid,
) -> Result<(), Error> {
    if !file_access(tx, human, team).await?.review {
        return Err(Error::NotFound);
    }
    Ok(())
}

pub(crate) async fn audiences(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
) -> Result<Vec<String>, Error> {
    let (access, requester) = visibility(tx, human, task).await?;
    let visible: Vec<_> = ["draft", "team", "requester"]
        .into_iter()
        .filter(|audience| access.grant(audience, requester).is_some())
        .map(str::to_owned)
        .collect();
    if visible.is_empty() {
        return Err(Error::NotFound);
    }
    Ok(visible)
}

async fn visibility(
    tx: &mut Tx<'_>,
    human: &Human,
    task: Uuid,
) -> Result<(FileAccess, bool), Error> {
    // Read in the same seat-then-task order as publication and transfer.
    // A journaled inspection already holds a task FK lock and still needs
    // the seat. Exclusive reader locks would make the two wait on each other.
    let (seat, team): (Uuid, Uuid) = sqlx::query_as(
        "SELECT s.id,s.team_id FROM seats s JOIN tasks t ON t.seat_id=s.id
         WHERE t.id=$1 FOR SHARE OF s",
    )
    .bind(task)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)?;
    let requester: Uuid =
        sqlx::query_scalar("SELECT requester_id FROM tasks WHERE id=$1 AND seat_id=$2 FOR SHARE")
            .bind(task)
            .bind(seat)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::Conflict("task ownership changed"))?;
    let access = file_access(tx, human, team).await?;
    if !crate::task_evidence::readable(tx, task, human.id).await? {
        return Err(Error::NotFound);
    }
    Ok((access, requester == human.id))
}

impl Store {
    pub async fn task_files(
        &self,
        human: &Human,
        task: Uuid,
        before: Option<Uuid>,
    ) -> Result<Vec<ArtifactRevision>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let visible = audiences(&mut tx, human, task).await?;
        let mut rows:Vec<ArtifactRevision>=sqlx::query_as(revision_query!(" WHERE a.task_id=$1 AND r.audience=ANY($2)
            AND r.expires_at>clock_timestamp() AND ($3::uuid IS NULL OR (r.created_at,r.id)<(
                SELECT older.created_at,older.id FROM artifact_revisions older JOIN artifacts prior ON prior.id=older.artifact_id
                WHERE older.id=$3 AND prior.task_id=$1 AND older.audience=ANY($2)))
            ORDER BY r.created_at DESC,r.id DESC LIMIT 25"))
            .bind(task).bind(&visible).bind(before).fetch_all(&mut *tx).await?;
        if !visible.iter().any(|scope| scope == "draft") {
            for item in &mut rows {
                item.prior_revision = None;
            }
        }
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.files_inspected",
                json!({"count":rows.len()}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn can_upload_artifact(&self, human: &Human, draft: &Draft) -> Result<(), Error> {
        if !text_ok(&draft.label, 180) || !(1..=3650).contains(&draft.days) {
            return Err(Error::Invalid("artifact label or retention"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, draft.task).await?;
        if !file_access(&mut tx, human, task.team_id).await?.review
            || !crate::task_evidence::readable(&mut tx, task.id, human.id).await?
        {
            return Err(Error::NotFound);
        }
        if let Some(prior) = draft.prior {
            let version = load(&mut tx, prior).await?;
            if version.task_id != draft.task {
                return Err(Error::NotFound);
            }
            if version.label != draft.label {
                return Err(Error::Conflict("a revision keeps its artifact label"));
            }
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn save_artifact(
        &self,
        human: &Human,
        draft: Draft,
        hash: &str,
        bytes: i64,
    ) -> Result<ArtifactRevision, Error> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || !(1..=16_777_216).contains(&bytes)
            || !text_ok(&draft.label, 180)
            || !(1..=3650).contains(&draft.days)
        {
            return Err(Error::Invalid("artifact metadata"));
        }
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let task = lock_task(&mut tx, draft.task).await?;
        if !file_access(&mut tx, human, task.team_id).await?.review
            || !crate::task_evidence::readable(&mut tx, task.id, human.id).await?
        {
            return Err(Error::NotFound);
        }
        crate::swarm::storage(&mut tx, draft.task, bytes).await?;
        let same_producer = if let Some(prior) = draft.prior {
            let old = load(&mut tx, prior).await?;
            if old.task_id != draft.task {
                return Err(Error::NotFound);
            }
            if old.label != draft.label {
                return Err(Error::Conflict("a revision keeps its artifact label"));
            }
            // A task transfer preserves the old producer. Continue the
            // revision chain under a new file owned by the receiving seat.
            (old.seat_id == task.seat_id).then_some(old.artifact_id)
        } else {
            None
        };
        let artifact = if let Some(id) = same_producer {
            id
        } else {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO artifacts(id,task_id,seat_id,label,created_by) VALUES($1,$2,$3,$4,$5)",
            )
            .bind(id)
            .bind(draft.task)
            .bind(task.seat_id)
            .bind(draft.label)
            .bind(human.id)
            .execute(&mut *tx)
            .await?;
            id
        };
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO artifact_revisions(id,artifact_id,prior_revision,sha256,byte_count,expires_at)
            VALUES($1,$2,$3,$4,$5,clock_timestamp()+make_interval(days=>$6))")
            .bind(id).bind(artifact).bind(draft.prior).bind(hash).bind(bytes).bind(draft.days)
            .execute(&mut *tx).await?;
        let revision = load(&mut tx, id).await?;
        log(
            &mut tx,
            human.id,
            Some(draft.task),
            "artifact.drafted",
            json!({"revision_id":id,"artifact_id":artifact}),
        )
        .await?;
        tx.commit().await?;
        Ok(revision)
    }

    pub async fn publish_artifact(
        &self,
        human: &Human,
        id: Uuid,
        audience: PublishAudience,
    ) -> Result<ArtifactRevision, Error> {
        self.publish_revision(human, id, audience, None).await
    }

    pub async fn publish_selected_artifact(
        &self,
        selected: &ArtifactDelivery,
        audience: PublishAudience,
    ) -> Result<ArtifactRevision, Error> {
        let Viewer::Human { actor, grant } = &selected.viewer else {
            return Err(Error::Denied);
        };
        self.publish_revision(
            actor,
            selected.version.id,
            audience,
            Some((&selected.version, grant)),
        )
        .await
    }

    async fn publish_revision(
        &self,
        human: &Human,
        id: Uuid,
        audience: PublishAudience,
        selected: Option<(&ArtifactRevision, &FileGrant)>,
    ) -> Result<ArtifactRevision, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let revision = load(&mut tx, id).await?;
        let task = lock_task(&mut tx, revision.task_id).await?;
        sqlx::query("SELECT id FROM artifact_revisions WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let permission = file_access(&mut tx, human, task.team_id).await?;
        if !permission.review
            || !crate::task_evidence::readable(&mut tx, task.id, human.id).await?
            || matches!(audience, PublishAudience::Requester)
                && !crate::task_evidence::readable(&mut tx, task.id, task.requester_id).await?
        {
            return Err(Error::NotFound);
        }
        if selected.is_some_and(|(expected, grant)| {
            expected != &revision || permission.grant("draft", false).as_ref() != Some(grant)
        }) {
            return Err(Error::Conflict("publication selection changed"));
        }
        let changed=sqlx::query("UPDATE artifact_revisions SET audience=$2,published_by=$3,published_at=clock_timestamp()
            WHERE id=$1 AND audience='draft' AND expires_at>clock_timestamp()
              AND artifact_id=$4 AND sha256=$5 AND byte_count=$6 AND expires_at=$7
              AND prior_revision IS NOT DISTINCT FROM $8")
            .bind(id).bind(audience.as_str()).bind(human.id)
            .bind(revision.artifact_id).bind(&revision.sha256).bind(revision.byte_count)
            .bind(revision.expires_at).bind(revision.prior_revision).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(Error::Conflict(
                "this artifact revision is already published or expired",
            ));
        }
        log(
            &mut tx,
            human.id,
            Some(revision.task_id),
            "artifact.published",
            json!({"revision_id":id,"audience":audience.as_str(),"team_id":task.team_id,
                "requester_id":matches!(audience, PublishAudience::Requester).then_some(task.requester_id),
                "seat_id":revision.seat_id,"sha256":revision.sha256,"byte_count":revision.byte_count,
                "prior_revision":revision.prior_revision,"expires_at":revision.expires_at}),
        )
        .await?;
        let published = load(&mut tx, id).await?;
        tx.commit().await?;
        Ok(published)
    }

    pub async fn artifact_for_download(
        &self,
        human: &Human,
        id: Uuid,
    ) -> Result<ArtifactRevision, Error> {
        Ok(self
            .begin_artifact_download(human.clone(), id)
            .await?
            .version)
    }

    pub async fn begin_artifact_download(
        &self,
        human: Human,
        id: Uuid,
    ) -> Result<ArtifactDelivery, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, &human).await?;
        let revision = load(&mut tx, id).await?;
        let (access, requester) = visibility(&mut tx, &human, revision.task_id).await?;
        let grant = access
            .grant(&revision.audience, requester)
            .ok_or(Error::NotFound)?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(revision.task_id),
                "admin.artifact_inspected",
                json!({"revision_id":id}),
            )
            .await?;
        }
        current_human(&mut tx, &human).await?;
        if load(&mut tx, id).await? != revision {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(ArtifactDelivery {
            version: revision,
            viewer: Viewer::Human {
                actor: human,
                grant,
            },
        })
    }

    /// Check after projection and at each response boundary. This is still
    /// the original inspection, so don't create an audit row per chunk.
    pub async fn recheck_artifact_delivery(&self, access: &ArtifactDelivery) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        let expected = access.revision();
        match &access.viewer {
            Viewer::Human {
                actor: human,
                grant,
            } => {
                current_human(&mut tx, human).await?;
                let (access, requester) = visibility(&mut tx, human, expected.task_id).await?;
                if access.grant(&expected.audience, requester).as_ref() != Some(grant) {
                    return Err(Error::NotFound);
                }
            }
            Viewer::Recipient {
                link,
                challenge,
                address,
            } => {
                crate::artifact_links::current_recipient(
                    &mut tx, expected, *link, *challenge, address,
                )
                .await?;
            }
        }
        if &load(&mut tx, expected.id).await? != expected {
            return Err(Error::NotFound);
        }
        tx.commit().await?;
        Ok(())
    }
}
