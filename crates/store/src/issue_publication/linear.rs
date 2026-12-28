//! The assignment reader verifies the posting identity, not write permission.
use super::*;
use crate::issue_import::linear as reader;
use linear_create::{CAPABILITY as CREATE, Destination as Scope};

pub(crate) async fn linear_destination(
    tx: &mut Tx<'_>,
    team: Uuid,
    grant: &Grant,
) -> Result<Option<Scope>, Error> {
    let Some(destination) = Scope::grant(grant) else {
        return Ok(None);
    };
    let current = match reader::binding(tx, grant.connection).await {
        Ok(Some(scope)) => scope,
        Ok(None) | Err(Error::Denied) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok((current.local_team == team
        && current.workspace_id == destination.workspace_id
        && current.reader_id == destination.author_id
        && current.team_id == destination.team_id
        && current.team_key == destination.team_key)
        .then_some(destination))
}

pub(super) enum Origin {
    Direct { recovery: bool },
    // The caller verified the role and the original intake, or is checking an earlier post.
    Role { team: Uuid },
}

pub(super) async fn choices(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    origin: Origin,
) -> Result<Vec<Destination>, Error> {
    let policy = controls(tx).await?;
    if !policy.allows_effect(CREATE) || !policy.allows_source("human.request") {
        return Ok(Vec::new());
    }
    let rows = scoped_bindings(tx, seat, linear_create::PROVIDER, CREATE).await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let team = match origin {
        Origin::Role { team } => team,
        Origin::Direct { recovery } => {
            let Some(team) = direct_team(tx, task, seat, recovery).await? else {
                return Ok(Vec::new());
            };
            team
        }
    };
    let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let mut choices = vec![];
    for row in rows {
        let grant = &row.grant_spec;
        if row.connection != grant.connection
            || !reader::endpoint(&row.endpoint)
            || *row.definition != linear_create::operation()
            || grant.expires_at.is_some_and(|at| at <= now)
            || !policy.allows_source(&format!("connection.{}", row.connection.simple()))
        {
            continue;
        }
        let Some(scope) = linear_destination(tx, team, grant).await? else {
            continue;
        };
        if !choices
            .iter()
            .any(|d: &Destination| d.connection == row.connection)
        {
            choices.push(Destination {
                connection: row.connection,
                label: row.label,
                repository: String::new(),
                author_id: scope.author_id.to_string(),
                linear: Some(scope),
                jira_cloud: None,
                jira_data_center: None,
            });
        }
    }
    Ok(choices)
}

pub(super) async fn check(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    effect: &Effect,
    exact: bool,
) -> Result<(), Error> {
    if !exact {
        return Err(Error::Denied);
    }
    let scope = Scope::reviewed(effect).ok_or(Error::Denied)?;
    let (recovery, role, team): (bool,bool,Uuid) = sqlx::query_as(
        "SELECT p.state='uncertain',h.kind='agent',s.team_id FROM issue_publications x
         JOIN proposals p ON p.id=x.proposal_id JOIN principals h ON h.id=x.requested_by
         JOIN seats s ON s.id=x.seat_id JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
         WHERE x.task_id=$1 AND x.connection_id=$2 AND p.effect=$3 AND x.provider='linear'
           AND p.state IN ('proposed','dispatching','uncertain')
           AND (h.kind IN ('admin','employee') OR
             (h.kind='agent' AND h.id=s.principal_id
              AND EXISTS(SELECT FROM intake i WHERE i.task_id=x.task_id AND i.provider IN ('direct','slack','teams'))
              AND (p.state='uncertain' OR
                (v.pack#>>'{issue_publication,mode}' IN ('linear_chat','linear_tasks')
                 AND v.pack#>>'{issue_publication,public_title}'=p.effect#>>'{arguments,title}'
                 AND v.pack#>>'{issue_publication,public_body}'=p.effect#>>'{arguments,body}'
                ))))"
    ).bind(task).bind(effect.target.connection).bind(Json(effect))
        .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let origin = if role {
        Origin::Role { team }
    } else {
        Origin::Direct { recovery }
    };
    let choices = choices(tx, task, seat, origin).await?;
    if (role && !recovery && choices.len() != 1)
        || !choices
            .iter()
            .any(|d| d.connection == effect.target.connection && d.linear.as_ref() == Some(&scope))
    {
        return Err(Error::Denied);
    }
    Ok(())
}
