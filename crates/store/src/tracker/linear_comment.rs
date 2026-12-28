//! A verified assignment and a narrow write grant are independent requirements.
use super::*;
use openemployee_domain::{
    Grant,
    presets::{linear_comment::Scope, linear_issue_read},
};

pub(crate) async fn binding(tx: &mut Tx<'_>, team: Uuid, grant: &Grant) -> Result<bool, Error> {
    let Some(scope) = Scope::grant(grant) else {
        return Ok(false);
    };
    let destination = &scope.destination;
    let Some(reader) = import::linear::binding(tx, grant.connection).await? else {
        return Ok(false);
    };
    Ok(reader.local_team == team
        && reader.workspace_id == destination.workspace_id
        && reader.team_id == destination.team_id
        && reader.team_key == destination.team_key
        && reader.reader_id == destination.author_id
        && reader.allows(&grant.resource))
}

pub(super) async fn reader(
    tx: &mut Tx<'_>,
    seat: Uuid,
    target: &Target,
    scope: &Scope,
) -> Result<(), Error> {
    let read = effect(target.connection, target.resource.clone());
    let access = operation(tx, &read).await?;
    let reader = import::linear::binding(tx, target.connection)
        .await?
        .ok_or(Error::Denied)?;
    let dst = &scope.destination;
    if access.provider != openemployee_domain::presets::linear_comment::PROVIDER
        || !access.configured()
        || *access.operation != linear_issue_read()
        || !import::linear::endpoint(&access.endpoint)
        || !reader.allows(&target.resource)
        || reader.workspace_id != dst.workspace_id
        || reader.reader_id != dst.author_id
        || reader.team_id != dst.team_id
        || reader.team_key != dst.team_key
        || !controls(tx)
            .await?
            .allows_source(&format!("connection.{}", target.connection.simple()))
        || !allowed_read(tx, seat, &read, true).await?
    {
        return Err(Error::Denied);
    }
    Ok(())
}
