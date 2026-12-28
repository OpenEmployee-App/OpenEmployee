use chrono::{DateTime, Utc};
use openemployee_domain::{canonical_json, sha256};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

pub(crate) mod requests;
mod round_status;
pub use round_status::RoundCounts;

use crate::{
    Error, Human, Store, checked_endpoint,
    jobs::{lock_task, text_ok},
    work::{Tx, can_review, current_human, log},
};

// Keep link-only presentation and callback eligibility on the same list.
const DESK_ONLY: &[&str] = &[
    openemployee_domain::presets::linear_comment::CAPABILITY,
    openemployee_domain::presets::jira_comment::CAPABILITY,
    openemployee_domain::presets::jira_comment::DC_CAPABILITY,
    openemployee_domain::presets::jira_create::CAPABILITY,
    openemployee_domain::presets::jira_create::DC_CAPABILITY,
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardSettings {
    pub desk_url: String,
    #[serde(default)]
    pub approvals: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CardIssue {
    pub connection: Uuid,
    pub external_actor: String,
    pub employee_id: Uuid,
    pub revision: i64,
    pub instruction: Option<String>,
    pub proposal_id: Option<Uuid>,
}

#[derive(Serialize, FromRow)]
pub struct CardRecipient {
    pub connection: Uuid,
    pub channel: String,
    pub employee_id: Uuid,
    pub name: String,
    pub external_actor: String,
}

#[derive(Serialize, FromRow)]
pub struct CardEntry {
    pub id: Uuid,
    pub employee_id: Uuid,
    pub name: String,
    pub instruction: String,
    pub state: String,
    pub proposal_id: Option<Uuid>,
    pub evidence: Option<String>,
    pub expires_at: DateTime<Utc>,
}

pub struct ChatActor {
    pub connection: Uuid,
    pub provider: &'static str,
    pub realm: String,
    pub external_actor: String,
}

#[derive(FromRow)]
pub struct CardInbox {
    pub action_ref: Uuid,
    pub task_id: Uuid,
    pub instruction: String,
    pub state: String,
    pub effect: Option<Value>,
    pub desk_only: bool,
    pub desk_url: String,
}

#[derive(Deserialize, Serialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CardAction {
    Accept,
    Complete,
    Approve,
}

pub struct CardEvent {
    pub actor: ChatActor,
    pub event_id: String,
    pub action_ref: Uuid,
    pub action: CardAction,
    pub evidence: Option<String>,
}

#[derive(FromRow)]
struct Recipient {
    employee_id: Uuid,
    settings_revision: Uuid,
    approvals: bool,
    team_id: Option<Uuid>,
}

#[derive(FromRow)]
struct PendingCard {
    state: String,
    issued_by: Uuid,
    proposal_id: Option<Uuid>,
    proposal_digest: Option<String>,
    expires_at: DateTime<Utc>,
}

async fn recipient(
    tx: &mut Tx<'_>,
    connection: Uuid,
    external: &str,
    transport: Option<&ChatActor>,
) -> Result<Recipient, Error> {
    // Take this lock before reading the mapping, so a concurrent rebind cannot
    // leave us with a pre-rebind snapshot after waiting on the connection.
    sqlx::query("SELECT id FROM connections WHERE id=$1 AND enabled FOR SHARE")
        .bind(connection)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    let recipient: Recipient = sqlx::query_as("SELECT p.id AS employee_id,c.team_id,s.revision AS settings_revision,s.approvals
        FROM chat_card_settings s JOIN connections c ON c.id=s.connection_id
        JOIN chat_actor_directory d ON d.connection_id=c.id AND d.external_actor=$2 AND d.provider=c.provider
        JOIN principals p ON p.id=d.employee_id AND p.enabled AND p.kind IN ('admin','employee')
        WHERE c.id=$1 AND c.enabled AND ($3::text IS NULL OR (c.provider=$3 AND d.realm=$4))
        FOR SHARE OF s,c,p")
        .bind(connection).bind(external).bind(transport.map(|actor| actor.provider)).bind(transport.map(|actor| &actor.realm))
        .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    Ok(recipient)
}

pub(crate) async fn fence_rebind(
    tx: &mut Tx<'_>,
    connection: Uuid,
    external: &str,
    employee: Uuid,
) -> Result<(), Error> {
    sqlx::query("SELECT id FROM connections WHERE id=$1 AND enabled FOR UPDATE")
        .bind(connection)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    sqlx::query(
        "UPDATE task_reply_routes r SET withdrawn_at=clock_timestamp() FROM tasks t
         WHERE t.id=r.task_id AND r.connection_id=$1 AND r.external_actor=$2
           AND t.requester_id<>$3 AND r.withdrawn_at IS NULL AND r.provider IN ('slack','teams')",
    )
    .bind(connection)
    .bind(external)
    .bind(employee)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE chat_cards SET state='withdrawn' WHERE connection_id=$1 AND external_actor=$2
        AND employee_id<>$3 AND state IN ('offered','accepted')",
    )
    .bind(connection)
    .bind(external)
    .bind(employee)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl Store {
    pub async fn act_on_card(&self, event: CardEvent) -> Result<bool, Error> {
        let actor = &event.actor;
        if !text_ok(&event.event_id, 512)
            || event
                .evidence
                .as_ref()
                .is_some_and(|note| !text_ok(note, 2000))
            || (event.action == CardAction::Complete) != event.evidence.is_some()
        {
            return Err(Error::Invalid("card input"));
        }
        let mut tx = self.pool.begin().await?;
        let (task_id, card_id): (Uuid, Uuid) = sqlx::query_as(
            "SELECT task_id,id FROM chat_cards WHERE action_ref=$1 AND connection_id=$2 AND external_actor=$3",
        )
        .bind(event.action_ref)
        .bind(actor.connection)
        .bind(&actor.external_actor)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Denied)?;
        let task = lock_task(&mut tx, task_id).await?;
        let target = recipient(
            &mut tx,
            actor.connection,
            &actor.external_actor,
            Some(actor),
        )
        .await?;
        let fingerprint = sha256(&canonical_json(&json!([
            card_id,
            actor.external_actor,
            target.employee_id,
            event.action,
            event.evidence
        ])));
        let inserted=sqlx::query("INSERT INTO chat_card_callbacks(connection_id,event_id,card_id,fingerprint) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(actor.connection).bind(&event.event_id).bind(card_id).bind(&fingerprint).execute(&mut *tx).await?;
        if inserted.rows_affected() == 0 {
            let previous:String=sqlx::query_scalar("SELECT fingerprint FROM chat_card_callbacks WHERE connection_id=$1 AND event_id=$2")
                .bind(actor.connection).bind(&event.event_id).fetch_one(&mut *tx).await?;
            if previous != fingerprint {
                return Err(Error::Conflict("inconsistent card callback"));
            }
            return Ok(false);
        }
        let card: PendingCard=sqlx::query_as("SELECT c.state,c.issued_by,c.proposal_id,c.proposal_digest,c.expires_at FROM chat_cards c
            JOIN seats s ON s.id=c.seat_id WHERE c.id=$1 AND c.employee_id=$2 AND c.settings_revision=$3
            AND s.id=$4 AND NOT s.paused AND c.revision=$5 AND c.policy_revision=s.policy_revision
            AND c.expires_at>clock_timestamp() AND c.state IN ('offered','accepted')
            AND NOT EXISTS(SELECT FROM proposals p WHERE p.id=c.proposal_id AND p.effect->>'capability'=ANY($6))
            FOR UPDATE OF c")
            .bind(card_id).bind(target.employee_id).bind(target.settings_revision).bind(task.seat_id).bind(task.revision)
            .bind(DESK_ONLY)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("expired or stale card"))?;
        if target.team_id.is_some_and(|team| team != task.team_id)
            || !can_review(&mut tx, card.issued_by, task.team_id).await?
        {
            return Err(Error::Denied);
        }
        let (state, approval) = match (
            event.action,
            card.state.as_str(),
            card.proposal_id,
            task.state.as_str(),
        ) {
            (CardAction::Accept, "offered", None, "waiting") => ("accepted", None),
            (CardAction::Complete, "accepted", None, "waiting") => ("completed", None),
            (CardAction::Approve, "offered", Some(proposal), "waiting_approval")
                if target.approvals =>
            {
                let approval = Self::approve_in(
                    &mut tx,
                    &Human::internal(target.employee_id),
                    proposal,
                    card.proposal_digest.as_deref().ok_or(Error::Denied)?,
                )
                .await?;
                ("approved", Some(approval))
            }
            _ => return Err(Error::Conflict("card action is unavailable")),
        };
        sqlx::query("UPDATE chat_cards SET state=$2,evidence=$3 WHERE id=$1")
            .bind(card_id)
            .bind(state)
            .bind(event.evidence)
            .execute(&mut *tx)
            .await?;
        log(
            &mut tx,
            target.employee_id,
            Some(task_id),
            "card.responded",
            json!({"card":card_id,"state":state,"provider":actor.provider}),
        )
        .await?;
        if let Some(approval) = approval {
            approval.on_card(card.expires_at).commit(tx).await?;
        } else {
            let valid: bool = sqlx::query_scalar("SELECT $1>clock_timestamp()")
                .bind(card.expires_at)
                .fetch_one(&mut *tx)
                .await?;
            if !valid {
                tx.rollback().await?;
                return Err(Error::Conflict("expired or stale card"));
            }
            tx.commit().await?;
        }
        Ok(true)
    }

    pub async fn card_inbox(&self, actor: &ChatActor) -> Result<Option<CardInbox>, Error> {
        let mut tx = self.pool.begin().await?;
        let target = recipient(
            &mut tx,
            actor.connection,
            &actor.external_actor,
            Some(actor),
        )
        .await?;
        let card=sqlx::query_as("SELECT c.action_ref,c.task_id,c.instruction,c.state,
            CASE WHEN NOT proof.required THEN p.effect END AS effect,proof.required AS desk_only,config.desk_url
            FROM chat_cards c JOIN chat_card_settings config ON config.connection_id=c.connection_id
            JOIN tasks t ON t.id=c.task_id JOIN seats s ON s.id=t.seat_id
            LEFT JOIN proposals p ON p.id=c.proposal_id
            CROSS JOIN LATERAL (SELECT coalesce(p.effect->>'capability'=ANY($6),false) OR coalesce((SELECT (rules#>'{review_proof,capabilities}') ? (p.effect->>'capability')
                FROM company_control_versions ORDER BY revision DESC LIMIT 1),false) AS required) proof
            WHERE c.connection_id=$1 AND c.external_actor=$2 AND c.employee_id=$3 AND c.settings_revision=$4
            AND task_knowledge_readable(t.id,c.employee_id) AND task_knowledge_current(t.id)
            AND c.revision=t.revision AND c.seat_id=s.id AND c.policy_revision=s.policy_revision AND NOT s.paused
            AND c.state IN ('offered','accepted') AND c.expires_at>clock_timestamp()
            AND ($5::uuid IS NULL OR s.team_id=$5)
            AND EXISTS(SELECT 1 FROM principals i LEFT JOIN memberships m ON m.principal_id=i.id AND m.team_id=s.team_id
                WHERE i.id=c.issued_by AND i.enabled AND (i.kind='admin' OR m.role IN ('owner','reviewer')))
            AND ((c.proposal_id IS NULL AND t.state='waiting') OR (config.approvals AND t.state='waiting_approval'
                AND p.state='proposed' AND p.digest=c.proposal_digest AND p.task_id=t.id AND p.revision=t.revision AND p.policy_revision=s.policy_revision
                AND EXISTS(SELECT 1 FROM principals a LEFT JOIN memberships m ON m.principal_id=a.id AND m.team_id=s.team_id
                    WHERE a.id=c.employee_id AND (a.kind='admin' OR m.role IN ('owner','reviewer')))))
            ORDER BY c.expires_at,c.created_at,c.id LIMIT 1")
            .bind(actor.connection).bind(&actor.external_actor).bind(target.employee_id).bind(target.settings_revision).bind(target.team_id)
            .bind(DESK_ONLY)
            .fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(card)
    }

    pub async fn issue_card(
        &self,
        human: &Human,
        task: Uuid,
        issue: CardIssue,
    ) -> Result<Uuid, Error> {
        self.issue_card_once(human, task, issue, None).await
    }

    pub async fn issued_card(
        &self,
        human: &Human,
        task: Uuid,
        key: Uuid,
    ) -> Result<Option<Uuid>, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        // Serialize with creation before looking for a committed receipt.
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let id = sqlx::query_scalar(
            "SELECT id FROM chat_cards WHERE issued_by=$1 AND issue_request_id=$2 AND task_id=$3 AND seat_id=$4",
        ).bind(human.id).bind(key).bind(task).bind(item.seat_id)
        .fetch_optional(&mut *tx).await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn issue_card_once(
        &self,
        human: &Human,
        task: Uuid,
        issue: CardIssue,
        key: Option<Uuid>,
    ) -> Result<Uuid, Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::Denied);
        }
        let fingerprint = if let Some(key) = key {
            if key.is_nil() {
                return Err(Error::Invalid("request key"));
            }
            let fingerprint = sha256(&canonical_json(&json!([task, item.seat_id, &issue])));
            if let Some((id, prior)) = sqlx::query_as::<_, (Uuid, String)>(
                "SELECT id,issue_fingerprint FROM chat_cards WHERE issued_by=$1 AND issue_request_id=$2",
            ).bind(human.id).bind(key).fetch_optional(&mut *tx).await? {
                return if prior == fingerprint {
                    Ok(id)
                } else {
                    Err(Error::Conflict("request key already used"))
                }
            }
            Some(fingerprint)
        } else {
            None
        };
        let target = recipient(&mut tx, issue.connection, &issue.external_actor, None).await?;
        if target.employee_id != issue.employee_id
            || !crate::task_evidence::readable(&mut tx, task, target.employee_id).await?
            || target.team_id.is_some_and(|team| team != item.team_id)
        {
            return Err(Error::Denied);
        }
        if item.revision != issue.revision {
            return Err(Error::Conflict("stale task revision"));
        }
        let (instruction, digest) = match (issue.proposal_id, issue.instruction) {
            (Some(id), None) if item.state == "waiting_approval" && target.approvals => {
                if !can_review(&mut tx, target.employee_id, item.team_id).await? {
                    return Err(Error::Denied);
                }
                let (digest,effect):(String,Value)=sqlx::query_as("SELECT p.digest,p.effect FROM proposals p JOIN seats s ON s.id=$4
                    WHERE p.id=$1 AND p.task_id=$2 AND p.revision=$3 AND p.policy_revision=s.policy_revision AND p.state='proposed'")
                    .bind(id).bind(task).bind(item.revision).bind(item.seat_id).fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
                if !effect["capability"]
                    .as_str()
                    .is_some_and(|cap| DESK_ONLY.contains(&cap))
                    && serde_json::to_string_pretty(&effect)?.len() > 2000
                {
                    return Err(Error::Conflict("use the work page for this effect"));
                }
                ("Review this exact action".to_owned(), Some(digest))
            }
            (None, Some(text)) if item.state == "waiting" && text_ok(&text, 1200) => (text, None),
            _ => {
                return Err(Error::Conflict(
                    "the requested card is not enabled or does not match the task",
                ));
            }
        };
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO chat_cards(id,task_id,seat_id,revision,policy_revision,connection_id,settings_revision,
             employee_id,external_actor,issued_by,proposal_id,proposal_digest,instruction,state,expires_at,
             issue_request_id,issue_fingerprint)
            SELECT $1,$2,s.id,$4,s.policy_revision,$5,$6,$7,$8,$9,$10,$11,$12,'offered',
                clock_timestamp()+CASE WHEN $10::uuid IS NULL THEN interval '7 days' ELSE interval '15 minutes' END,$13,$14
            FROM seats s WHERE s.id=$3 AND NOT s.paused
            ON CONFLICT (issued_by,issue_request_id) WHERE issue_request_id IS NOT NULL DO NOTHING RETURNING id")
            .bind(id).bind(task).bind(item.seat_id).bind(item.revision).bind(issue.connection).bind(target.settings_revision)
            .bind(target.employee_id).bind(issue.external_actor).bind(human.id).bind(issue.proposal_id).bind(digest).bind(instruction)
            .bind(key).bind(fingerprint)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("request unavailable or key already used"))?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "card.issued",
            json!({"card":id,"employee":target.employee_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }

    pub async fn task_cards(&self, human: &Human, task: Uuid) -> Result<Vec<CardEntry>, Error> {
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, human.id).await?
        {
            return Err(Error::NotFound);
        }
        let rows=sqlx::query_as("SELECT c.id,c.employee_id,p.name,c.instruction,c.proposal_id,c.evidence,c.expires_at,
            CASE WHEN c.state NOT IN ('offered','accepted') THEN c.state
                WHEN c.expires_at <= clock_timestamp() THEN 'expired'
                WHEN c.revision<>t.revision OR c.policy_revision<>s.policy_revision OR
                    t.state<>CASE WHEN c.proposal_id IS NULL THEN 'waiting' ELSE 'waiting_approval' END THEN 'stale'
                ELSE c.state END AS state
            FROM chat_cards c JOIN principals p ON p.id=c.employee_id JOIN tasks t ON t.id=c.task_id
            JOIN seats s ON s.id=c.seat_id WHERE c.task_id=$1 AND c.seat_id=$2 ORDER BY c.created_at DESC LIMIT 100")
            .bind(task).bind(item.seat_id).fetch_all(&mut *tx).await?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.cards_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn card_recipients(
        &self,
        human: &Human,
        task: Uuid,
        search: &str,
    ) -> Result<Vec<CardRecipient>, Error> {
        if search.len() > 128 {
            return Err(Error::Invalid("employee search"));
        }
        let mut tx = self.pool.begin().await?;
        let kind = current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        let rows=sqlx::query_as("SELECT c.id AS connection,c.label AS channel,p.id AS employee_id,p.name,d.external_actor
            FROM chat_actor_directory d JOIN connections c ON c.id=d.connection_id AND c.provider=d.provider
            JOIN chat_card_settings g ON g.connection_id=c.id JOIN principals p ON p.id=d.employee_id
            WHERE p.enabled AND p.kind IN ('admin','employee') AND c.enabled AND (c.team_id IS NULL OR c.team_id=$1)
            AND (strpos(lower(p.name),lower($3))>0 OR d.external_actor=$3)
            AND ($2='waiting' OR ($2='waiting_approval' AND g.approvals AND (p.kind='admin' OR EXISTS(
                SELECT 1 FROM memberships m WHERE m.principal_id=p.id AND m.team_id=$1 AND m.role IN ('reviewer','owner')))))
            ORDER BY p.name,c.label,c.id,d.external_actor LIMIT 30")
            .bind(item.team_id).bind(item.state).bind(search.trim()).fetch_all(&mut *tx).await?;
        if kind == "admin" {
            log(
                &mut tx,
                human.id,
                Some(task),
                "admin.card_recipients_inspected",
                json!({}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn withdraw_card(&self, human: &Human, task: Uuid, card: Uuid) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        current_human(&mut tx, human).await?;
        let item = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, human.id, item.team_id).await? {
            return Err(Error::NotFound);
        }
        sqlx::query("UPDATE chat_cards SET state='withdrawn' WHERE id=$1 AND task_id=$2 AND seat_id=$3 AND state IN ('offered','accepted') RETURNING id")
            .bind(card).bind(task).bind(item.seat_id).fetch_optional(&mut *tx).await?.ok_or(Error::Conflict("card is unavailable"))?;
        log(
            &mut tx,
            human.id,
            Some(task),
            "card.withdrawn",
            json!({"card":card}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn configure_cards(
        &self,
        human: &Human,
        connection: Uuid,
        settings: Option<CardSettings>,
    ) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        let enabled = settings.is_some();
        if let Some(settings) = settings {
            let desk = checked_endpoint(&settings.desk_url)?;
            if desk.path() != "/" || desk.as_str().len() > 512 {
                return Err(Error::Invalid("desk origin"));
            }
            sqlx::query("INSERT INTO chat_card_settings(connection_id,revision,desk_url,approvals)
                SELECT id,$2,$3,$4 FROM connections WHERE id=$1 AND enabled AND provider IN ('slack','teams')
                ON CONFLICT(connection_id) DO UPDATE SET revision=excluded.revision,desk_url=excluded.desk_url,approvals=excluded.approvals RETURNING revision")
                .bind(connection).bind(Uuid::new_v4()).bind(desk.as_str()).bind(settings.approvals)
                .fetch_optional(&mut *tx).await?.ok_or(Error::NotFound)?;
        } else {
            sqlx::query("DELETE FROM chat_card_settings WHERE connection_id=$1")
                .bind(connection)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE chat_cards SET state='withdrawn' WHERE connection_id=$1 AND state IN ('offered','accepted')")
            .bind(connection).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id,
            None,
            "cards.configured",
            json!({"connection":connection,"enabled":enabled}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
}
