//! A response to the requesting employee only. Neither surface posts to
//! the originating conversation or starts a task.
use crate::api::ApiError;
use axum::{
    Json,
    http::header,
    response::{IntoResponse, Response},
};
use openemployee_store::{ChatActor, Error, Store};
use serde_json::json;

pub(crate) async fn round_status(
    store: &Store,
    actor: &ChatActor,
    conversation: &str,
) -> Result<Response, ApiError> {
    let counts = store.chat_round_counts(actor, conversation).await?;
    let text = format!(
        "Your round checks here. Needs attention: {}. Open: {} ({} overdue). Verified: {} ({} late). See Work Desk > Team rounds.",
        counts.attention, counts.open, counts.overdue, counts.verified, counts.late
    );
    let response = match actor.provider {
        "slack" => json!({"response_type":"ephemeral","text":text}),
        "teams" => json!({"task":{"type":"message","value":text}}),
        _ => return Err(Error::Denied.into()),
    };
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(response),
    )
        .into_response())
}
