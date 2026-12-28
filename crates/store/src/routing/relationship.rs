//! Change future queue preference independently of task or promise ownership.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    pub reference: Reference,
    pub expected_revision: String,
    pub destination: Uuid,
}

#[derive(Debug, Serialize)]
pub struct RoutingEmployee {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct RelationshipView {
    pub queue_id: Uuid,
    pub revision: String,
    pub owner: Option<RoutingEmployee>,
    pub destinations: Vec<RoutingEmployee>,
}

#[derive(FromRow, Serialize)]
struct Member {
    id: Uuid,
    name: String,
    control_revision: i64,
    max_open: i32,
    available: bool,
}

impl Member {
    fn summary(&self) -> RoutingEmployee {
        RoutingEmployee {
            id: self.id,
            name: self.name.clone(),
        }
    }
}

fn view(
    queue_id: Uuid,
    digest: &str,
    owner: Uuid,
    revision: i64,
    members: &[Member],
) -> RelationshipView {
    let revision = sha256(&canonical_json(&json!([
        queue_id, digest, owner, revision, members
    ])));
    RelationshipView {
        queue_id,
        revision,
        owner: members.iter().find(|m| m.id == owner).map(Member::summary),
        destinations: members
            .iter()
            .filter(|m| m.id != owner && m.available)
            .map(Member::summary)
            .collect(),
    }
}

impl Store {
    pub async fn queue_relationship(
        &self,
        actor: &Human,
        queue: Uuid,
        reference: Reference,
    ) -> Result<RelationshipView, Error> {
        self.review_relationship(actor, queue, reference, None)
            .await
    }

    pub async fn transfer_relationship(
        &self,
        actor: &Human,
        queue: Uuid,
        change: Transfer,
    ) -> Result<RelationshipView, Error> {
        self.review_relationship(
            actor,
            queue,
            change.reference,
            Some((change.expected_revision, change.destination)),
        )
        .await
    }

    async fn review_relationship(
        &self,
        actor: &Human,
        queue: Uuid,
        reference: Reference,
        change: Option<(String, Uuid)>,
    ) -> Result<RelationshipView, Error> {
        if !valid_id(&reference.code)
            || change.as_ref().is_some_and(|(revision, id)| {
                id.is_nil()
                    || revision.len() != 64
                    || !revision
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        {
            return Err(Error::Invalid("queue relationship"));
        }
        let digest = reference_digest(queue, Some(&reference));
        let mut tx = self
            .postgres()
            .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
            .await?;
        let kind = current_human(&mut tx, actor).await?;
        // Use the same queue lock as intake so the next task observes either
        // the entire old preference or the entire new preference.
        let team: Uuid = sqlx::query_scalar(
            "SELECT team_id FROM assignment_queues q WHERE id=$1
             AND ($2='admin' OR EXISTS(SELECT FROM memberships m
                 WHERE m.team_id=q.team_id AND m.principal_id=$3 AND m.role='owner'))
             FOR NO KEY UPDATE",
        )
        .bind(queue)
        .bind(&kind)
        .bind(actor.id())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        if kind != "admin" {
            sqlx::query("SELECT 1 FROM memberships WHERE team_id=$1 AND principal_id=$2 AND role='owner' FOR SHARE")
                .bind(team).bind(actor.id()).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        }
        let (owner, revision): (Uuid, i64) = sqlx::query_as(
            "SELECT seat_id,revision FROM queue_relationships WHERE queue_id=$1 AND reference_digest=$2 FOR UPDATE",
        ).bind(queue).bind(&digest).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        // Keep the roster stable while validating a reviewed change. The
        // destination must be enrolled for this exact team, role and mode.
        // Current work counts affect new assignments, not durable preference.
        let members: Vec<Member> = sqlx::query_as(
            "SELECT s.id,s.name,s.control_revision,e.max_open,
                    NOT s.paused AND NOT s.release_pending AS available
             FROM current_queue_members m JOIN seats s ON s.id=m.seat_id
             JOIN queue_members e ON e.seat_id=m.seat_id AND e.queue_id=m.queue_id
             WHERE m.queue_id=$1 AND m.team_id=$2
             ORDER BY s.id FOR SHARE OF s,e",
        )
        .bind(queue)
        .bind(team)
        .fetch_all(&mut *tx)
        .await?;
        if members.is_empty() {
            return Err(Error::NotFound);
        }
        let mut current = view(queue, &digest, owner, revision, &members);
        if let Some((expected, destination)) = change {
            if current.revision != expected
                || !current.destinations.iter().any(|m| m.id == destination)
            {
                return Err(Error::Conflict(
                    "The queue or relationship changed. Review the current choices before transferring.",
                ));
            }
            let next: i64 = sqlx::query_scalar(
                "UPDATE queue_relationships SET seat_id=$3,revision=revision+1
                 WHERE queue_id=$1 AND reference_digest=$2 RETURNING revision",
            )
            .bind(queue)
            .bind(&digest)
            .bind(destination)
            .fetch_one(&mut *tx)
            .await?;
            log(&mut tx, actor.id(), None, "queue.relationship_transferred", json!({
                "queue":queue, "reference_digest":digest, "from":owner, "to":destination, "revision":next,
            })).await?;
            current = view(queue, &digest, destination, next, &members);
        } else if kind == "admin" {
            log(
                &mut tx,
                actor.id(),
                None,
                "admin.queue_relationship_inspected",
                json!({"queue":queue, "reference_digest":digest}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(current)
    }
}
