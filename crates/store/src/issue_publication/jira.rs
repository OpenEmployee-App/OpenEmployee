use super::*;
use crate::issue_import::{data_center, jira_cloud_id};
use jira_create::{Destination as Scope, Site};

pub(crate) fn site(provider: &str, endpoint: &str) -> Option<Site> {
    match provider {
        jira_create::PROVIDER => Some(Site::Cloud {
            cloud_id: jira_cloud_id(endpoint)?,
        }),
        jira_create::DC_PROVIDER => Some(Site::DataCenter {
            jira_dc_site: data_center::site(endpoint)?,
        }),
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Origin<'a> {
    Direct { recovery: bool },
    // The caller verified the role and the original intake, or is checking an earlier post.
    Role { capability: &'a str, recovery: bool },
}

pub(super) async fn choices(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    origin: Origin<'_>,
) -> Result<Vec<Destination>, Error> {
    let policy = controls(tx).await?;
    if !policy.allows_source("human.request") {
        return Ok(Vec::new());
    }
    let mut rows = Vec::new();
    for capability in [jira_create::CAPABILITY, jira_create::DC_CAPABILITY] {
        if matches!(origin, Origin::Role {capability:selected,..} if selected != capability) {
            continue;
        }
        if policy.allows_effect(capability) {
            let provider = jira_create::provider(capability).ok_or(Error::Denied)?;
            rows.extend(scoped_bindings(tx, seat, provider, capability).await?);
        }
    }
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    if let Origin::Direct { recovery } = origin
        && direct_team(tx, task, seat, recovery).await?.is_none()
    {
        return Ok(Vec::new());
    }
    let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut **tx)
        .await?;
    let mut choices = Vec::new();
    let mut ambiguous = std::collections::BTreeSet::new();
    for row in rows {
        let grant = &row.grant_spec;
        let Some(scope) = Scope::grant(grant) else {
            continue;
        };
        if row.connection != grant.connection
            || site(scope.site.provider(), &row.endpoint).as_ref() != Some(&scope.site)
            || jira_create::contracted(&grant.capability).as_ref() != Some(&row.definition)
            || grant.expires_at.is_some_and(|at| at <= now)
            || !policy.allows_source(&format!("connection.{}", row.connection.simple()))
        {
            continue;
        }
        let dc = matches!(&scope.site, Site::DataCenter { .. });
        let choice = Destination {
            connection: row.connection,
            label: row.label,
            repository: String::new(),
            author_id: scope.author_id.clone(),
            linear: None,
            jira_cloud: (!dc).then(|| scope.clone()),
            jira_data_center: dc.then_some(scope),
        };
        // The draft identifies only its connection. Never guess between two
        // different project, issue type or author scopes on that connection.
        if let Some(previous) = choices.last()
            && previous == &choice
        {
            continue;
        }
        if choices
            .last()
            .is_some_and(|last: &Destination| last.connection == row.connection)
        {
            ambiguous.insert(row.connection);
        }
        choices.push(choice);
    }
    // An automatic draft has to see every distinct scope, including two
    // conflicting scopes on a connection alongside one other valid choice.
    if matches!(origin, Origin::Direct { .. }) {
        choices.retain(|item| !ambiguous.contains(&item.connection));
    }
    Ok(choices)
}

pub(super) async fn check(
    tx: &mut Tx<'_>,
    task: Uuid,
    seat: Uuid,
    effect: &Effect,
) -> Result<(), Error> {
    let scope = Scope::reviewed(effect).ok_or(Error::Denied)?;
    let (recovery, role):(bool,bool)=sqlx::query_as(
        "SELECT p.state='uncertain',h.kind='agent' FROM issue_publications x
         JOIN proposals p ON p.id=x.proposal_id JOIN principals h ON h.id=x.requested_by
         JOIN seats s ON s.id=x.seat_id JOIN role_versions v ON v.role=s.role AND v.digest=s.role_digest
         WHERE x.task_id=$1 AND x.connection_id=$2 AND p.effect=$3 AND x.provider=$4
           AND p.state IN ('proposed','dispatching','uncertain')
           AND (h.kind IN ('admin','employee') OR (
             h.kind='agent' AND h.id=s.principal_id
             AND EXISTS(SELECT FROM intake i WHERE i.task_id=x.task_id AND i.provider IN ('direct','slack','teams'))
             AND (p.state='uncertain' OR (
               v.pack#>>'{issue_publication,mode}' IN ($5,$6)
               AND v.pack#>>'{issue_publication,public_title}'=p.effect#>>'{arguments,title}'
               AND v.pack#>>'{issue_publication,public_body}'=p.effect#>>'{arguments,body}'
             ))
           ))"
    ).bind(task).bind(effect.target.connection).bind(Json(effect)).bind(scope.site.provider())
        .bind(issue_create::draft_mode(&effect.capability).ok_or(Error::Denied)?)
        .bind(issue_create::task_mode(&effect.capability).ok_or(Error::Denied)?)
        .fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    let origin = if role {
        Origin::Role {
            capability: &effect.capability,
            recovery,
        }
    } else {
        Origin::Direct { recovery }
    };
    let candidates = choices(tx, task, seat, origin).await?;
    if (matches!(
        origin,
        Origin::Role {
            recovery: false,
            ..
        }
    ) && candidates.len() != 1)
        || !candidates.iter().any(|d| {
            d.connection == effect.target.connection
                && d.jira_cloud.as_ref().or(d.jira_data_center.as_ref()) == Some(&scope)
        })
    {
        return Err(Error::Denied);
    }
    Ok(())
}

// Jira allocates the issue ID only after the POST. During that gap new links
// in the affected project wait, even through another reader on the same site.
pub(crate) async fn outgoing(
    tx: &mut Tx<'_>,
    connection: Uuid,
    key: &str,
    id: Option<&str>,
) -> Result<bool, Error> {
    let (provider,endpoint): (String,String) = sqlx::query_as(
        "SELECT provider,endpoint FROM connections WHERE id=$1 AND provider IN ('jira.cloud','jira.data_center')",
    )
    .bind(connection)
    .fetch_one(&mut **tx)
    .await?;
    let (attribute, base) = match site(&provider, &endpoint) {
        Some(Site::Cloud { cloud_id }) => ("cloud_id", cloud_id.to_string()),
        Some(Site::DataCenter { jira_dc_site }) => ("jira_dc_site", jira_dc_site),
        None => return Ok(false),
    };
    let project = key.split_once('-').map(|(project, _)| project);
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM issue_publications x JOIN proposals p ON p.id=x.proposal_id
         WHERE x.provider=$5 AND p.effect->'arguments'->>($6::text)=$1
           AND (x.issue_id=$2 OR x.issue_number=$3 OR x.issue_id=$3
                OR (p.state IN ('dispatching','uncertain')
                  AND ($4::text IS NULL OR p.effect#>>'{arguments,project_key}'=$4))))",
    )
    .bind(base)
    .bind(id)
    .bind(key)
    .bind(project)
    .bind(provider)
    .bind(attribute)
    .fetch_one(&mut **tx)
    .await?)
}
