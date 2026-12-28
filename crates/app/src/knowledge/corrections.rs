use super::*;
use openemployee_store::corrections::{Authorize, Decision, Independent, Proposal, TermRule};

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/collections/{id}/corrections", get(seats))
        .route(
            "/collections/{id}/corrections/{seat}",
            get(desk).post(propose),
        )
        .route(
            "/collections/{id}/corrections/{seat}/drafts/{draft}",
            get(review).post(decide),
        )
        .route(
            "/collections/{id}/corrections/{seat}/independent",
            get(reviewers).post(assign),
        )
        .route(
            "/collections/{id}/corrections/{seat}/term-preview",
            post(preview),
        )
        .route(
            "/collections/{id}/corrections/{seat}/term-rules",
            post(authorize),
        )
        .route(
            "/collections/{id}/corrections/{seat}/term-rules/{rule}",
            get(review_use).post(approve_use).delete(revoke_rule),
        )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirmation {
    digest: String,
}

async fn review_use(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat, rule)): Path<(Uuid, Uuid, Uuid)>,
) -> Reply {
    Ok(Json(
        s.review_term_use(&actor(&s, &headers).await?, id, seat, rule)
            .await?,
    ))
}

async fn approve_use(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat, rule)): Path<(Uuid, Uuid, Uuid)>,
    Json(input): Json<Confirmation>,
) -> Reply {
    Ok(Json(
        s.approve_term_use(&actor(&s, &headers).await?, id, seat, rule, &input.digest)
            .await?,
    ))
}

type Reply = Result<Json<Value>, ApiError>;

async fn seats(State(s): State<Store>, headers: HeaderMap, Path(id): Path<Uuid>) -> Reply {
    Ok(Json(
        s.correction_seats(&actor(&s, &headers).await?, id).await?,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    target: Option<Uuid>,
    before: Option<Uuid>,
}

async fn desk(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat)): Path<(Uuid, Uuid)>,
    Query(q): Query<Context>,
) -> Reply {
    Ok(Json(
        s.correction_desk(&actor(&s, &headers).await?, id, seat, q.target, q.before)
            .await?,
    ))
}
async fn propose(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat)): Path<(Uuid, Uuid)>,
    Json(input): Json<Proposal>,
) -> Reply {
    Ok(Json(
        s.propose_correction(&actor(&s, &headers).await?, id, seat, input)
            .await?,
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    #[serde(default)]
    query: String,
}

async fn reviewers(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat)): Path<(Uuid, Uuid)>,
    Query(input): Query<Lookup>,
) -> Reply {
    Ok(Json(
        s.correction_reviewers(&actor(&s, &headers).await?, id, seat, &input.query)
            .await?,
    ))
}

async fn assign(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat)): Path<(Uuid, Uuid)>,
    Json(input): Json<Independent>,
) -> Reply {
    Ok(Json(
        s.propose_independent_correction(&actor(&s, &headers).await?, id, seat, input)
            .await?,
    ))
}

async fn review(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat, draft)): Path<(Uuid, Uuid, Uuid)>,
) -> Reply {
    Ok(Json(
        s.review_correction(&actor(&s, &headers).await?, id, seat, draft)
            .await?,
    ))
}
async fn decide(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat, draft)): Path<(Uuid, Uuid, Uuid)>,
    Json(input): Json<Decision>,
) -> Reply {
    Ok(Json(
        s.decide_correction(&actor(&s, &headers).await?, id, seat, draft, input)
            .await?,
    ))
}
async fn preview(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat)): Path<(Uuid, Uuid)>,
    Json(input): Json<TermRule>,
) -> Reply {
    Ok(Json(
        s.preview_term_rule(&actor(&s, &headers).await?, id, seat, input)
            .await?,
    ))
}
async fn authorize(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat)): Path<(Uuid, Uuid)>,
    Json(input): Json<Authorize>,
) -> Reply {
    let rule = s
        .authorize_term_rule(&actor(&s, &headers).await?, id, seat, input)
        .await?;
    Ok(Json(json!({"id":rule})))
}
async fn revoke_rule(
    State(s): State<Store>,
    headers: HeaderMap,
    Path((id, seat, rule)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    s.revoke_term_rule(&actor(&s, &headers).await?, id, seat, rule)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
