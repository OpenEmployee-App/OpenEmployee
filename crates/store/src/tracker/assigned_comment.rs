//! Linear and Jira have different principals and grants, but a comment
//! still belongs to the one current assignment throughout review and dispatch.
use super::*;
use openemployee_domain::{
    Grant,
    integrations::Operation,
    presets::{Preset, jira_comment as jira, linear_comment as linear},
};

pub(crate) fn requires_live_read(capability: &str) -> bool {
    capability == linear::CAPABILITY || jira::provider(capability).is_some()
}

#[derive(PartialEq)]
pub(crate) enum Scope {
    Linear(linear::Scope),
    Jira(jira::Scope),
}

impl Scope {
    pub(crate) fn grant(grant: &Grant) -> Option<Self> {
        match grant.capability.as_str() {
            linear::CAPABILITY => Some(Self::Linear(linear::Scope::grant(grant)?)),
            jira::CAPABILITY | jira::DC_CAPABILITY => Some(Self::Jira(jira::Scope::grant(grant)?)),
            _ => None,
        }
    }

    pub(crate) fn reviewed(effect: &Effect) -> Option<Self> {
        match effect.capability.as_str() {
            linear::CAPABILITY => Some(Self::Linear(linear::Scope::reviewed(effect)?)),
            jira::CAPABILITY | jira::DC_CAPABILITY => {
                Some(Self::Jira(jira::Scope::reviewed(effect)?))
            }
            _ => None,
        }
    }

    pub(crate) fn matches(&self, provider: &str, endpoint: &str, op: &Operation) -> bool {
        match self {
            Self::Linear(_) => {
                provider == linear::PROVIDER
                    && import::linear::endpoint(endpoint)
                    && *op == linear::operation()
            }
            Self::Jira(s) => {
                provider == s.site.provider()
                    && issue_publication::jira_site(provider, endpoint).as_ref() == Some(&s.site)
                    && jira::contracted(s.capability()).as_ref() == Some(op)
            }
        }
    }

    pub(crate) fn proposal_operation(&self) -> Operation {
        match self {
            Self::Linear(_) => linear::proposal_operation(),
            Self::Jira(s) => {
                jira::proposal_operation(s.capability()).expect("validated Jira contract")
            }
        }
    }

    async fn reader(&self, tx: &mut Tx<'_>, seat: Uuid, target: &Target) -> Result<(), Error> {
        match self {
            Self::Linear(s) => linear_comment::reader(tx, seat, target, s).await,
            Self::Jira(s) => {
                let read = effect(target.connection, target.resource.clone());
                let access = operation(tx, &read).await?;
                let preset = match s.site {
                    jira::Site::Cloud { .. } => Preset::JiraCloud,
                    jira::Site::DataCenter { .. } => Preset::JiraDataCenter,
                };
                if access.provider != s.site.provider()
                    || !access.configured()
                    || *access.operation != preset.operations()[0]
                    || issue_publication::jira_site(&access.provider, &access.endpoint).as_ref()
                        != Some(&s.site)
                    || !controls(tx)
                        .await?
                        .allows_source(&format!("connection.{}", target.connection.simple()))
                    || !allowed_read(tx, seat, &read, true).await?
                {
                    return Err(Error::Denied);
                }
                Ok(())
            }
        }
    }
}

pub(crate) async fn recovery(tx: &mut Tx<'_>, seat: Uuid, effect: &Effect) -> Result<(), Error> {
    Scope::reviewed(effect)
        .ok_or(Error::Denied)?
        .reader(tx, seat, &effect.target)
        .await
}

pub(crate) async fn posted(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    target: &Target,
    scope: &Scope,
) -> Result<bool, Error> {
    // The Linear reader also locks the active assignment scope and checks its local team.
    scope.reader(tx, seat, target).await?;
    let (issue, actor, capability) = match scope {
        Scope::Linear(s) => (
            s.issue_id.to_string(),
            s.assignee_id.to_string(),
            linear::CAPABILITY,
        ),
        Scope::Jira(s) => (s.issue_id.clone(), s.assignee_id.clone(), s.capability()),
    };
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM proposals p WHERE p.task_id=t.id AND p.state='verified'
             AND p.effect->>'capability'=$7)
         FROM tasks t JOIN seats s ON s.id=t.seat_id JOIN principals agent ON agent.id=s.principal_id
         JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
         JOIN tracker_links l ON l.task_id=t.id
         JOIN tracker_assignees a ON a.connection_id=l.connection_id AND a.external_actor=l.upstream_assignee
         JOIN connections c ON c.id=l.connection_id AND c.team_id=s.team_id AND c.enabled
         WHERE t.id=$1 AND t.seat_id=$2 AND a.seat_id=s.id AND l.connection_id=$3
           AND l.external_item=$4 AND l.upstream_id=$5 AND l.upstream_assignee=$6
           AND (c.provider<>'jira.data_center' OR EXISTS(SELECT FROM issue_import_reviews r WHERE r.task_id=t.id))
           AND NOT l.suspended AND NOT l.duplicate_identity AND NOT l.requires_identity_review
           AND l.synced_at>clock_timestamp()-interval '90 seconds'
           AND t.state IN ('running','waiting_approval','queued','dispatching')
           AND agent.enabled AND NOT s.paused AND NOT s.release_pending AND v.pack->'capabilities' ? $7
         FOR SHARE OF t,s,agent,l,a,c")
       .bind(task).bind(seat).bind(target.connection).bind(&target.resource)
       .bind(issue).bind(actor).bind(capability)
       .fetch_optional(&mut **tx).await?.ok_or(Error::Conflict("A current issue assignment is required."))
}

pub(crate) async fn review(
    tx: &mut Tx<'_>,
    seat: Uuid,
    task: Uuid,
    effect: &Effect,
) -> Result<String, Error> {
    let scope = Scope::reviewed(effect).ok_or(Error::Denied)?;
    if !controls(tx).await?.allows_effect(&effect.capability)
        || posted(tx, seat, task, &effect.target, &scope).await?
    {
        return Err(Error::Denied);
    }
    let grants = grants_for(tx, seat).await?;
    let now = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    if !grants
        .iter()
        .any(|g| g.matches(effect, now) && Scope::grant(g).as_ref() == Some(&scope))
    {
        return Err(Error::Denied);
    }
    Ok(match scope {
        Scope::Linear(s) => s.assignee_id.to_string(),
        Scope::Jira(s) => s.assignee_id,
    })
}
