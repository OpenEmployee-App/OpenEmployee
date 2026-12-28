//! Local assignee routing for a verified Linear connection. No credential
//! or issue payload is needed to inspect or save a routing decision.
use super::{Scope, binding, endpoint};
use crate::{
    Error, Human, Store, Track, TrackerBinding,
    live::controls,
    tracker::{CAP, allowed_read, effect, lock_mapping, matches_grants},
    work::{Tx, current_human, log},
};
use openemployee_domain::{Grant, canonical_json, presets::linear_issue_read, sha256};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    actor_id: Uuid,
    connection: Uuid,
    scope: Scope,
    external_actor: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lookup {
    reference: Reference,
    after: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    reference: Reference,
    choice: Choice,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reassign {
    reference: Reference,
    owner: Owner,
    generation: i64,
    review_context: String,
    choice: Choice,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Choice {
    seat_id: Uuid,
    name: String,
    number: String,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Owner {
    seat_id: Uuid,
    name: String,
}

#[derive(Serialize)]
pub struct Page {
    reference: Reference,
    owner: Option<Owner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    review_context: Option<String>,
    items: Vec<Choice>,
    next_after: Option<Uuid>,
}

impl Reference {
    // A restored snapshot can contain the exact same owner and generation.
    // The administrator must review again under the new sign-in, even then.
    fn review_context(&self, who: &Human) -> String {
        sha256(&canonical_json(&json!([
            "linear.reassignment.context.v1",
            who.session,
            self
        ])))
    }

    // The mapping lock serializes normal writers, including an absent row.
    // Hold the saved row and its label until the reviewed write commits.
    async fn owner(&self, tx: &mut Tx<'_>) -> Result<Option<(Owner, i64)>, Error> {
        let saved: Option<(Uuid, String, Uuid, i64)> = sqlx::query_as(
            "SELECT a.seat_id,s.name,s.team_id,a.generation FROM tracker_assignees a
             JOIN seats s ON s.id=a.seat_id
             WHERE a.connection_id=$1 AND a.external_actor=$2 FOR SHARE OF a,s",
        )
        .bind(self.connection)
        .bind(&self.external_actor)
        .fetch_optional(&mut **tx)
        .await?;
        match saved {
            Some((_, _, team, _)) if team != self.scope.local_team => Err(Error::Denied),
            Some((seat_id, name, _, generation)) => Ok(Some((Owner { seat_id, name }, generation))),
            None => Ok(None),
        }
    }

    async fn check(
        &self,
        tx: &mut Tx<'_>,
        who: &Human,
        connection: Uuid,
        changing: bool,
    ) -> Result<(), Error> {
        // As in seat deployment, serialize with policy publication before
        // taking principal, connection or worker locks.
        sqlx::query(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended('oe:enterprise:policy',0))",
        )
        .execute(&mut **tx)
        .await?;
        if who.session.is_none()
            || current_human(tx, who).await? != "admin"
            || self.actor_id != who.id()
            || self.connection != connection
        {
            return Err(Error::Denied);
        }
        if !Track::valid_identity("linear", &self.external_actor)
            || self.external_actor == self.scope.workspace_id.to_string()
            || self.external_actor == self.scope.team_id.to_string()
        {
            return Err(Error::Invalid("Linear assignee ID"));
        }
        lock_mapping(tx, connection, &self.external_actor, changing).await?;
        if changing {
            // As in revocation, lock affected links before the reader or grants.
            sqlx::query(
                "SELECT l.task_id FROM tracker_links l
                 WHERE l.connection_id=$1 AND l.upstream_assignee=$2
                 ORDER BY l.task_id FOR UPDATE OF l",
            )
            .bind(connection)
            .bind(&self.external_actor)
            .execute(&mut **tx)
            .await?;
        }
        if binding(tx, connection).await?.as_ref() != Some(&self.scope) {
            return Err(Error::Denied);
        }
        let url: String = sqlx::query_scalar(
            "SELECT c.endpoint FROM connections c JOIN operations o ON o.connection_id=c.id
             WHERE c.id=$1 AND o.capability=$2 AND o.definition=$3 FOR SHARE OF o",
        )
        .bind(connection)
        .bind(CAP)
        .bind(Json(linear_issue_read()))
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
        let policy = controls(tx).await?;
        if !endpoint(&url)
            || !policy.allows_source(&format!("connection.{}", connection.simple()))
            || !policy.allows_effect(CAP)
            || policy.require_review.contains(CAP)
        {
            return Err(Error::Denied);
        }
        Ok(())
    }
}

#[derive(FromRow)]
struct Candidate {
    seat_id: Uuid,
    name: String,
    grants: Json<Vec<Grant>>,
}

// One example proves eligibility. Mapping covers this assignee on the
// connection, not just that example. Each actual issue needs its own grant.
async fn choices(
    tx: &mut Tx<'_>,
    reference: &Reference,
    mut after: Option<Uuid>,
    selected: Option<Uuid>,
    excluding: Option<Uuid>,
) -> Result<(Vec<Choice>, Option<Uuid>), Error> {
    let mut items = Vec::new();
    loop {
        let rows: Vec<Candidate> = sqlx::query_as(
            "SELECT s.id AS seat_id,s.name,
                    jsonb_agg(g.grant_spec ORDER BY g.grant_spec->>'resource') AS grants
             FROM seats s JOIN principals p ON p.id=s.principal_id
             JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
             JOIN grants g ON g.seat_id=s.id
             JOIN eligible_bindings b ON b.id=g.binding_id AND b.team_id=s.team_id
             WHERE s.team_id=$1 AND p.enabled AND s.mode<>'replay'
               AND NOT s.paused AND NOT s.release_pending AND r.pack->'capabilities' ? $2
               AND g.revoked_at IS NULL AND b.enabled AND b.connection_id=$3
               AND b.capability=$2 AND b.grant_spec=g.grant_spec
               AND b.grant_spec->>'connection'=b.connection_id::text
               AND b.grant_spec->>'capability'=b.capability
               AND ($4::uuid IS NULL OR s.id>$4) AND ($5::uuid IS NULL OR s.id=$5)
               AND ($6::uuid IS NULL OR s.id<>$6)
             GROUP BY s.id ORDER BY s.id LIMIT 101",
        )
        .bind(reference.scope.local_team)
        .bind(CAP)
        .bind(reference.connection)
        .bind(after)
        .bind(selected)
        .bind(excluding)
        .fetch_all(&mut **tx)
        .await?;
        let end = rows.len() < 101;
        after = rows.last().map(|r| r.seat_id);
        let now = sqlx::query_scalar("SELECT clock_timestamp()")
            .fetch_one(&mut **tx)
            .await?;
        for row in rows {
            if let Some(grant) = row.grants.iter().find(|grant| {
                if grant.include_children || !reference.scope.allows(&grant.resource) {
                    return false;
                }
                let read = effect(reference.connection, grant.resource.clone());
                grant.matches(&read, now) && matches_grants(&row.grants, &read, now)
            }) {
                items.push(Choice {
                    seat_id: row.seat_id,
                    name: row.name,
                    number: grant.resource.clone(),
                });
            }
            if items.len() > 100 {
                items.truncate(100);
                let next = items[99].seat_id;
                return Ok((items, Some(next)));
            }
        }
        if end {
            return Ok((items, None));
        }
    }
}

impl Store {
    pub async fn linear_assignee(
        &self,
        who: &Human,
        connection: Uuid,
        input: Lookup,
    ) -> Result<Page, Error> {
        self.linear_mapping_page(who, connection, input, false)
            .await
    }

    pub async fn linear_reassignment(
        &self,
        who: &Human,
        connection: Uuid,
        input: Lookup,
    ) -> Result<Page, Error> {
        self.linear_mapping_page(who, connection, input, true).await
    }

    async fn linear_mapping_page(
        &self,
        who: &Human,
        connection: Uuid,
        Lookup { reference, after }: Lookup,
        reassign: bool,
    ) -> Result<Page, Error> {
        let mut tx = self.pool.begin().await?;
        reference.check(&mut tx, who, connection, false).await?;
        // A saved owner remains visible when paused or no longer eligible.
        let saved = reference.owner(&mut tx).await?;
        let (owner, generation) = match saved {
            Some((owner, generation)) => (Some(owner), reassign.then_some(generation)),
            None if reassign => return Err(Error::Conflict("This assignee is no longer mapped.")),
            None => (None, None),
        };
        let (items, next_after) = match &owner {
            Some(_) if !reassign => (vec![], None),
            _ => {
                choices(
                    &mut tx,
                    &reference,
                    after,
                    None,
                    owner.as_ref().map(|o| o.seat_id),
                )
                .await?
            }
        };
        log(
            &mut tx,
            who.id(),
            None,
            if reassign {
                "admin.linear_reassignment_inspected"
            } else {
                "admin.linear_assignee_inspected"
            },
            json!({"connection_id":connection,"mapped":owner.is_some(),"count":items.len()}),
        )
        .await?;
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(Page {
            review_context: reassign.then(|| reference.review_context(who)),
            reference,
            owner,
            generation,
            items,
            next_after,
        })
    }

    pub async fn create_linear_assignee(
        &self,
        who: &Human,
        connection: Uuid,
        Create { reference, choice }: Create,
    ) -> Result<(), Error> {
        self.write_linear_mapping(who, connection, reference, choice, None)
            .await
    }

    pub async fn reassign_linear_assignee(
        &self,
        who: &Human,
        connection: Uuid,
        Reassign {
            reference,
            owner,
            generation,
            review_context,
            choice,
        }: Reassign,
    ) -> Result<(), Error> {
        self.write_linear_mapping(
            who,
            connection,
            reference,
            choice,
            Some((owner, generation, review_context)),
        )
        .await
    }

    async fn write_linear_mapping(
        &self,
        who: &Human,
        connection: Uuid,
        reference: Reference,
        choice: Choice,
        reviewed: Option<(Owner, i64, String)>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        reference.check(&mut tx, who, connection, true).await?;
        if let Some((owner, generation, context)) = &reviewed {
            if *context != reference.review_context(who)
                || !reference
                    .owner(&mut tx)
                    .await?
                    .is_some_and(|(current, version)| current == *owner && version == *generation)
            {
                return Err(Error::Conflict(
                    "The Linear mapping changed. Review its current owner.",
                ));
            }
            if owner.seat_id == choice.seat_id {
                return Err(Error::Invalid("Choose a different AI employee."));
            }
        }
        let worker = super::super::eligible_worker(&mut tx, who, choice.seat_id)
            .await?
            .ok_or(Error::Denied)?;
        if worker.team_id != reference.scope.local_team
            || worker.name != choice.name
            || !reference.scope.allows(&choice.number)
            || !allowed_read(
                &mut tx,
                choice.seat_id,
                &effect(connection, choice.number.clone()),
                true,
            )
            .await?
        {
            return Err(Error::Denied);
        }
        // The worker and its deployed grants are locked. Reject an example
        // no longer backed by the same enabled binding as in the chooser.
        let (current, _) = choices(&mut tx, &reference, None, Some(choice.seat_id), None).await?;
        if current.first() != Some(&choice) {
            return Err(Error::Denied);
        }
        Self::save_tracker_mapping(
            &mut tx,
            who,
            connection,
            TrackerBinding {
                external_actor: reference.external_actor,
                seat_id: choice.seat_id,
            },
            reviewed.is_some(),
        )
        .await?;
        if let Some((owner, generation, _)) = reviewed {
            log(
                &mut tx,
                who.id(),
                None,
                "tracker.linear_assignee_reassigned",
                json!({"connection_id":connection,"previous_seat_id":owner.seat_id,
                    "seat_id":choice.seat_id,"previous_generation":generation}),
            )
            .await?;
        }
        if current_human(&mut tx, who).await? != "admin" {
            return Err(Error::Denied);
        }
        tx.commit().await?;
        Ok(())
    }
}
