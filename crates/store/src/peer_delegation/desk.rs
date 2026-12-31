//! Human-facing projections. Names follow directory visibility. Only the
//! recipient's owner can inspect the receiving connection and issue choices.
use super::*;
use crate::work::can_review;

// Match the "Needs review" tab without loading any offer text, task IDs or
// tracker choices. Acceptance and its prerequisites are checked on opening.
pub(crate) async fn incoming_review_count(
    tx: &mut Tx<'_>,
    actor: &Human,
    admin: bool,
) -> Result<Option<i64>, Error> {
    match authenticated(tx, actor).await {
        Ok(()) => {}
        Err(Error::Denied) => return Ok(None),
        Err(error) => return Err(error),
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM peer_delegations d JOIN seats r ON r.id=d.destination
         WHERE d.source_owner <> $1 AND d.revoked_at IS NULL AND d.accepted_at IS NULL
           AND d.expires_at > statement_timestamp()
           AND ($2 OR EXISTS (SELECT 1 FROM memberships m WHERE m.principal_id=$1
                 AND m.team_id=r.team_id AND m.role='owner'))",
    )
    .bind(actor.id)
    .bind(admin)
    .fetch_one(&mut **tx)
    .await?;
    Ok((count > 0).then_some(count))
}

pub(super) async fn visible(tx: &mut Tx<'_>, actor: Uuid, seat: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM seats s JOIN principals a ON a.id=$1
        JOIN principals w ON w.id=s.principal_id
        WHERE s.id=$2 AND (a.kind='admin' OR (w.enabled AND
            (s.public_profile OR EXISTS(SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=a.id)))))")
        .bind(actor).bind(seat).fetch_one(&mut **tx).await?)
}

async fn name(tx: &mut Tx<'_>, actor: Uuid, id: Uuid) -> Result<Value, Error> {
    if !visible(tx, actor, id).await? {
        return Ok(Value::Null);
    }
    Ok(sqlx::query_scalar("SELECT jsonb_build_object('name',s.name,'team',t.label,'role',r.pack->>'title')
        FROM seats s JOIN teams t ON t.id=s.team_id JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
        WHERE s.id=$1").bind(id).fetch_one(&mut **tx).await?)
}

fn action(value: &str) -> &'static str {
    if value == "tracker.issue.rename" {
        "rename"
    } else {
        "read"
    }
}

async fn available(tx: &mut Tx<'_>, r: &Rule) -> Result<bool, Error> {
    if !matches!(owners::state(r), "offered" | "accepted" | "assigned") {
        return Ok(false);
    }
    let check = if r.acceptance.is_some() {
        accepted_ready(tx, r).await
    } else {
        validate(tx, r).await
    };
    match check {
        Ok(()) => Ok(true),
        Err(Error::Denied | Error::Conflict(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

// The sender gets the shared request and the receiving owner's confirmation,
// never the child task, tracker binding, approval arguments or raw receipt.
async fn progress(tx: &mut Tx<'_>, actor: &Human, r: &Rule) -> Result<Value, Error> {
    let receiver = name(tx, actor.id, r.destination).await?;
    let active = available(tx, r).await?;
    Ok(json!({
        "id":r.id, "title":r.offer.title, "status":owners::state(r),
        "receiver":receiver, "expires_at":r.expires_at, "verified_at":r.verified_at,
        "available":active, "can_resume":active && can_resume(tx, r, actor).await?
    }))
}

async fn can_resume(tx: &mut Tx<'_>, r: &Rule, actor: &Human) -> Result<bool, Error> {
    if r.source_owner != actor.id || r.child_id.is_some() || r.acceptance.is_none() {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.id=$1 AND t.state='waiting' AND t.wake_on IS NULL
            AND t.revision=$2 AND t.seat_id=$3
            AND NOT EXISTS(SELECT 1 FROM leases WHERE task_id=t.id)
            AND NOT EXISTS(SELECT 1 FROM task_outcomes WHERE task_id=t.id AND revision=t.revision)
            AND NOT EXISTS(SELECT 1 FROM proposals WHERE task_id=t.id AND state IN ('proposed','dispatching','uncertain'))
            AND EXISTS(SELECT 1 FROM history h WHERE h.task_id=t.id AND h.event='task.held'
               AND (h.detail->>'reason'='model_requested_review'
                    OR (h.detail->>'reason'='handoff_interrupted' AND h.detail->>'handoff_id'=$4))
               AND h.detail->'wait_started'=to_jsonb((extract(epoch FROM t.updated_at)*1000000)::bigint)))"
        ).bind(r.task_id).bind(r.task_revision).bind(r.source_seat).bind(r.id.to_string()).fetch_one(&mut **tx).await?)
}

async fn trackers(tx: &mut Tx<'_>, r: &Rule) -> Result<Vec<Value>, Error> {
    #[derive(FromRow)]
    struct Choice {
        id: Uuid,
        label: String,
        provider: String,
        grant_spec: Json<Grant>,
        definition: Json<openemployee_domain::integrations::Operation>,
    }
    let choices:Vec<Choice>=sqlx::query_as(
        "SELECT c.id,c.label,c.provider,g.grant_spec,o.definition FROM grants g
          JOIN eligible_bindings b ON b.id=g.binding_id AND b.enabled AND b.grant_spec=g.grant_spec
          JOIN connections c ON c.id=b.connection_id AND c.enabled
          JOIN operations o ON o.connection_id=c.id AND o.capability=b.capability
          JOIN seats s ON s.id=g.seat_id AND s.team_id=b.team_id AND (c.team_id IS NULL OR c.team_id=s.team_id)
          WHERE s.id=$1 AND b.capability=$2 AND g.revoked_at IS NULL
            AND ($3::uuid IS NULL OR g.id=$3)
          ORDER BY c.label,c.id,g.id"
    ).bind(r.destination).bind(&r.offer.capability).bind(r.grant_id).fetch_all(&mut **tx).await?;
    let rules = crate::live::controls(tx).await?;
    let mut options = Vec::new();
    for record in choices {
        let g = &record.grant_spec;
        if g.connection != record.id
            || g.capability != r.offer.capability
            || g.expires_at.is_some_and(|at| at <= Utc::now())
            || !rules.allows_source(&format!("connection.{}", record.id.simple()))
            || ![
                Preset::GithubIssues,
                Preset::JiraCloud,
                Preset::JiraDataCenter,
            ]
            .iter()
            .any(|p| {
                p.provider() == record.provider && p.operations().contains(&record.definition.0)
            })
        {
            continue;
        }
        let provider = match record.provider.as_str() {
            "jira.cloud" => "Jira Cloud",
            "jira.data_center" => "Jira Data Center",
            _ => "GitHub Issues",
        };
        let titles = g
            .arguments
            .get("title")
            .map(|allowed| allowed.iter().filter_map(Value::as_str).collect::<Vec<_>>());
        options.push(
            json!({"connection":record.id,"label":record.label,"provider":provider,
            "issue":g.resource,"titles":titles}),
        );
    }
    Ok(options)
}

async fn recipients(
    tx: &mut Tx<'_>,
    actor: Uuid,
    source: Uuid,
    query: &str,
) -> Result<Vec<Value>, Error> {
    let mut entries:Vec<Value>=sqlx::query_scalar(
        "WITH permitted AS (
            SELECT s.id,s.name,t.label AS team,r.pack->>'title' AS role,
                (SELECT jsonb_agg(d->>'id' ORDER BY i)
                 FROM jsonb_array_elements(r.pack->'duties') WITH ORDINALITY AS duties(d,i)) AS duties,
                r.pack->'capabilities' ? 'tracker.issue.read' AS can_read,
                r.pack->'capabilities' ? 'tracker.issue.rename' AS can_rename
            FROM seats s JOIN teams t ON t.id=s.team_id
            JOIN principals w ON w.id=s.principal_id AND w.enabled
            JOIN principals a ON a.id=$1 AND a.enabled
            JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
            WHERE s.id<>$2 AND NOT s.paused AND NOT s.release_pending AND s.mode IN ('supervised','autonomous')
              AND r.pack->'capabilities' ? 'task.receive' AND r.pack->'capabilities' ?| ARRAY['tracker.issue.read','tracker.issue.rename']
              AND (a.kind='admin' OR s.public_profile OR EXISTS(
                 SELECT 1 FROM memberships m WHERE m.team_id=s.team_id AND m.principal_id=a.id))
        ), named AS (
            SELECT *,count(*) OVER (PARTITION BY lower(name),lower(team),lower(role))>1 AS ambiguous FROM permitted
        ) SELECT to_jsonb(named) FROM named
          WHERE strpos(lower(concat_ws(' ',name,team,role)),lower($3))>0
          ORDER BY name,team,role,id LIMIT 51"
    ).bind(actor).bind(source).bind(query).fetch_all(&mut **tx).await?;
    let policy = crate::live::controls(tx).await?;
    for item in &mut entries {
        if !policy.allows_effect("tracker.issue.read") {
            item["can_read"] = json!(false);
        }
        if !policy.allows_effect("tracker.issue.rename") {
            item["can_rename"] = json!(false);
        }
    }
    Ok(entries)
}

impl Store {
    pub async fn handoff_review(&self, actor: &Human, id: Uuid) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, actor).await?;
        let r = rule(&mut tx, id).await?;
        let (source, recipient) = parties(&mut tx, &r, actor.id).await?;
        if !source && !recipient {
            return Err(Error::NotFound);
        }
        let sender = name(&mut tx, actor.id, r.source_seat).await?;
        let receiver = name(&mut tx, actor.id, r.destination).await?;
        let status = owners::state(&r);
        let active = available(&mut tx, &r).await?;
        let may_accept = active && recipient && r.source_owner != actor.id && status == "offered";
        let mut item = json!({"id":id,"sender":sender,"receiver":receiver,"status":status,
            "title":r.offer.title,"instruction":r.offer.instruction,"action":action(&r.offer.capability),
            "expires_at":r.expires_at,"verified_at":r.verified_at,"incoming":recipient && actor.id!=r.source_owner,
            "can_accept":may_accept,"can_withdraw":!matches!(status,"revoked"|"reviewed"),
            "available":active,"recipient_duty":r.offer.recipient_duty});
        if source
            && crate::task_evidence::readable(&mut tx, r.task_id, actor.id).await?
            && crate::live::reply_access(&mut tx, r.task_id, r.source_seat, true).await?
        {
            item["task"] = json!(r.task_id);
            item["can_resume"] = json!(active && can_resume(&mut tx, &r, actor).await?);
        }
        if recipient {
            item["child"] = json!(r.child_id);
            let choices = trackers(&mut tx, &r).await?;
            if may_accept {
                item["trackers"] = json!(choices);
                item["digest"] = json!(r.digest);
                let count:i64=sqlx::query_scalar("SELECT count(*) FROM tasks WHERE seat_id=$1 AND state NOT IN ('closed','done','canceled')")
                    .bind(r.destination).fetch_one(&mut *tx).await?;
                item["open_tasks"] = json!(count);
            } else if let (Some(accepted), Some(choice)) = (&r.acceptance, choices.first()) {
                item["approved"] = json!({"provider":choice["provider"],"tracker":choice["label"],
                    "issue":choice["issue"],"new_title":accepted.effect.arguments.get("title"),
                    "max_open_tasks":accepted.max_open_tasks});
            }
        }
        log(&mut tx, actor.id, None, "peer.inspected", json!({"id":id})).await?;
        tx.commit().await?;
        Ok(item)
    }

    pub async fn resume_handoff(&self, actor: &Human, id: Uuid) -> Result<(), Error> {
        self.resume_handoff_from(actor, None, id).await
    }

    pub async fn resume_mobile_handoff(
        &self,
        actor: &Human,
        device: Uuid,
        id: Uuid,
    ) -> Result<(), Error> {
        self.resume_handoff_from(actor, Some(device), id).await
    }

    async fn resume_handoff_from(
        &self,
        actor: &Human,
        device: Option<Uuid>,
        id: Uuid,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, actor).await?;
        let task: Uuid = sqlx::query_scalar(
            "SELECT task_id FROM peer_delegations WHERE id=$1 AND source_owner=$2",
        )
        .bind(id)
        .bind(actor.id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::NotFound)?;
        lock_task(&mut tx, task).await?;
        let r = rule(&mut tx, id).await?;
        if !can_resume(&mut tx, &r, actor).await?
            || crate::collaboration::unresolved_family(&mut tx, task).await?
            || !crate::live::reply_access(&mut tx, task, r.source_seat, true).await?
        {
            return Err(Error::Conflict("the task needs a different review"));
        }
        accepted_ready(&mut tx, &r).await?;
        authenticated(&mut tx, actor).await?;
        sqlx::query("UPDATE tasks SET state='queued',ready_at=clock_timestamp(),updated_at=clock_timestamp() WHERE id=$1")
            .bind(task).execute(&mut *tx).await?;
        log(
            &mut tx,
            actor.id,
            Some(task),
            "peer.resumed",
            json!({"id":id}),
        )
        .await?;
        if let Some(device) = device {
            crate::mobile::current_device(&mut tx, actor, device).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn handoff_inbox(
        &self,
        actor: &Human,
        query: &str,
        tab: &str,
        before: Option<Uuid>,
    ) -> Result<Value, Error> {
        if query.len() > 256 || !matches!(tab, "all" | "review" | "outgoing" | "incoming") {
            return Err(Error::Invalid("handoff search"));
        }
        let mut tx = self.postgres().begin().await?;
        authenticated(&mut tx, actor).await?;
        let page: Value = sqlx::query_scalar(include_str!("inbox.sql"))
            .bind(actor.id)
            .bind(query.trim())
            .bind(tab)
            .bind(before)
            .fetch_one(&mut *tx)
            .await?;
        let ids = page["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| &item["id"])
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            log(
                &mut tx,
                actor.id,
                None,
                "peer.list_inspected",
                json!({"ids":ids}),
            )
            .await?;
        }
        tx.commit().await?;
        Ok(page)
    }

    pub async fn handoff_options(
        &self,
        actor: &Human,
        task: Uuid,
        query: &str,
    ) -> Result<Value, Error> {
        if query.len() > 256 {
            return Err(Error::Invalid("employee search"));
        }
        let mut tx = self.postgres().begin().await?;
        current_human(&mut tx, actor).await?;
        let parent = lock_task(&mut tx, task).await?;
        if !can_review(&mut tx, actor.id, parent.team_id).await?
            || !crate::task_evidence::readable(&mut tx, task, actor.id).await?
            || !crate::live::reply_access(&mut tx, task, parent.seat_id, true).await?
        {
            return Err(Error::NotFound);
        }
        let signed = match authenticated(&mut tx, actor).await {
            Ok(()) => true,
            Err(Error::Denied) => false,
            Err(e) => return Err(e),
        };
        let owns = owner(&mut tx, actor.id, parent.team_id).await?;
        if let Some((id, source_owner)) = sqlx::query_as::<_, (Uuid, Uuid)>(
            "SELECT id,source_owner FROM peer_delegations WHERE child_id=$1",
        )
        .bind(task)
        .fetch_optional(&mut *tx)
        .await?
        {
            return Ok(
                json!({"kind":"received","id":id,"can_review":signed && owns && actor.id!=source_owner,
                "can_approve":signed && actor.id!=source_owner}),
            );
        }
        if !owns || !signed {
            return Ok(json!({"kind":"unavailable"}));
        }
        // Verification advances the source revision exactly once. A later edit
        // or takeover must not carry the old confirmation onto new work.
        let recent: Option<Rule> = sqlx::query_as(
            "SELECT * FROM peer_delegations WHERE task_id=$1 AND source_seat=$2
             AND (task_revision=$3 OR (task_revision=$3-1 AND verified_at IS NOT NULL AND revoked_at IS NULL))
             ORDER BY task_revision DESC, (revoked_at IS NULL OR child_id IS NOT NULL) DESC,
                      created_at DESC, id DESC LIMIT 1",
        )
        .bind(task)
        .bind(parent.seat_id)
        .bind(parent.revision)
        .fetch_optional(&mut *tx)
        .await?;
        let mut info = json!({"kind":"unavailable"});
        if let Some(r) = recent {
            info["revision"] = json!(parent.revision);
            info["progress"] = progress(&mut tx, actor, &r).await?;
            // Resolving progress can wait on another team's tracker grant.
            // The shared handoff stays visible; these details belong to the parent.
            authenticated(&mut tx, actor).await?;
            if !crate::work::recovery_sources_readable(&mut tx, task, parent.seat_id, actor.id)
                .await?
            {
                return Err(Error::NotFound);
            }
            log(
                &mut tx,
                actor.id,
                None,
                "peer.inspected",
                json!({"id":r.id}),
            )
            .await?;
            if r.task_revision == parent.revision
                && (r.revoked_at.is_none() || r.child_id.is_some())
            {
                info["kind"] = json!("sent");
                info["id"] = json!(r.id);
                tx.commit().await?;
                return Ok(info);
            }
        }
        let eligible:bool=sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM tasks t JOIN intake i ON i.task_id=t.id AND i.provider='direct'
              JOIN seats s ON s.id=t.seat_id JOIN role_versions r ON r.role=s.role AND r.digest=s.role_digest
              JOIN principals h ON h.id=t.requester_id AND h.enabled AND i.connection=h.id
              JOIN principals w ON w.id=s.principal_id AND w.enabled
              WHERE t.id=$1 AND t.parent_id IS NULL AND t.state IN ('queued','running','waiting')
                AND NOT s.paused AND NOT s.release_pending AND s.mode IN ('supervised','autonomous')
                AND r.pack->'capabilities' ? 'task.delegate'
                AND NOT EXISTS(SELECT 1 FROM task_delegations WHERE task_id=t.id)
                AND NOT EXISTS(SELECT 1 FROM task_calculations WHERE task_id=t.id)
                AND task_knowledge_current(t.id))"
        ).bind(task).fetch_one(&mut *tx).await?;
        let controls = crate::live::controls(&mut tx).await?;
        if !eligible
            || ![SEND, RECEIVE]
                .iter()
                .all(|cap| controls.allows_effect(cap) && !controls.require_review.contains(*cap))
            || !controls.allows_source("peer.assignment")
        {
            tx.commit().await?;
            return Ok(info);
        }
        let source = seat(&mut tx, parent.seat_id).await?;
        let duties = source
            .pack
            .duties
            .iter()
            .map(|d| json!({"id":d.id,"description":d.description}))
            .collect::<Vec<_>>();
        let promises: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('id',c.id,'outcome',c.outcome,'due_at',c.due_at)
             FROM commitment_tasks ct JOIN commitments c ON c.id=ct.commitment_id
             WHERE ct.task_id=$1 AND c.seat_id=$2 AND c.state IN ('planned','communicated')
               AND c.due_at>clock_timestamp() ORDER BY c.due_at,c.id LIMIT 100",
        )
        .bind(task)
        .bind(parent.seat_id)
        .fetch_all(&mut *tx)
        .await?;
        let mut people = recipients(&mut tx, actor.id, parent.seat_id, query.trim()).await?;
        let more = people.len() > 50;
        people.truncate(50);
        let from = name(&mut tx, actor.id, parent.seat_id).await?;
        log(
            &mut tx,
            actor.id,
            Some(task),
            "peer.choices_inspected",
            json!({}),
        )
        .await?;
        tx.commit().await?;
        let mut choices = json!({"kind":"available","revision":parent.revision,"from":from,"duties":duties,
                   "commitments":promises,"recipients":people,"more":more});
        if let Some(progress) = info.get_mut("progress") {
            choices["progress"] = progress.take();
        }
        Ok(choices)
    }
}
