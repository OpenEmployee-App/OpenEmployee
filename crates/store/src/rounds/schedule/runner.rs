use super::*;

async fn permission_gap(
    tx: &mut Tx<'_>,
    s: &Schedule,
    rows: &[Participant],
) -> Result<Option<&'static str>, Error> {
    if rows.len() != s.definition.reports.len() + 1 {
        return Ok(Some("roster_changed"));
    }
    if rows.iter().any(|r| !r.available) {
        return Ok(Some("seat_unavailable"));
    }
    if rows.iter().any(|r| !r.requested) {
        return Ok(Some("request_access_changed"));
    }
    let valid: bool = sqlx::query_scalar(
        "SELECT count(*)=$2 FROM team_round_schedule_seats r
        JOIN seats s ON s.id=r.seat_id AND r.mode=s.mode AND r.principal_id=s.principal_id
        AND r.role_digest=s.role_digest AND s.team_id=$3
        WHERE r.schedule_id=$1 AND ($4 OR s.company_requests OR seat_request_granted(s.id,$5))",
    )
    .bind(s.id)
    .bind(rows.len() as i64)
    .bind(s.team_id)
    .bind(s.owner_admin)
    .bind(s.owner_id)
    .fetch_one(&mut **tx)
    .await?;
    if !valid {
        return Ok(Some("roster_changed"));
    }
    // Worker proof can remain valid after the escalation owner loses access.
    // Automatic issue and manual resume both require the full previous roster.
    let incomplete: bool = sqlx::query_scalar(concat!(
        include_str!("../readable.sql"),
        "prior AS (SELECT round_id FROM team_round_occurrences
            WHERE schedule_id=$2 AND state='issued')
         SELECT EXISTS(SELECT FROM prior o WHERE NOT EXISTS (
            SELECT FROM readable_rounds r WHERE r.id=o.round_id AND r.team_id=$3
              AND task_knowledge_current(r.task_id)
              AND (SELECT count(*) FROM team_round_proof p WHERE p.round_id=r.id
                   AND p.verified_at IS NOT NULL)=$4))"
    ))
    .bind(s.owner_id)
    .bind(s.id)
    .bind(s.team_id)
    .bind(s.definition.reports.len() as i64)
    .fetch_one(&mut **tx)
    .await?;
    Ok(incomplete.then_some("prior_incomplete"))
}

async fn expire(tx: &mut Tx<'_>, id: Uuid) -> Result<u64, Error> {
    Ok(sqlx::query(
        "UPDATE team_round_occurrences SET state='missed'
        WHERE schedule_id=$1 AND state='planned' AND check_at<=clock_timestamp()",
    )
    .bind(id)
    .execute(&mut **tx)
    .await?
    .rows_affected())
}

async fn outstanding(tx: &mut Tx<'_>, id: Uuid) -> Result<bool, Error> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM team_round_occurrences
        WHERE schedule_id=$1 AND state='planned')",
    )
    .bind(id)
    .fetch_one(&mut **tx)
    .await?)
}

async fn issue(
    tx: &mut Tx<'_>,
    s: &Schedule,
    rows: &[Participant],
    date: Occurrence,
) -> Result<Uuid, Error> {
    let manager = rows
        .iter()
        .find(|r| r.id == s.seat_id)
        .ok_or(Error::Denied)?;
    let mut plan = s.definition.plan(&date.period);
    plan.check_at = date.check_at;
    plan.due_at = date.due_at;
    let task = Uuid::new_v4();
    let replay = manager.mode == "replay";
    let input = if replay {
        json!({"resource":format!("demo/{}/{}",manager.role,task),"field":"status","value":"verified","expected_revision":0})
    } else {
        json!({"round":{"schedule_id":s.id,"period":date.period,"duty":plan.duty,"outcome":plan.outcome,
            "check_at":date.check_at,"due_at":date.due_at}})
    };
    sqlx::query(
        "INSERT INTO tasks(id,seat_id,requester_id,title,input,state)
        VALUES($1,$2,$3,$4,$5,'queued')",
    )
    .bind(task)
    .bind(s.seat_id)
    .bind(s.owner_id)
    .bind(&plan.outcome)
    .bind(input)
    .execute(&mut **tx)
    .await?;
    log(tx,manager.principal_id,Some(task),"task.assigned",json!({"seat_id":manager.id,
        "schedule_id":s.id,"schedule_revision":s.revision,"approved_by":s.owner_id,"period":date.period})).await?;
    let seats = rows
        .iter()
        .filter(|r| r.id != manager.id)
        .map(|r| Seat {
            id: r.id,
            name: r.name.clone(),
            role: r.role.clone(),
            principal_id: r.principal_id,
            paused: false,
        })
        .collect::<Vec<_>>();
    let digest = sha256(&canonical_json(&json!([
        task,
        manager.id,
        manager.role_digest,
        s.owner_id,
        plan
    ])));
    let id = assign(
        tx,
        Issuer {
            task,
            owner: s.owner_id,
            actor: manager.principal_id,
        },
        Manager {
            seat_id: manager.id,
            team_id: s.team_id,
            replay,
            role_digest: &manager.role_digest,
        },
        &plan,
        &seats,
        &digest,
    )
    .await?;
    sqlx::query("UPDATE team_round_occurrences SET state='issued',round_id=$3,task_id=$4
        WHERE schedule_id=$1 AND period=$2 AND state='planned' AND check_at>clock_timestamp() RETURNING period")
        .bind(s.id).bind(date.period).bind(id).bind(task).fetch_optional(&mut **tx).await?
        .ok_or(Error::Conflict("round check time passed during assignment"))?;
    Ok(id)
}

impl Store {
    pub async fn change_round_schedule(
        &self,
        who: &Human,
        id: Uuid,
        revision: i64,
        command: Command,
    ) -> Result<Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = reader(&mut tx, who).await?;
        let s: Schedule = sqlx::query_as("SELECT * FROM team_round_schedules WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        if !can_review(&mut tx, who.id(), s.team_id).await? {
            return Err(Error::NotFound);
        }
        if s.revision != revision || matches!(s.state.as_str(), "completed" | "revoked") {
            return Err(Error::Conflict("schedule changed or ended"));
        }
        let resume = if matches!(command, Command::Resume) {
            if who.id() != s.owner_id || !holder(&mut tx, &s).await? {
                return Err(Error::Denied);
            }
            Some(participants(&mut tx, &s).await?)
        } else {
            None
        };
        sqlx::query("SELECT id FROM team_round_schedules WHERE id=$1 AND revision=$2 FOR UPDATE")
            .bind(id)
            .bind(revision)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("schedule changed"))?;
        if let Some(rows) = resume {
            // The lock wait may outlive a session or a source grant. Do not
            // let an owner resume from evidence they can no longer review.
            reader(&mut tx, who).await?;
            if permission_gap(&mut tx, &s, &rows).await?.is_some() {
                return Err(Error::Conflict(
                    "review prior outcomes, the approved roster and current access",
                ));
            }
        }
        let missed = expire(&mut tx, id).await?;
        let state = match command {
            Command::Pause if s.state == "active" => "paused",
            Command::Resume if matches!(s.state.as_str(), "held" | "paused") => "active",
            Command::Revoke => {
                sqlx::query("UPDATE team_round_occurrences SET state='canceled' WHERE schedule_id=$1 AND state='planned'")
                    .bind(id).execute(&mut *tx).await?;
                "revoked"
            }
            _ => return Err(Error::Conflict("schedule state changed")),
        };
        let state = if state != "revoked" && !outstanding(&mut tx, id).await? {
            "completed"
        } else {
            state
        };
        sqlx::query(
            "UPDATE team_round_schedules SET state=$2,reason=NULL,revision=revision+1 WHERE id=$1",
        )
        .bind(id)
        .bind(state)
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            who.id(),
            None,
            "round_schedule.changed",
            json!({"schedule":id,"state":state,"missed":missed}),
        )
        .await?;
        let result = read(&mut tx, who, admin, Some(id), None).await?;
        tx.commit().await?;
        Ok(result)
    }

    /// At most one approved roster per executor turn. The calendar exists
    /// independently of claims, so a long outage does not replay stale work.
    pub(crate) async fn advance_round_schedule(&self, replay: bool) -> Result<Option<Uuid>, Error> {
        let mut tx = self.postgres().begin().await?;
        let candidate: Option<Schedule> = sqlx::query_as(
            "SELECT s.* FROM team_round_occurrences o
            JOIN team_round_schedules s ON s.id=o.schedule_id
            JOIN team_round_schedule_seats m ON m.schedule_id=s.id AND m.seat_id=s.seat_id
            WHERE s.state='active' AND o.state='planned' AND o.start_at<=statement_timestamp()
              AND (m.mode='replay')=$1 ORDER BY o.start_at,s.id LIMIT 1",
        )
        .bind(replay)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(s) = candidate else {
            tx.commit().await?;
            return Ok(None);
        };
        let owner = holder(&mut tx, &s).await?;
        let rows = participants(&mut tx, &s).await?;
        if sqlx::query(
            "SELECT id FROM team_round_schedules WHERE id=$1 AND revision=$2 AND state='active'
            FOR UPDATE SKIP LOCKED",
        )
        .bind(s.id)
        .bind(s.revision)
        .fetch_optional(&mut *tx)
        .await?
        .is_none()
        {
            tx.commit().await?;
            return Ok(None);
        }
        let missed = expire(&mut tx, s.id).await?;
        let due:Option<Occurrence>=sqlx::query_as("SELECT period,start_at,check_at,due_at FROM team_round_occurrences
            WHERE schedule_id=$1 AND state='planned' AND start_at<=clock_timestamp() AND check_at>clock_timestamp()
            ORDER BY start_at DESC LIMIT 1 FOR UPDATE")
            .bind(s.id).fetch_optional(&mut *tx).await?;
        if missed == 0 && due.is_none() {
            tx.commit().await?;
            return Ok(None);
        }
        let reason = if !owner {
            Some("owner_unavailable")
        } else {
            // A competing trigger can hold the occurrence across grant expiry.
            if let Some(date) = &due {
                lock_occurrence(&mut tx, s.team_id, &s.definition.plan(&date.period)).await?;
            }
            permission_gap(&mut tx, &s, &rows).await?
        };
        let issued = match (reason, due) {
            (None, Some(date)) => Some(issue(&mut tx, &s, &rows, date).await?),
            _ => None,
        };
        let state = if !outstanding(&mut tx, s.id).await? {
            "completed"
        } else if reason.is_some() {
            "held"
        } else {
            "active"
        };
        sqlx::query(
            "UPDATE team_round_schedules SET state=$2,reason=$3,revision=revision+1 WHERE id=$1",
        )
        .bind(s.id)
        .bind(state)
        .bind(reason)
        .execute(&mut *tx)
        .await?;
        let actor: Uuid = sqlx::query_scalar(
            "SELECT principal_id FROM team_round_schedule_seats
            WHERE schedule_id=$1 AND seat_id=$2",
        )
        .bind(s.id)
        .bind(s.seat_id)
        .fetch_one(&mut *tx)
        .await?;
        log(
            &mut tx,
            actor,
            None,
            "round_schedule.checked",
            json!({"schedule":s.id,"missed":missed,
            "round_id":issued,"state":state,"reason":reason}),
        )
        .await?;
        tx.commit().await?;
        Ok(issued)
    }
}
