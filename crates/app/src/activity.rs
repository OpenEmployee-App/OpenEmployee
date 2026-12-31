//! Installation activity runs only in the API service. Never block product
//! startup, approval, work dispatch or licensing on a remote response.
use openemployee_store::Store;
use reqwest::{Client, StatusCode};
use std::time::Duration;

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-platform"),
    any(
        not(feature = "ci-test-rest-knowledge"),
        feature = "ci-test-rest-workflows"
    )
))]
mod tests;

pub(crate) const ENDPOINT: &str = "https://telemetry.openemployee.app/v1/activity";
pub(crate) const DISTRIBUTION: bool = !cfg!(any(test, debug_assertions));

async fn attempt(store: &Store, client: &Client, endpoint: &str) -> anyhow::Result<()> {
    let Some(id) = store.claim_activity().await? else {
        return Ok(());
    };
    let Some(payload) = store.activity_payload(id).await? else {
        return Ok(());
    };
    let response = client.post(endpoint).json(&payload).send().await?;
    if response.status() == StatusCode::NO_CONTENT {
        store.acknowledge_activity(id).await?;
    }
    Ok(())
}

fn client() -> reqwest::ClientBuilder {
    Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(4))
}

pub(crate) async fn report(store: Store) {
    if !DISTRIBUTION {
        return;
    }
    let Ok(client) = client().https_only(true).build() else {
        return;
    };
    // Give startup and short-lived management commands priority. The durable
    // daily reservation, not an in-process timer, coordinates API replicas.
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        let _ = attempt(&store, &client, ENDPOINT).await;
        tokio::time::sleep(Duration::from_secs(15 * 60)).await;
    }
}
