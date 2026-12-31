//! The two mobile clients share this small, signed operator surface.
//! It projects existing Work Desk views and never accepts broker credentials.

use super::{ApiError, CredentialKey, actor, actor_token};
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::post,
};
use openemployee_store::{
    Error, KnowledgeQuery, Store, decisions, mobile::DeviceProof, search_timing::Route,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/api/v1/mobile/authorize", post(authorize))
        .route("/api/v1/mobile/exchange", post(exchange))
        .route("/api/v1/mobile/request", post(request))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::map_response(
            |mut r: Response| async move {
                r.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("private, no-store"),
                );
                r
            },
        ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Authorize {
    challenge: String,
}

async fn authorize(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<Authorize>,
) -> Result<impl IntoResponse, ApiError> {
    let human = actor(&store, &headers).await?;
    let challenge =
        hex::decode(&input.challenge).map_err(|_| ApiError::BadInput("Invalid pairing code."))?;
    let (code, remaining_ms) = store
        .authorize_device_with_lifetime(&human, &challenge)
        .await?;
    Ok((
        [("x-oe-pairing-lifetime-ms", remaining_ms.to_string())],
        Json(json!({"code":code})),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Exchange {
    code: Uuid,
    verifier: String,
    public_key: String,
}

async fn exchange(
    State(store): State<Store>,
    Json(input): Json<Exchange>,
) -> Result<Json<Value>, ApiError> {
    let key = hex::decode(&input.public_key).map_err(|_| ApiError::Unauthenticated)?;
    let expires = store
        .pair_device(input.code, &input.verifier, &key)
        .await
        .map_err(auth_error)?;
    Ok(Json(json!({"expires_at":expires.timestamp()})))
}

fn auth_error(error: Error) -> ApiError {
    if matches!(error, Error::Denied) {
        ApiError::Unauthenticated
    } else {
        ApiError::Store(error)
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Desk,
    Employee {
        id: Uuid,
    },
    AssignTask(openemployee_store::mobile::Assignment),
    AssignmentStatus {
        request_id: Uuid,
    },
    PauseEmployee {
        id: Uuid,
        revision: i64,
    },
    ResumeEmployee {
        id: Uuid,
        revision: i64,
    },
    Task {
        id: Uuid,
    },
    Tasks {
        before: Uuid,
    },
    Reviews {
        after: String,
    },
    Approve {
        task: Uuid,
        proposal: Uuid,
        revision: i64,
        digest: String,
    },
    Reject {
        task: Uuid,
        proposal: Uuid,
        revision: i64,
        digest: String,
    },
    Verify {
        task: Uuid,
        revision: i64,
    },
    Search {
        query: String,
    },
    Citation {
        id: Uuid,
    },
    Handoff {
        id: Uuid,
    },
    ResumeHandoff {
        id: Uuid,
    },
    EmergencyStop {
        id: Uuid,
        revision: i64,
    },
    Push {
        channel: String,
        token: String,
    },
    Disconnect,
}

async fn request(
    State(store): State<Store>,
    Extension(key): Extension<CredentialKey>,
    gate: Option<Extension<crate::knowledge::SearchGate>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let get = |name: &'static str| {
        let mut values = headers.get_all(name).iter();
        values
            .next()
            .filter(|_| values.next().is_none())
            .and_then(|v| v.to_str().ok())
            .ok_or(ApiError::Unauthenticated)
    };
    let device = actor_token(&headers)?
        .strip_prefix("om_")
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(ApiError::Unauthenticated)?;
    get("authorization")?;
    let signature = hex::decode(get("x-oe-signature")?).map_err(|_| ApiError::Unauthenticated)?;
    let proof = DeviceProof {
        device,
        nonce: get("x-oe-nonce")?
            .parse()
            .map_err(|_| ApiError::Unauthenticated)?,
        timestamp: get("x-oe-timestamp")?
            .parse()
            .map_err(|_| ApiError::Unauthenticated)?,
        signature: &signature,
        body: &body,
    };
    let command: Command = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadInput("Invalid operator request."))?;
    let _slot = if matches!(command, Command::Search { .. }) {
        crate::knowledge::SearchGate::enter(gate, Route::Search).await?
    } else {
        None
    };
    let human = &store.device_actor(proof).await.map_err(auth_error)?;
    let response = match command {
        Command::Desk => {
            let session = store.session_profile(human).await?;
            let tasks = store.list_tasks(human, None, 50).await?;
            let reviews = store.decisions(human, decisions::Query::default()).await?;
            let seats = store.mobile_directory(human, device).await?;
            let commitments = store.commitments(human).await?;
            let handoffs = match store.handoff_inbox(human, "", "all", None).await {
                Ok(page) => page["items"].clone(),
                Err(Error::Denied) => json!([]),
                Err(error) => return Err(error.into()),
            };
            let browser = store.mobile_browser_handoffs(human).await?;
            let runs = store.mobile_runs(human).await?;
            json!({"api_version":"v1","session":session,"tasks":tasks,
                "reviews":reviews.items,"next_review":reviews.next_after,
                "employees":seats,"commitments":commitments,"handoffs":handoffs,
                "takeovers":browser,"swarms":runs})
        }
        Command::Employee { id } => store.mobile_employee(human, device, id).await?,
        Command::AssignTask(assignment) => {
            json!({"task":store.mobile_assign(human,device,assignment).await?})
        }
        Command::AssignmentStatus { request_id } => {
            json!({"task":store.mobile_assignment_status(human,device,request_id).await?})
        }
        Command::PauseEmployee { id, revision } => {
            store
                .mobile_set_employee_pause(human, device, id, revision, true)
                .await?
        }
        Command::ResumeEmployee { id, revision } => {
            store
                .mobile_set_employee_pause(human, device, id, revision, false)
                .await?
        }
        Command::Tasks { before } => {
            json!({"tasks":store.list_tasks(human,Some(before),50).await?})
        }
        Command::Reviews { after } => {
            let page = store
                .decisions(
                    human,
                    decisions::Query {
                        after: Some(after),
                        ..Default::default()
                    },
                )
                .await?;
            json!({"reviews":page.items,"next_review":page.next_after})
        }
        Command::Task { id } => {
            let detail = store.detail(human, id).await?;
            let review = detail
                .review
                .map(|p| crate::review::Review::from_proposal(id, p));
            let receipts = detail
                .receipts
                .iter()
                .map(|r| {
                    json!({"id":r.attempt_id,"verified":r.verified,
                "recorded_at":r.recorded_at})
                })
                .collect::<Vec<_>>();
            json!({"task":detail.task,"instructions":detail.instructions,"review":review,
                "receipts":receipts,"outcome":detail.outcome,"shared_result":detail.shared_result,
                "can_review":detail.can_review, "wait":detail.wait})
        }
        Command::Approve {
            task,
            proposal,
            digest,
            revision,
        } => {
            let detail = store.detail(human, task).await?;
            if detail.task.revision != revision
                || !detail.review.is_some_and(|p| {
                    p.id == proposal && p.digest == digest && !p.requires_session_proof
                })
            {
                return Err(Error::Conflict("Review this action again in Work Desk.").into());
            }
            store
                .approve_mobile_review(human, device, proposal, &digest, async |access, effect| {
                    crate::execute::check_assigned_comment(
                        access,
                        effect,
                        key.0.as_deref(),
                        || async {
                            store
                                .pending_assignment_read(human, proposal, &digest, access, effect)
                                .await
                                .unwrap_or(false)
                        },
                    )
                    .await
                })
                .await?;
            json!({"approved":true})
        }
        Command::Reject {
            task,
            proposal,
            digest,
            revision,
        } => {
            store
                .reject_mobile_review(human, device, task, proposal, revision, &digest)
                .await?;
            json!({"rejected":true})
        }
        Command::Verify { task, revision } => {
            store
                .verify_mobile_outcome(human, device, task, revision)
                .await?;
            json!({"verified":true})
        }
        Command::Search { query } => {
            let hits = store
                .search_knowledge(
                    human,
                    KnowledgeQuery {
                        query,
                        collection_id: None,
                        limit: Some(20),
                    },
                )
                .await?;
            json!({"hits":hits})
        }
        Command::Citation { id } => {
            json!({"citation":crate::knowledge::mobile_citation(&store,human,id,&key).await?})
        }
        Command::Handoff { id } => store.handoff_review(human, id).await?,
        Command::ResumeHandoff { id } => {
            store.resume_mobile_handoff(human, device, id).await?;
            json!({"resumed":true})
        }
        Command::EmergencyStop { id, revision } => {
            store.stop_mobile_swarm(human, device, id, revision).await?;
            json!({"stopped":true})
        }
        Command::Push { channel, token } => {
            let key = key
                .0
                .as_deref()
                .ok_or(Error::Invalid("Push notifications are unavailable."))?;
            store
                .mobile_push(human, device, key, &channel, &token)
                .await?;
            json!({"registered":true})
        }
        Command::Disconnect => {
            store.revoke_device(human, device).await?;
            json!({"disconnected":true})
        }
    };
    Ok(Json(response))
}

#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-knowledge")
))]
mod tests;
