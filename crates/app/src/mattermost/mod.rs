//! Linked, one-to-one Mattermost intake. No worker tool or outgoing channel.
use openemployee_store::{
    Error, Keyring, Store,
    mattermost::{Failure, Lease},
};
use std::time::Duration;
mod api;
mod provider;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
pub(crate) use api::routes;
use provider::Provider;

async fn poll(store: &Store, provider: &Provider, key: &Keyring) -> Result<bool, Error> {
    let Some(lease) = store.claim_mattermost(key).await? else {
        return Ok(false);
    };
    let checked =
        tokio::time::timeout(Duration::from_secs(75), receive(store, provider, &lease)).await;
    if let Err(reason) = checked.unwrap_or(Err(Failure::Unavailable)) {
        store.fail_mattermost(&lease, reason).await?;
    }
    Ok(true)
}

fn classify(error: Error) -> Failure {
    match error {
        Error::Denied | Error::NotFound => Failure::Authority,
        Error::Conflict(_) | Error::Invalid(_) => Failure::Conflict,
        _ => Failure::Unavailable,
    }
}

async fn receive(store: &Store, provider: &Provider, lease: &Lease) -> Result<(), Failure> {
    let access = provider.access(lease.plan(), &lease.token)?;
    access.audience(lease).await?;
    let mut messages = access.window(lease).await?;
    let ids: Vec<_> = messages.iter().map(|m| m.event.clone()).collect();
    let seen = store
        .known_mattermost(lease, &ids)
        .await
        .map_err(classify)?;
    messages.retain(|m| !seen.contains(&m.event));
    let more = messages.len() > 16;
    messages.truncate(16);
    if !messages.is_empty() {
        for message in &messages {
            access.confirm(lease, message).await?;
        }
        access.audience(lease).await?;
    }
    store
        .finish_mattermost(lease, &messages, more)
        .await
        .map_err(classify)?;
    Ok(())
}

pub(crate) async fn run(store: &Store, key: &Keyring, once: bool) -> anyhow::Result<()> {
    let provider = Provider::new().map_err(|_| anyhow::anyhow!("Mattermost client unavailable"))?;
    let shutdown = tokio::signal::ctrl_c();
    tokio::pin!(shutdown);
    loop {
        let worked = tokio::select! {
            result=&mut shutdown=>{result?;break;}
            result=poll(store,&provider,key)=>result?,
        };
        if once {
            break;
        }
        if !worked {
            tokio::select! {
                result=&mut shutdown=>{result?;break;}
                _=tokio::time::sleep(Duration::from_secs(1))=>(),
            }
        }
    }
    Ok(())
}
