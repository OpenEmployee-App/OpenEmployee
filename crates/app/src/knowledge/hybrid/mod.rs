use super::*;
use crate::{api::CredentialKey, inference::Meter};
use axum::Extension;
use openemployee_store::{
    CallStatus, Error, Human, ProcessingPermit, ProcessingPurpose,
    hybrid::{self, Backend, Scope, Settings},
};
use std::time::{Duration, Instant};

mod opensearch;
mod selection;
#[cfg(all(
    test,
    not(feature = "ci-test-jobs"),
    not(feature = "ci-test-rest-other")
))]
mod tests;

pub(super) fn routes() -> Router<Store> {
    Router::new()
        .route("/collections/{id}/hybrid/options", get(options))
        .route("/collections/{id}/hybrid", get(status).put(configure))
        .route(
            "/collections/{id}/hybrid/registrations/{request}",
            get(registration),
        )
        .route("/collections/{id}/hybrid/{generation}/index", post(index))
        .route(
            "/collections/{id}/hybrid/{generation}/refresh",
            post(refresh),
        )
        .route(
            "/collections/{id}/hybrid/{generation}/activate",
            post(activate),
        )
        .route("/hybrid/search", post(search))
}

fn client() -> Result<reqwest::Client, ApiError> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(|_| ApiError::BadInput("Search processor unavailable."))
}

async fn status(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        json!({"items":store.search_generations(&actor(&store,&headers).await?,id).await?}),
    ))
}

async fn options(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    Ok(Json(
        store
            .hybrid_options(&actor(&store, &headers).await?, id)
            .await?,
    ))
}

async fn configure(
    State(store): State<Store>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(cfg): Json<Settings>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let human = actor(&store, &headers).await?;
    let mut keys = headers.get_all("idempotency-key").iter();
    let request = keys
        .next()
        .map(|key| {
            key.to_str()
                .ok()
                .and_then(|s| Uuid::parse_str(s).ok())
                .filter(|id| !id.is_nil() && keys.next().is_none())
                .ok_or(ApiError::BadInput("Provide one UUID Idempotency-Key."))
        })
        .transpose()?;
    let generation = store
        .new_search_generation_once(&human, id, cfg, request)
        .await?;
    Ok((StatusCode::CREATED, Json(json!({"generation":generation}))))
}

async fn registration(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, request)): Path<(Uuid, Uuid)>,
) -> Result<Json<Value>, ApiError> {
    let generation = store
        .search_generation_receipt(&actor(&store, &headers).await?, id, request)
        .await?;
    Ok(Json(json!({"generation":generation})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Build {
    request_id: Uuid,
    #[serde(default)]
    defer_refresh: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cutover {
    previous: Option<Uuid>,
}

async fn activate(
    State(store): State<Store>,
    headers: HeaderMap,
    Path((id, generation)): Path<(Uuid, Uuid)>,
    Json(body): Json<Cutover>,
) -> Result<StatusCode, ApiError> {
    store
        .activate_search_generation(
            &actor(&store, &headers).await?,
            id,
            generation,
            body.previous,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

fn vectors(body: &Value, count: usize, dimensions: usize) -> Option<Vec<Vec<f32>>> {
    let items = body["data"].as_array()?;
    if items.len() != count {
        return None;
    }
    let mut rows = vec![None; count];
    for entry in items {
        let pos = usize::try_from(entry["index"].as_u64()?).ok()?;
        let values: Vec<f32> = serde_json::from_value(entry["embedding"].clone()).ok()?;
        if !hybrid::valid_vector(&values, dimensions)
            || rows.get_mut(pos)?.replace(values).is_some()
        {
            return None;
        }
    }
    rows.into_iter().collect()
}

fn reranked(body: &Value, hits: &[KnowledgeHit]) -> Option<Vec<Uuid>> {
    let values = body["results"].as_array()?;
    if values.len() != hits.len() {
        return None;
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut scored = vec![];
    for item in values {
        let index = usize::try_from(item["index"].as_u64()?).ok()?;
        let score = item["relevance_score"].as_f64()?;
        if !score.is_finite() || !seen.insert(index) {
            return None;
        }
        let hit = hits.get(index)?;
        scored.push((score, index, hit.citation_id));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Some(scored.into_iter().map(|(_, _, id)| id).collect())
}

#[derive(Clone, Copy)]
enum Requester<'a> {
    Employee(&'a Human),
    Worker(&'a openemployee_store::Lease),
}

struct Processor<'a> {
    store: &'a Store,
    requester: Requester<'a>,
    scope: &'a Scope,
    key: Option<&'a openemployee_store::Keyring>,
    request_id: Uuid,
}

impl Processor<'_> {
    async fn reserve(
        &self,
        purpose: ProcessingPurpose,
        citations: &[Uuid],
    ) -> Result<ProcessingPermit, Error> {
        match self.requester {
            Requester::Employee(person) => {
                self.store
                    .reserve_hybrid(person, self.scope, purpose, self.request_id, citations)
                    .await
            }
            Requester::Worker(lease) => {
                self.store
                    .reserve_worker_search(self.scope, lease, purpose, citations)
                    .await
            }
        }
    }

    async fn call<T>(
        &self,
        permit: ProcessingPermit,
        mut body: Value,
        decode: impl FnOnce(&Value) -> Option<T>,
    ) -> Result<T, ApiError> {
        let profile = &permit.model;
        let endpoint = openemployee_store::checked_endpoint(&profile.profile.endpoint)?;
        let credential = profile.credential(self.key)?;
        let secret = credential.as_deref().map(String::as_str);
        body["model"] = json!(profile.profile.model);
        let mut req = client()?.post(endpoint).json(&body);
        if let Some(token) = secret {
            req = req.bearer_auth(token)
        }
        let response = Meter {
            store: self.store,
            profile: profile.id,
            origin: permit.origin,
        }
        .send(req, 2 * 1024 * 1024, secret, |status, value| {
            if !status.is_some_and(|s| s.is_success()) {
                return (CallStatus::Unavailable, None);
            }
            let result = value.as_ref().and_then(decode);
            (
                if result.is_some() {
                    CallStatus::Success
                } else {
                    CallStatus::Invalid
                },
                result,
            )
        })
        .await?
        .ok_or(Error::Conflict(
            "retrieval processor returned no valid result",
        ))?;
        if let Requester::Employee(person) = self.requester {
            self.store.check_processing(person, &permit).await?;
        }
        Ok(response)
    }

    async fn embed(
        &self,
        permit: ProcessingPermit,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, ApiError> {
        let dimensions = self.scope.configuration.dimensions;
        self.call(
            permit,
            json!({"input":texts,"encoding_format":"float"}),
            |body| vectors(body, texts.len(), dimensions),
        )
        .await
    }
}

fn passage(hit: &KnowledgeHit) -> String {
    format!("{}\n{}\n{}", hit.title, hit.locator, hit.excerpt)
}

async fn index(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Path((collection, generation)): Path<(Uuid, Uuid)>,
    Json(body): Json<Build>,
) -> Result<Json<Value>, ApiError> {
    let person = actor(&store, &headers).await?;
    let scope = store
        .hybrid_scope(&person, collection, Some(generation), true)
        .await?;
    if body.defer_refresh && scope.configuration.backend == Backend::Pgvector {
        return Err(Error::Invalid("deferred refresh requires OpenSearch").into());
    }
    let batch = store.hybrid_index_batch(&scope).await?;
    if !batch.is_empty() {
        let texts = batch.iter().map(passage).collect::<Vec<_>>();
        let ids = batch.iter().map(|h| h.citation_id).collect::<Vec<_>>();
        let processor = Processor {
            store: &store,
            requester: Requester::Employee(&person),
            scope: &scope,
            key: key.0.as_deref(),
            request_id: body.request_id,
        };
        let permit = processor.reserve(ProcessingPurpose::Indexing, &ids).await?;
        let vectors = processor.embed(permit, &texts).await?;
        if matches!(scope.configuration.backend, Backend::OpenSearch { .. }) {
            opensearch::index(
                &store,
                &scope,
                key.0.as_deref(),
                &batch,
                &vectors,
                body.defer_refresh,
            )
            .await?;
        }
        store
            .commit_hybrid_batch_with_refresh(&scope, &batch, &vectors, body.defer_refresh)
            .await?;
    }
    Ok(Json(
        json!({"generation":generation,"indexed":batch.len(),"complete":batch.is_empty()}),
    ))
}

async fn refresh(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    Path((collection, generation)): Path<(Uuid, Uuid)>,
) -> Result<StatusCode, ApiError> {
    let person = actor(&store, &headers).await?;
    let scope = store
        .hybrid_scope(&person, collection, Some(generation), true)
        .await?;
    if !matches!(scope.configuration.backend, Backend::OpenSearch { .. }) {
        return Err(Error::Invalid("refresh requires an OpenSearch generation").into());
    }
    if scope.refresh_pending() {
        let visible = opensearch::refresh(&store, &scope, key.0.as_deref()).await?;
        store
            .confirm_hybrid_refresh(&person, &scope, visible)
            .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(super) use hybrid::QueryInput;

async fn search(
    State(store): State<Store>,
    headers: HeaderMap,
    Extension(key): Extension<CredentialKey>,
    gate: Option<Extension<SearchGate>>,
    Json(input): Json<QueryInput>,
) -> Result<Response, ApiError> {
    search_timing::observe(
        Route::Hybrid,
        async {
            let _slot = SearchGate::enter(gate, Route::Hybrid).await?;
            let start = Instant::now();
            let reserved = store
                .begin_hybrid_for_session(actor_token(&headers)?, &input)
                .await?
                .ok_or(ApiError::Unauthenticated)?;
            let (generation, search_id, hits) = retrieve_reserved(
                &store,
                &key,
                input,
                super::save_query(&headers),
                start,
                reserved,
            )
            .await?;
            Ok(super::with_search_id(
                search_id,
                Json(json!({"generation":generation,"hits":hits})),
            ))
        },
        ApiError::storage_unavailable,
    )
    .await
}

pub(super) async fn retrieve(
    store: &Store,
    person: &Human,
    key: &CredentialKey,
    input: QueryInput,
    save_query: bool,
) -> Result<(Uuid, Uuid, Vec<KnowledgeHit>), ApiError> {
    let start = Instant::now();
    input.validate()?;
    let (scope, permit) = store
        .begin_hybrid_query(
            person,
            input.collection_id,
            input.generation,
            input.request_id,
        )
        .await?;
    retrieve_reserved(
        store,
        key,
        input,
        save_query,
        start,
        (person.clone(), scope, permit),
    )
    .await
}

async fn retrieve_reserved(
    store: &Store,
    key: &CredentialKey,
    input: QueryInput,
    save_query: bool,
    start: Instant,
    (person, scope, permit): (Human, Scope, ProcessingPermit),
) -> Result<(Uuid, Uuid, Vec<KnowledgeHit>), ApiError> {
    let query = input.query.trim();
    let limit = input.limit.unwrap_or(8);
    let engine = Processor {
        store,
        requester: Requester::Employee(&person),
        scope: &scope,
        key: key.0.as_deref(),
        request_id: input.request_id,
    };
    let ids = rank(&engine, permit, query, limit).await?;
    let elapsed_ms = start.elapsed().as_millis() as i64;
    let (search_id, hits) = store
        .finish_hybrid_with_receipt(&scope, &ids, elapsed_ms, save_query.then_some(query))
        .await?;
    Ok((scope.id, search_id, hits))
}

async fn rank(
    engine: &Processor<'_>,
    permit: ProcessingPermit,
    query: &str,
    limit: usize,
) -> Result<Vec<Uuid>, ApiError> {
    let store = engine.store;
    let scope = engine.scope;
    let embedding = {
        let _stage = Stage::Processor.enter();
        engine.embed(permit, &[query.into()]).await?.remove(0)
    };
    let hits = match scope.configuration.backend {
        Backend::Pgvector => store.pgvector_hybrid(scope, query, &embedding).await?,
        Backend::OpenSearch { .. } => {
            let channels = opensearch::search(store, scope, engine.key, query, &embedding).await?;
            store.fuse_hybrid(scope, query, &channels).await?
        }
    };
    let mut ids = hits.iter().map(|h| h.citation_id).collect::<Vec<_>>();
    let rerank = scope.configuration.rerank_profile.is_some() && !ids.is_empty();
    if rerank {
        let _stage = Stage::Rerank.enter();
        let docs = hits.iter().map(passage).collect::<Vec<_>>();
        ids = match scope.configuration.rerank_format {
            hybrid::RerankFormat::Scores => {
                let permit = engine.reserve(ProcessingPurpose::Rerank, &ids).await?;
                engine
                    .call(
                        permit,
                        json!({"query":query,"documents":docs,"top_n":docs.len()}),
                        |body| reranked(body, &hits),
                    )
                    .await?
            }
            hybrid::RerankFormat::ChatChoice => {
                let (request, offered) = selection::request(query, &docs).ok_or(Error::Invalid(
                    "chat ranking input exceeds the context limit",
                ))?;
                let permit = engine
                    .reserve(ProcessingPurpose::Rerank, &ids[..offered])
                    .await?;
                engine
                    .call(permit, request, |body| {
                        selection::order(body, &ids, offered)
                    })
                    .await?
            }
        };
    }
    // Recheck every reranked ID, then use the database's literal match and
    // the owner's current choices before cutting the response to size.
    if rerank || hits.iter().any(|h| h.precedence.is_some()) {
        return Ok(store
            .order_hybrid_results(scope, &ids, query, limit)
            .await?);
    }
    ids.truncate(limit);
    Ok(ids)
}

pub(crate) async fn investigate(
    store: &Store,
    lease: &openemployee_store::Lease,
    key: Option<&openemployee_store::Keyring>,
    query: &str,
    collection: Option<Uuid>,
    keep: &[Uuid],
) -> Result<bool, Error> {
    let Some(scope) = store.begin_worker_search(lease, collection, query).await? else {
        return Ok(false);
    };
    let engine = Processor {
        store,
        requester: Requester::Worker(lease),
        scope: &scope,
        key,
        request_id: Uuid::new_v4(),
    };
    let permit = engine.reserve(ProcessingPurpose::Embedding, &[]).await?;
    let ids = rank(&engine, permit, query.trim(), 8)
        .await
        .map_err(|e| match e {
            ApiError::Store(err) => err,
            _ => Error::Conflict("hybrid retrieval unavailable"),
        })?;
    store
        .finish_worker_search_with_selection(lease, &scope, &ids, keep)
        .await?;
    Ok(true)
}
