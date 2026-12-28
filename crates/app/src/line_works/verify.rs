use super::transport;
use openemployee_store::{Error, Keyring, Store, line_works::Verification};
use std::{sync::Arc, time::Duration};

pub(crate) async fn run(store: Store, key: Arc<Keyring>) {
    loop {
        match step(
            &store,
            &key,
            #[cfg(test)]
            None,
        )
        .await
        {
            Ok(true) => continue,
            Ok(false) => tokio::time::sleep(Duration::from_secs(2)).await,
            Err(_) => {
                eprintln!(
                    "LINE WORKS verification unavailable. Check the database and installation key."
                );
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
}

pub(super) async fn step(
    store: &Store,
    key: &Keyring,
    #[cfg(test)] fixture: Option<&str>,
) -> Result<bool, Error> {
    let Some(delivery) = store.claim_line_works(key).await? else {
        return Ok(false);
    };
    let app = &delivery.access;
    let check = || {
        transport::check(
            app.reader(),
            app.bot_id,
            app.domain_id,
            &app.audience,
            &delivery.actor,
        )
    };
    #[cfg(not(test))]
    let reply = check().await;
    #[cfg(test)]
    let reply = match fixture {
        Some(base) => {
            transport::check_at(
                base,
                app.reader(),
                app.bot_id,
                app.domain_id,
                &app.audience,
                &delivery.actor,
            )
            .await
        }
        None => check().await,
    };
    let status = match reply {
        Some(true) => Verification::Confirmed,
        Some(false) => Verification::Denied,
        None => Verification::Unavailable,
    };
    store.finish_line_works(&delivery, status, key).await?;
    Ok(true)
}
