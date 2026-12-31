//! PostgreSQL owns index lifecycle, source versions and disclosure decisions.
//! Search backends may return candidates but cannot supply trusted text.
use super::{KnowledgeHit, KnowledgeQuery, references, search};
use crate::{
    CallOrigin, Error, Human, OperationAccess, ProcessingPermit, ProcessingPurpose,
    ProcessingRequest, Store,
    processing::SearchAdmission,
    search_timing::{self, Stage},
    work::{Tx, current_human, log},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{FromRow, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[cfg(test)]
mod position_tests;
mod registration;
#[cfg(test)]
mod tests;
mod vectors;
mod worker;
pub(crate) use worker::worker_dispatch;
pub const BATCH: usize = 24;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryInput {
    pub request_id: Uuid,
    pub collection_id: Uuid,
    pub generation: Option<Uuid>,
    pub query: String,
    pub limit: Option<usize>,
}

impl QueryInput {
    pub fn validate(&self) -> Result<(), Error> {
        let query = self.query.trim();
        if !(1..=BATCH).contains(&self.limit.unwrap_or(8))
            || query.is_empty()
            || query.len() > 512
            || query.chars().any(char::is_control)
            || self.request_id.is_nil()
        {
            return Err(Error::Invalid("hybrid search request"));
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Backend {
    Pgvector,
    OpenSearch { connection: Uuid },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "serde_json::Value", into = "serde_json::Value")]
pub enum PgvectorEffort {
    #[default]
    Database,
    Ef128,
    Ef256,
    Exact,
}

impl TryFrom<u16> for PgvectorEffort {
    type Error = &'static str;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        match value {
            128 => Ok(Self::Ef128),
            256 => Ok(Self::Ef256),
            _ => Err("pgvector_effort must be 128 or 256"),
        }
    }
}

impl TryFrom<serde_json::Value> for PgvectorEffort {
    type Error = &'static str;

    fn try_from(value: serde_json::Value) -> Result<Self, Self::Error> {
        if value == "exact" {
            return Ok(Self::Exact);
        }
        value
            .as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .and_then(|n| Self::try_from(n).ok())
            .ok_or("pgvector_effort must be 128, 256 or exact")
    }
}

impl From<PgvectorEffort> for serde_json::Value {
    fn from(value: PgvectorEffort) -> Self {
        match value {
            PgvectorEffort::Database => Self::Null,
            PgvectorEffort::Ef128 => json!(128),
            PgvectorEffort::Ef256 => json!(256),
            PgvectorEffort::Exact => json!("exact"),
        }
    }
}

impl PgvectorEffort {
    fn is_default(&self) -> bool {
        *self == Self::Database
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "String")]
pub enum RerankFormat {
    #[default]
    Scores,
    ChatChoice,
}

// Serde's unit enum also accepts {"chat_choice":null}; the v1 wire
// contract permits only a string for the immutable processor format.
impl TryFrom<String> for RerankFormat {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "scores" => Ok(Self::Scores),
            "chat_choice" => Ok(Self::ChatChoice),
            _ => Err("unknown reranking format"),
        }
    }
}

impl RerankFormat {
    fn is_default(&self) -> bool {
        *self == Self::Scores
    }
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub backend: Backend,
    pub dimensions: usize,
    pub embedding_profile: Uuid,
    #[serde(default, skip_serializing_if = "PgvectorEffort::is_default")]
    pub pgvector_effort: PgvectorEffort,
    pub rerank_profile: Option<Uuid>,
    #[serde(default, skip_serializing_if = "RerankFormat::is_default")]
    pub rerank_format: RerankFormat,
    pub team: Option<Uuid>,
}

#[derive(FromRow, Serialize)]
pub struct Generation {
    pub id: Uuid,
    pub collection_id: Uuid,
    pub configuration: Json<Settings>,
    pub state: String,
    pub backend_ready: bool,
    pub indexed: i64,
    pub refresh_pending: bool,
}

#[derive(FromRow, Debug, Clone, PartialEq)]
pub struct Scope {
    #[sqlx(skip)]
    worker: Option<worker::Fence>,
    pub id: Uuid,
    pub collection_id: Uuid,
    pub configuration: Json<Settings>,
    pub state: String,
    pub backend_ready: bool,
    pub origin: String,
    pending_refresh: Option<Uuid>,
    reader_session: Option<Uuid>,
    principal: Uuid,
    binding: Uuid,
    epoch: i64,
}

impl Scope {
    pub fn refresh_pending(&self) -> bool {
        self.pending_refresh.is_some()
    }

    fn request(
        &self,
        purpose: ProcessingPurpose,
        request_id: Uuid,
    ) -> Result<ProcessingRequest, Error> {
        let config = &self.configuration;
        let (profile, stage) = match purpose {
            ProcessingPurpose::Indexing => (config.embedding_profile, "knowledge.index"),
            ProcessingPurpose::Embedding => (config.embedding_profile, "knowledge.embedding"),
            ProcessingPurpose::Rerank => (
                config.rerank_profile.ok_or(Error::Denied)?,
                "knowledge.rerank",
            ),
            _ => return Err(Error::Denied),
        };
        let sources = vec![
            "knowledge.search".into(),
            stage.into(),
            format!("knowledge.collection.{}", self.collection_id),
        ];
        Ok(ProcessingRequest {
            profile,
            team: config.team,
            purpose,
            request_id,
            sources,
        })
    }

    async fn reserve_checked(
        &self,
        admission: SearchAdmission,
        human: &Human,
        purpose: ProcessingPurpose,
        request_id: Uuid,
        ids: &[Uuid],
    ) -> Result<ProcessingPermit, Error> {
        if self.principal != human.id()
            || self.reader_session != human.session
            || ids.len() > BATCH
            || (purpose == ProcessingPurpose::Embedding) != ids.is_empty()
        {
            return Err(Error::Denied);
        }
        let request = self.request(purpose, request_id)?;
        let (mut tx, permit) = admission.reserve(human, request).await?;
        let CallOrigin::Processing(reservation) = permit.origin else {
            return Err(Error::Denied);
        };
        // A reservation and the exact scope required at dispatch commit together.
        sqlx::query("INSERT INTO knowledge_processor_scopes(reservation_id,generation_id,collection_generation,binding,citations,reader_session)
            VALUES($1,$2,$3,$4,$5,$6)").bind(reservation).bind(self.id).bind(self.epoch).bind(self.binding).bind(ids).bind(self.reader_session)
            .execute(&mut *tx).await?;
        let _stage = Stage::ReservationCommit.enter();
        tx.commit().await?;
        search_timing::reserved();
        Ok(permit)
    }
}

async fn cluster(tx: &mut Tx<'_>, cfg: &Settings) -> Result<OperationAccess, Error> {
    let Backend::OpenSearch { connection } = cfg.backend else {
        return Err(Error::Denied);
    };
    let site:OperationAccess=sqlx::query_as("SELECT c.id,c.endpoint,c.provider,c.secret,o.definition AS operation
        FROM connections c JOIN operations o ON o.connection_id=c.id
        WHERE c.id=$1 AND c.provider='opensearch' AND c.enabled AND (c.team_id IS NULL OR c.team_id=$2)
        AND o.capability='knowledge.index.access' FOR SHARE OF c,o")
        .bind(connection).bind(cfg.team).fetch_optional(&mut **tx).await?.ok_or(Error::Denied)?;
    crate::checked_endpoint(&site.endpoint)?;
    Ok(site)
}

async fn preflight(tx: &mut Tx<'_>, scope: &Scope, write: bool) -> Result<(), Error> {
    let controls = crate::live::controls(tx).await?;
    if !controls.allows_effect("knowledge.search")
        || !controls.allows_effect("knowledge.hybrid")
        || (write && !controls.allows_effect("knowledge.index"))
    {
        return Err(Error::Denied);
    }
    for stage in [
        ProcessingPurpose::Indexing,
        ProcessingPurpose::Embedding,
        ProcessingPurpose::Rerank,
    ] {
        if (stage == ProcessingPurpose::Indexing && !write)
            || (stage == ProcessingPurpose::Rerank && scope.configuration.rerank_profile.is_none())
        {
            continue;
        }
        if let Some(fence) = &scope.worker {
            if write {
                return Err(Error::Denied);
            }
            worker::profile(tx, scope, fence, stage).await?;
        } else {
            crate::processing::check_profile(
                tx,
                scope.principal,
                scope.request(stage, Uuid::nil())?,
            )
            .await?;
        }
    }
    if matches!(scope.configuration.backend, Backend::OpenSearch { .. }) {
        if !controls.allows_effect("knowledge.index.access") {
            return Err(Error::Denied);
        }
        cluster(tx, &scope.configuration).await?;
    }
    Ok(())
}

async fn load(tx: &mut Tx<'_>, principal: Uuid, generation: Uuid) -> Result<Scope, Error> {
    sqlx::query_as(
        "SELECT g.id,g.collection_id,g.configuration,g.state,g.backend_ready,
        c.origin,m.principal_id AS principal,m.binding,c.generation AS epoch,
        (SELECT pending_refresh FROM knowledge_index_positions WHERE generation_id=g.id) AS pending_refresh,
        nullif(current_setting('openemployee.reader_session',true),'')::uuid AS reader_session
        FROM knowledge_hybrid_indexes g JOIN knowledge_collections c ON g.collection_id=c.id
        JOIN knowledge_members m ON m.collection_id=c.id JOIN principals p ON p.id=m.principal_id
        WHERE g.id=$1 AND m.principal_id=$2 AND p.enabled AND NOT c.paused AND NOT c.refresh_required AND c.origin<>'live'
        AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
        AND (g.state='active' OR p.kind='admin') FOR SHARE OF c,m,g,p",
    )
    .bind(generation)
    .bind(principal)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(Error::NotFound)
}

async fn verify(
    tx: &mut Tx<'_>,
    scope: &Scope,
    citations: &[Uuid],
    write: bool,
) -> Result<(), Error> {
    if let Some(fence) = &scope.worker {
        worker::current(tx, scope, fence).await?;
    } else {
        let actor = Human {
            id: scope.principal,
            session: scope.reader_session,
        };
        if write {
            super::session(tx, &actor).await?;
        } else {
            // A search can span several remote calls. Restore reader identity
            // only after rechecking the original session, even for local data.
            current_human(tx, &actor).await?;
        }
    }
    let mut current = load(tx, scope.principal, scope.id).await?;
    current.worker = scope.worker.clone();
    if &current != scope {
        return Err(Error::Conflict(
            "search generation or authorization changed",
        ));
    }
    verify_loaded(tx, scope, citations, write).await
}

// Only for a generation loaded and locked in this transaction, with its
// original actor checked here. Reused scopes must pass verify() first.
async fn verify_loaded(
    tx: &mut Tx<'_>,
    scope: &Scope,
    citations: &[Uuid],
    write: bool,
) -> Result<(), Error> {
    if !write && scope.refresh_pending() {
        return Err(Error::Conflict(
            "refresh this OpenSearch generation before searching",
        ));
    }
    preflight(tx, scope, write).await?;
    if citations.is_empty() {
        let visible:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM readable_passages WHERE principal_id=$1 AND collection_id=$2)")
            .bind(scope.principal).bind(scope.collection_id).fetch_one(&mut **tx).await?;
        if !visible {
            return Err(Error::NotFound);
        }
    } else {
        let visible:i64=sqlx::query_scalar("SELECT count(*) FROM readable_passages WHERE principal_id=$1 AND collection_id=$2 AND citation_id=ANY($3)")
            .bind(scope.principal).bind(scope.collection_id).bind(citations).fetch_one(&mut **tx).await?;
        if visible as usize != citations.len() {
            return Err(Error::Denied);
        }
    }
    Ok(())
}

pub(crate) async fn dispatch(
    tx: &mut Tx<'_>,
    reservation: Uuid,
    principal: Uuid,
    purpose: &str,
) -> Result<(), Error> {
    let (generation, epoch, binding, citations, session): (Uuid, i64, Uuid, Vec<Uuid>, _) =
        sqlx::query_as(
            "SELECT generation_id,collection_generation,binding,citations,reader_session
        FROM knowledge_processor_scopes WHERE reservation_id=$1",
        )
        .bind(reservation)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(Error::Denied)?;
    let human = Human {
        id: principal,
        session,
    };
    let write = purpose == "indexing";
    if write {
        super::session(tx, &human).await?;
    } else {
        current_human(tx, &human).await?;
    }
    let scope = load(tx, principal, generation).await?;
    if scope.epoch != epoch || scope.binding != binding {
        return Err(Error::Denied);
    }
    verify_loaded(tx, &scope, &citations, write).await
}

impl Store {
    pub async fn hybrid_options(
        &self,
        actor: &Human,
        collection: Uuid,
    ) -> Result<serde_json::Value, Error> {
        let mut tx = self.postgres().begin().await?;
        let admin = current_human(&mut tx, actor).await? == "admin";
        let eligible:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM knowledge_collections c JOIN knowledge_members m
            ON m.collection_id=c.id WHERE c.id=$1 AND NOT c.paused AND NOT c.refresh_required AND c.origin<>'live' AND m.principal_id=$2
            AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp()))")
            .bind(collection).bind(actor.id()).fetch_one(&mut *tx).await?;
        if !eligible {
            return Err(Error::NotFound);
        }
        let sites: Vec<serde_json::Value> = if admin {
            sqlx::query_scalar("SELECT jsonb_build_object('id',c.id,'label',c.label,'team',c.team_id)
                FROM connections c JOIN operations o ON o.connection_id=c.id
                WHERE c.enabled AND c.provider='opensearch' AND o.capability='knowledge.index.access'
                ORDER BY c.label,c.id LIMIT 100").fetch_all(&mut *tx).await?
        } else {
            vec![]
        };
        let vector: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_extension WHERE extname='vector')")
                .fetch_one(&mut *tx)
                .await?;
        // Use the same authorized, locked profiles as search. Previewing the
        // ceiling neither reserves a call nor exposes the index configuration.
        let reservation = match Self::open_scope(&mut tx, actor, collection, None, false).await {
            Ok(scope) => {
                let config = &scope.configuration;
                let mut ids = vec![config.embedding_profile];
                ids.extend(config.rerank_profile);
                let ceilings: Vec<i64> = sqlx::query_scalar(
                    "SELECT (profile->>'max_call_micros')::bigint FROM model_profiles
                       WHERE enabled AND id=ANY($1) AND profile->>'max_call_micros' IS NOT NULL",
                )
                .bind(&ids)
                .fetch_all(&mut *tx)
                .await?;
                if ceilings.len() != ids.len() {
                    return Err(Error::Denied);
                }
                Some(json!({"calls":ids.len(),"max_micros":ceilings.iter().sum::<i64>()}))
            }
            Err(Error::Denied | Error::NotFound | Error::Conflict(_)) => None,
            Err(e) => return Err(e),
        };
        tx.commit().await?;
        Ok(
            json!({"admin":admin,"enabled":reservation.is_some(),"reservation":reservation,
            "clusters":sites,"pgvector":admin&&vector}),
        )
    }

    pub async fn new_search_generation(
        &self,
        actor: &Human,
        collection: Uuid,
        config: Settings,
    ) -> Result<Uuid, Error> {
        self.new_search_generation_once(actor, collection, config, None)
            .await
    }

    pub async fn new_search_generation_once(
        &self,
        actor: &Human,
        collection: Uuid,
        config: Settings,
        request: Option<Uuid>,
    ) -> Result<Uuid, Error> {
        let mut tx = self.postgres().begin().await?;
        let id = if let Some(request) = request {
            let id = registration::generation(actor, request)?;
            if registration::lookup(&mut tx, actor, collection, id, Some(&config)).await? {
                tx.commit().await?;
                return Ok(id);
            }
            id
        } else {
            if current_human(&mut tx, actor).await? != "admin" {
                return Err(Error::Denied);
            }
            Uuid::new_v4()
        };
        if config.backend != Backend::Pgvector && !config.pgvector_effort.is_default() {
            return Err(Error::Invalid("pgvector effort requires a pgvector index"));
        }
        if config.rerank_profile.is_none() && !config.rerank_format.is_default() {
            return Err(Error::Invalid("chat choice requires a reranking profile"));
        }
        if !(2..=2000).contains(&config.dimensions)
            || config.rerank_profile == Some(config.embedding_profile)
        {
            return Err(Error::Invalid("embedding dimensions or processor profiles"));
        }
        sqlx::query("INSERT INTO knowledge_hybrid_indexes(id,collection_id,created_by,state,configuration,backend_ready)
            SELECT $1,c.id,$3,'building',$4,$5 FROM knowledge_collections c WHERE c.id=$2 AND NOT c.paused AND c.origin<>'live'")
            .bind(id).bind(collection).bind(actor.id()).bind(Json(&config)).bind(config.backend==Backend::Pgvector)
            .execute(&mut *tx).await?;
        let scope = load(&mut tx, actor.id(), id).await?;
        preflight(&mut tx, &scope, true).await?;
        if config.backend == Backend::Pgvector {
            vectors::create(&mut tx, id, config.dimensions).await?;
        }
        log(
            &mut tx,
            actor.id(),
            None,
            "knowledge.index_created",
            json!({"generation":id,"collection":collection}),
        )
        .await?;
        tx.commit().await?;
        Ok(id)
    }
    pub async fn search_generations(
        &self,
        actor: &Human,
        collection: Uuid,
    ) -> Result<Vec<Generation>, Error> {
        let mut tx = self.postgres().begin().await?;
        if current_human(&mut tx, actor).await? != "admin" {
            return Err(Error::Denied);
        }
        let rows=sqlx::query_as("SELECT g.id,g.collection_id,g.configuration,g.state,g.backend_ready,
            EXISTS(SELECT 1 FROM knowledge_index_positions p WHERE p.generation_id=g.id
                AND p.pending_refresh IS NOT NULL) AS refresh_pending,
            (SELECT count(*) FROM knowledge_indexed_passages p WHERE p.generation_id=g.id) AS indexed
            FROM knowledge_hybrid_indexes g JOIN knowledge_members m ON m.collection_id=g.collection_id AND m.principal_id=$2
            WHERE g.collection_id=$1 AND (m.expires_at IS NULL OR m.expires_at>clock_timestamp())
            ORDER BY (g.state='active') DESC,g.created_at DESC LIMIT 25")
            .bind(collection).bind(actor.id()).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        Ok(rows)
    }

    pub async fn hybrid_scope(
        &self,
        actor: &Human,
        collection: Uuid,
        generation: Option<Uuid>,
        write: bool,
    ) -> Result<Scope, Error> {
        let mut tx = self.postgres().begin().await?;
        let scope = Self::open_scope(&mut tx, actor, collection, generation, write).await?;
        tx.commit().await?;
        Ok(scope)
    }

    /// None means invalid credentials. Authorization and spend errors remain
    /// distinct. No transaction or checked-out socket escapes to the processor.
    pub async fn begin_hybrid_for_session(
        &self,
        token: &str,
        input: &QueryInput,
    ) -> Result<Option<(Human, Scope, ProcessingPermit)>, Error> {
        let (actor, connection) = {
            let _stage = Stage::Authentication.enter();
            match self.authenticate_with_connection(token).await {
                Err(Error::Denied) => return Ok(None),
                other => other?,
            }
        };
        input.validate()?;
        let _stage = Stage::Reservation.enter();
        let admission = SearchAdmission::on_authenticated_connection(connection).await?;
        let (scope, permit) = Self::admit_query(
            admission,
            &actor,
            input.collection_id,
            input.generation,
            input.request_id,
        )
        .await?;
        Ok(Some((actor, scope, permit)))
    }

    pub async fn begin_hybrid_query(
        &self,
        actor: &Human,
        collection: Uuid,
        generation: Option<Uuid>,
        request_id: Uuid,
    ) -> Result<(Scope, ProcessingPermit), Error> {
        let _stage = Stage::Reservation.enter();
        let admission = SearchAdmission::begin(self).await?;
        Self::admit_query(admission, actor, collection, generation, request_id).await
    }

    async fn admit_query(
        mut admission: SearchAdmission,
        actor: &Human,
        collection: Uuid,
        generation: Option<Uuid>,
        request_id: Uuid,
    ) -> Result<(Scope, ProcessingPermit), Error> {
        let scope = Self::open_scope(admission.tx(), actor, collection, generation, false).await?;
        if !scope.backend_ready {
            return Err(Error::Conflict("the shadow index is not ready"));
        }
        let permit = scope
            .reserve_checked(
                admission,
                actor,
                ProcessingPurpose::Embedding,
                request_id,
                &[],
            )
            .await?;
        Ok((scope, permit))
    }

    async fn open_scope(
        tx: &mut Tx<'_>,
        actor: &Human,
        collection: Uuid,
        generation: Option<Uuid>,
        write: bool,
    ) -> Result<Scope, Error> {
        let kind = current_human(tx, actor).await?;
        if write && (kind != "admin" || actor.session.is_none()) {
            return Err(Error::Denied);
        }
        let id = match generation {
            Some(id) => id,
            None => sqlx::query_scalar(
                "SELECT id FROM knowledge_hybrid_indexes WHERE collection_id=$1 AND state='active'",
            )
            .bind(collection)
            .fetch_optional(&mut **tx)
            .await?
            .ok_or(Error::NotFound)?,
        };
        let scope = load(tx, actor.id(), id).await?;
        if scope.collection_id != collection || write && scope.state != "building" {
            return Err(Error::NotFound);
        }
        verify_loaded(tx, &scope, &[], write).await?;
        Ok(scope)
    }
    pub async fn hybrid_cluster(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        write: bool,
    ) -> Result<OperationAccess, Error> {
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        if write && ids.is_empty() && (scope.state != "building" || !scope.refresh_pending()) {
            return Err(Error::Denied);
        }
        verify(&mut tx, scope, ids, write).await?;
        let access = cluster(&mut tx, &scope.configuration).await?;
        // Even for an index write, this transaction only checks access.
        // Release its locks before contacting the cluster.
        search_timing::release_read(tx).await?;
        Ok(access)
    }

    pub async fn confirm_hybrid_refresh(
        &self,
        actor: &Human,
        scope: &Scope,
        visible: u64,
    ) -> Result<(), Error> {
        let token = scope.pending_refresh.ok_or(Error::Denied)?;
        if scope.state != "building"
            || !matches!(scope.configuration.backend, Backend::OpenSearch { .. })
            || actor.id() != scope.principal
            || actor.session != scope.reader_session
        {
            return Err(Error::Denied);
        }
        let mut tx = self.postgres().begin().await?;
        verify(&mut tx, scope, &[], true).await?;
        let indexed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM knowledge_indexed_passages WHERE generation_id=$1",
        )
        .bind(scope.id)
        .fetch_one(&mut *tx)
        .await?;
        if indexed == 0 || indexed as u64 != visible {
            return Err(Error::Conflict(
                "OpenSearch visible count differs from committed passages",
            ));
        }
        sqlx::query(
            "UPDATE knowledge_index_positions SET pending_refresh=NULL
            WHERE generation_id=$1 AND pending_refresh=$2 RETURNING generation_id",
        )
        .bind(scope.id)
        .bind(token)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(Error::Conflict("index changed during refresh"))?;
        log(
            &mut tx,
            actor.id(),
            None,
            "knowledge.index_refreshed",
            json!({"generation":scope.id,"collection":scope.collection_id}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn hybrid_index_batch(&self, scope: &Scope) -> Result<Vec<KnowledgeHit>, Error> {
        let mut tx = self.postgres().begin().await?;
        verify(&mut tx, scope, &[], true).await?;
        if scope.state != "building" {
            return Err(Error::Conflict("generation already sealed"));
        }
        let after: Option<Uuid> = sqlx::query_scalar(
            "SELECT last_citation FROM knowledge_index_positions WHERE generation_id=$1",
        )
        .bind(scope.id)
        .fetch_optional(&mut *tx)
        .await?;
        let mut rows = pending(&mut tx, scope, after.unwrap_or_default()).await?;
        // Newly published or newly permitted UUIDs can sort before the
        // checkpoint. A complete pass, not the cursor, decides exhaustion.
        if rows.is_empty() && after.is_some() {
            rows = pending(&mut tx, scope, Uuid::nil()).await?;
        }
        tx.commit().await?;
        Ok(rows)
    }
    pub async fn reserve_hybrid(
        &self,
        human: &Human,
        scope: &Scope,
        purpose: ProcessingPurpose,
        id: Uuid,
        ids: &[Uuid],
    ) -> Result<ProcessingPermit, Error> {
        let _stage = Stage::Reservation.enter();
        let mut admission = SearchAdmission::begin(self).await?;
        verify(
            admission.tx(),
            scope,
            ids,
            purpose == ProcessingPurpose::Indexing,
        )
        .await?;
        scope
            .reserve_checked(admission, human, purpose, id, ids)
            .await
    }

    pub async fn commit_hybrid_batch(
        &self,
        scope: &Scope,
        hits: &[KnowledgeHit],
        embeddings: &[Vec<f32>],
    ) -> Result<(), Error> {
        self.commit_hybrid_batch_with_refresh(scope, hits, embeddings, false)
            .await
    }

    pub async fn commit_hybrid_batch_with_refresh(
        &self,
        scope: &Scope,
        hits: &[KnowledgeHit],
        embeddings: &[Vec<f32>],
        defer_refresh: bool,
    ) -> Result<(), Error> {
        if hits.is_empty()
            || (defer_refresh && scope.configuration.backend == Backend::Pgvector)
            || hits.len() > BATCH
            || embeddings.len() != hits.len()
            || scope.state != "building"
            || embeddings
                .iter()
                .any(|v| !valid_vector(v, scope.configuration.dimensions))
        {
            return Err(Error::Invalid("hybrid index batch"));
        }
        let mut tx = self.postgres().begin().await?;
        let ids: Vec<_> = hits.iter().map(|h| h.citation_id).collect();
        if !scope.backend_ready {
            // The first remote batch also marks the generation ready. Lock
            // collection then generation, as activation does, before either
            // committer can take a shared lock and try to upgrade it.
            sqlx::query("SELECT 1 FROM knowledge_collections WHERE id=$1 FOR SHARE")
                .bind(scope.collection_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or(Error::NotFound)?;
            sqlx::query(
                "SELECT 1 FROM knowledge_hybrid_indexes WHERE id=$1
                AND collection_id=$2 AND state='building' AND NOT backend_ready FOR NO KEY UPDATE",
            )
            .bind(scope.id)
            .bind(scope.collection_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::Conflict("search generation changed"))?;
        }
        verify(&mut tx, scope, &ids, true).await?;
        let digests: Vec<_> = hits.iter().map(|h| h.digest.as_str()).collect();
        // Keep each digest paired with its citation. Acquire overlapping keys
        // in the same order, even when two indexers return different subsets.
        let inserted = sqlx::query(
            "INSERT INTO knowledge_indexed_passages(generation_id,citation_id,digest)
             SELECT $1,p.citation_id,p.digest FROM unnest($2::uuid[],$3::text[]) AS batch(id,digest)
             JOIN readable_passages p ON p.citation_id=batch.id AND p.digest=batch.digest
             WHERE p.principal_id=$4 AND p.collection_id=$5 AND p.binding=$6
               AND p.citation_id=ANY($2)
             ORDER BY p.citation_id ON CONFLICT DO NOTHING",
        )
        .bind(scope.id)
        .bind(&ids)
        .bind(&digests)
        .bind(scope.principal)
        .bind(scope.collection_id)
        .bind(scope.binding)
        .execute(&mut *tx)
        .await?;
        if inserted.rows_affected() != hits.len() as u64 {
            return Err(Error::Conflict("passage already indexed or changed"));
        }
        if scope.configuration.backend == Backend::Pgvector {
            vectors::insert(&mut tx, scope.id, &ids, embeddings).await?;
        }
        if !scope.backend_ready {
            sqlx::query("UPDATE knowledge_hybrid_indexes SET backend_ready=true WHERE id=$1")
                .bind(scope.id)
                .execute(&mut *tx)
                .await?;
        }
        // Advance only in the same transaction as the canonical passage
        // receipts. Never checkpoint a fetched batch or a remote attempt.
        sqlx::query(
            "INSERT INTO knowledge_index_positions(generation_id,last_citation,pending_refresh)
             VALUES($1,$2,$3)
             ON CONFLICT(generation_id) DO UPDATE SET last_citation=excluded.last_citation,
                pending_refresh=coalesce(excluded.pending_refresh,knowledge_index_positions.pending_refresh)",
        )
        .bind(scope.id)
        .bind(
            ids.iter()
                .max()
                .ok_or(Error::Invalid("empty index batch"))?,
        )
        .bind(defer_refresh.then(Uuid::new_v4))
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn activate_search_generation(
        &self,
        human: &Human,
        collection: Uuid,
        id: Uuid,
        previous: Option<Uuid>,
    ) -> Result<(), Error> {
        let mut tx = self.postgres().begin().await?;
        if current_human(&mut tx, human).await? != "admin" {
            return Err(Error::Denied);
        }
        sqlx::query("SELECT id FROM knowledge_collections WHERE id=$1 FOR UPDATE")
            .bind(collection)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(Error::NotFound)?;
        let old:Option<Uuid>=sqlx::query_scalar("SELECT id FROM knowledge_hybrid_indexes WHERE collection_id=$1 AND state='active' FOR UPDATE")
            .bind(collection).fetch_optional(&mut *tx).await?;
        if old != previous || old == Some(id) {
            return Err(Error::Conflict("active generation changed"));
        }
        let scope = load(&mut tx, human.id(), id).await?;
        if scope.collection_id != collection || !scope.backend_ready {
            return Err(Error::Denied);
        }
        if scope.refresh_pending() {
            return Err(Error::Conflict(
                "refresh this OpenSearch generation before activation",
            ));
        }
        verify(&mut tx, &scope, &[], true).await?;
        // Never atomically switch to a scan that missed an updated or newly
        // inserted passage. The current app view is always the ACL authority.
        let missing: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM knowledge_objects o
            JOIN knowledge_passages p ON p.object_id=o.id AND p.revision=o.revision
            JOIN knowledge_revisions r ON r.object_id=o.id AND r.revision=o.revision
            WHERE o.collection_id=$1 AND NOT o.removed
            AND (r.effective_from IS NULL OR r.effective_from<=clock_timestamp())
            AND (r.effective_until IS NULL OR r.effective_until>clock_timestamp())
            AND NOT EXISTS(SELECT 1 FROM knowledge_indexed_passages a
                WHERE a.generation_id=$2 AND a.citation_id=p.id AND a.digest=r.digest))",
        )
        .bind(collection)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if missing {
            return Err(Error::Conflict("generation has unindexed current passages"));
        }
        if scope.configuration.backend == Backend::Pgvector
            && scope.configuration.pgvector_effort != PgvectorEffort::Exact
        {
            vectors::seal(&mut tx, id).await?;
        }
        sqlx::query("UPDATE knowledge_hybrid_indexes SET state='retired' WHERE id=$1")
            .bind(old)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE knowledge_hybrid_indexes SET state='active',activated_at=clock_timestamp() WHERE id=$1").bind(id).execute(&mut *tx).await?;
        log(
            &mut tx,
            human.id(),
            None,
            "knowledge.index_activated",
            json!({"collection":collection,"generation":id,"previous":old}),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn hybrid_dense(&self, scope: &Scope, query: &[f32]) -> Result<Vec<Uuid>, Error> {
        let (tx, results) = self.dense_candidates(scope, query).await?;
        search_timing::release_read(tx).await?;
        Ok(results)
    }

    async fn dense_candidates(
        &self,
        scope: &Scope,
        query: &[f32],
    ) -> Result<(Tx<'_>, Vec<Uuid>), Error> {
        if scope.configuration.backend != Backend::Pgvector
            || !valid_vector(query, scope.configuration.dimensions)
        {
            return Err(Error::Invalid("query vector"));
        }
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        verify(&mut tx, scope, &[], false).await?;
        let _stage = Stage::Vector.enter();
        let results = vectors::candidates(&mut tx, scope, query).await?;
        Ok((tx, results))
    }

    /// Both local channels use the same locked generation. The transaction
    /// ends before a remote reranker can see any candidate.
    pub async fn pgvector_hybrid(
        &self,
        scope: &Scope,
        query: &str,
        embedding: &[f32],
    ) -> Result<Vec<KnowledgeHit>, Error> {
        let (tx, dense) = self.dense_candidates(scope, embedding).await?;
        Self::fuse_checked(tx, scope, query, &[dense]).await
    }

    /// A discarded passage can still influence the relative order of other
    /// results. Revalidate the full reranking set, not just the output window.
    pub async fn check_hybrid_ranking(&self, scope: &Scope, ids: &[Uuid]) -> Result<(), Error> {
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        verify(&mut tx, scope, ids, false).await?;
        search_timing::release_read(tx).await
    }

    /// Apply attested source order after the last remote rerank, before
    /// the requested cutoff. Rehydrate only canonical, still-readable rows.
    pub async fn order_hybrid_results(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        query: &str,
        limit: usize,
    ) -> Result<Vec<Uuid>, Error> {
        if ids.len() > BATCH || !(1..=BATCH).contains(&limit) {
            return Err(Error::Invalid("result count"));
        }
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        verify(&mut tx, scope, ids, false).await?;
        let mut rows: Vec<KnowledgeHit> = sqlx::query_as(concat!(
            include_str!("document_name.sql"),
            "SELECT p.*,p.content AS excerpt FROM readable_passages p
             WHERE p.principal_id=$1 AND p.collection_id=$2 AND p.citation_id=ANY($5)
             ORDER BY lower(p.external_id)=lower($4) DESC,
               p.citation_id=(SELECT id FROM document_match) DESC NULLS LAST,
               array_position($5,p.citation_id)",
        ))
        .bind(scope.principal)
        .bind(scope.collection_id)
        .bind(super::graph::fold(query))
        .bind(query.trim())
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        if rows.len() != ids.len() {
            return Err(Error::Denied);
        }
        // A cross-reference may repeat the whole question. A processor
        // cannot displace the named section or its reviewed replacement.
        if let Some(hit) = references::section(
            &mut tx,
            scope.principal,
            query.trim(),
            Some(scope.collection_id),
            None,
        )
        .await?
            && let Some(i) = rows.iter().position(|h| {
                h.citation_id == hit.citation_id || h.citation_id == references::governing(&hit)
            })
        {
            rows[..=i].rotate_right(1);
        }
        let ordered =
            super::precedence::order(&mut tx, scope.principal, rows, Some(query), limit).await?;
        search_timing::release_read(tx).await?;
        Ok(ordered.into_iter().map(|h| h.citation_id).collect())
    }

    pub async fn hybrid_acl(&self, scope: &Scope) -> Result<Vec<Uuid>, Error> {
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        verify(&mut tx, scope, &[], false).await?;
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT object_id FROM readable_passages
            WHERE principal_id=$1 AND collection_id=$2 ORDER BY object_id LIMIT 16385",
        )
        .bind(scope.principal)
        .bind(scope.collection_id)
        .fetch_all(&mut *tx)
        .await?;
        if ids.len() > 16384 {
            return Err(Error::Conflict(
                "synchronized source exceeds distributed filter limit",
            ));
        }
        search_timing::release_read(tx).await?;
        Ok(ids)
    }

    /// Hydrate only authorized canonical rows from PostgreSQL. Discard remote
    /// content, unindexed ids, duplicate ids, and impossible channel scores.
    pub async fn fuse_hybrid(
        &self,
        scope: &Scope,
        query: &str,
        channels: &[Vec<Uuid>],
    ) -> Result<Vec<KnowledgeHit>, Error> {
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        verify(&mut tx, scope, &[], false).await?;
        Self::fuse_checked(tx, scope, query, channels).await
    }

    async fn fuse_checked(
        mut tx: Tx<'_>,
        scope: &Scope,
        query: &str,
        channels: &[Vec<Uuid>],
    ) -> Result<Vec<KnowledgeHit>, Error> {
        let (lexical, named) = search::channel(
            &mut tx,
            scope.principal,
            &KnowledgeQuery {
                query: query.into(),
                collection_id: Some(scope.collection_id),
                limit: Some(50),
            },
            Some(vec![scope.collection_id]),
        )
        .await?;
        let _stage = Stage::Merge.enter();
        let mut scores = BTreeMap::<Uuid, (f64, usize)>::new();
        let mut rows: BTreeMap<_, _> = lexical.iter().map(|h| (h.citation_id, h.clone())).collect();
        let candidates = channels.iter().flatten().copied().collect::<BTreeSet<_>>();
        if candidates.len() > 100 {
            return Err(Error::Invalid("candidate count"));
        }
        let _stage = Stage::Fetch.enter();
        let authorized:Vec<KnowledgeHit>=sqlx::query_as("SELECT p.*,p.content excerpt FROM readable_passages p
            JOIN knowledge_indexed_passages i ON i.generation_id=$1 AND i.citation_id=p.citation_id AND i.digest=p.digest
            WHERE p.principal_id=$2 AND p.collection_id=$3 AND p.citation_id=ANY($4)")
            .bind(scope.id).bind(scope.principal).bind(scope.collection_id).bind(candidates.into_iter().collect::<Vec<_>>())
            .fetch_all(&mut *tx).await?;
        let _stage = Stage::Merge.enter();
        let recovered: BTreeSet<_> = authorized.iter().map(|h| h.citation_id).collect();
        rows.extend(authorized.into_iter().map(|h| (h.citation_id, h)));
        for (rank, hit) in lexical.iter().enumerate() {
            scores.insert(hit.citation_id, (1.0 / (61 + rank) as f64, rank));
        }
        for channel in channels {
            let mut seen = BTreeSet::new();
            for (rank, id) in channel
                .iter()
                .filter(|id| recovered.contains(id) && seen.insert(**id))
                .take(50)
                .enumerate()
            {
                scores.entry(*id).or_insert((0.0, usize::MAX)).0 += 1.0 / (61 + rank) as f64;
            }
        }
        // Classify IDs and verified names in the same database snapshot.
        let labels = rows
            .values()
            .map(|h| h.external_id.as_str())
            .collect::<BTreeSet<_>>();
        let (matched, document): (Vec<String>, Option<Uuid>) = sqlx::query_as(concat!(
            include_str!("document_name.sql"),
            "SELECT ARRAY(SELECT id FROM unnest($5::text[]) AS labels(id) WHERE lower(id)=lower($4)),
               (SELECT id FROM document_match)",
        ))
        .bind(scope.principal)
        .bind(scope.collection_id)
        .bind(super::graph::fold(query))
        .bind(query.trim())
        .bind(labels.into_iter().collect::<Vec<_>>())
        .fetch_one(&mut *tx).await?;
        let matched = matched.into_iter().collect::<BTreeSet<_>>();
        let named = named.or(document);
        let exact = |h: &KnowledgeHit| matched.contains(&h.external_id);
        // A dense match may be the only retrieved side of a decision.
        // Resolve its display document without adding text to the reranker.
        let needed: BTreeMap<_, _> = rows
            .values()
            .filter(|h| !exact(h))
            .filter_map(|h| h.precedence.as_deref())
            .filter(|m| m.status == super::precedence::Status::Superseded)
            .map(|m| (m.decision_id, m.peer))
            .collect();
        let mut governing = BTreeMap::new();
        if !needed.is_empty() {
            let peers: Vec<(Uuid, Uuid)> = sqlx::query_as(
                "SELECT (precedence->>'decision_id')::uuid,object_id FROM readable_passages
                WHERE principal_id=$1 AND collection_id=$2 AND citation_id=ANY($3)
                AND precedence->>'status'='governing'",
            )
            .bind(scope.principal)
            .bind(scope.collection_id)
            .bind(needed.values().copied().collect::<Vec<_>>())
            .fetch_all(&mut *tx)
            .await?;
            governing.extend(peers);
            if !governing.keys().eq(needed.keys()) {
                return Err(Error::Conflict("source precedence changed during search"));
            }
        }
        let _stage = Stage::CandidateCommit.enter();
        // This transaction has only reads, row locks and LOCAL settings.
        // FOR SHARE assigns an XID: committing it can wait for WAL flush.
        // Release the same locks here, before reranking. The separate final
        // transaction rechecks access and commits the durable search receipt.
        tx.rollback().await?;
        let _stage = Stage::Merge.enter();
        let mut ranked = rows.into_values().collect::<Vec<_>>();
        ranked.sort_by(|a, b| {
            let (a_score, a_text_rank) = scores[&a.citation_id];
            let (b_score, b_text_rank) = scores[&b.citation_id];
            exact(b)
                .cmp(&exact(a))
                .then_with(|| (Some(b.citation_id) == named).cmp(&(Some(a.citation_id) == named)))
                .then_with(|| b_score.total_cmp(&a_score))
                // A rank-one dense neighbor and a rank-one text match can
                // tie when approximate search misses the literal match.
                .then_with(|| a_text_rank.cmp(&b_text_rank))
                .then_with(|| b.observed_at.cmp(&a.observed_at))
                .then_with(|| a.citation_id.cmp(&b.citation_id))
        });
        // With no remote reranker the fused order is the final order.
        if scope.configuration.rerank_profile.is_none() {
            for (i, j) in super::editions::swaps(&ranked, query) {
                if !exact(&ranked[i]) {
                    ranked.swap(i, j);
                }
            }
        }
        if matched.is_empty() {
            super::editions::include_disputes(&mut ranked, query);
        }
        let mut counts = BTreeMap::<Uuid, u8>::new();
        let mut decisions = BTreeSet::new();
        ranked.retain(|h| {
            // Keep the stronger match for reranking. Count the pair once
            // against the governing document, leaving other sections of
            // the amended document eligible.
            let mut shown = h.object_id;
            if !exact(h)
                && let Some(marker) = &h.precedence
            {
                if !decisions.insert(marker.decision_id) {
                    return false;
                }
                if let Some(object) = governing.get(&marker.decision_id) {
                    shown = *object;
                }
            }
            let n = counts.entry(shown).or_default();
            *n += 1;
            *n <= 2
        });
        ranked.truncate(BATCH);
        Ok(ranked)
    }

    pub async fn finish_hybrid(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        elapsed_ms: i64,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        Ok(self
            .finish_hybrid_with_receipt(scope, ids, elapsed_ms, None)
            .await?
            .1)
    }
    pub async fn finish_hybrid_query(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        elapsed_ms: i64,
        query: &str,
    ) -> Result<Vec<KnowledgeHit>, Error> {
        Ok(self
            .finish_hybrid_with_receipt(scope, ids, elapsed_ms, Some(query))
            .await?
            .1)
    }
    pub async fn finish_hybrid_with_receipt(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        elapsed_ms: i64,
        save: Option<&str>,
    ) -> Result<(Uuid, Vec<KnowledgeHit>), Error> {
        if ids.len() > BATCH {
            return Err(Error::Invalid("result count"));
        }
        let _stage = Stage::CandidateAccess.enter();
        let mut tx = search_timing::begin(self.postgres(), None).await?;
        verify(&mut tx, scope, ids, false).await?;
        let _stage = Stage::Fetch.enter();
        let rows: Vec<KnowledgeHit> = sqlx::query_as(
            "SELECT *,content excerpt FROM readable_passages WHERE principal_id=$1
            AND collection_id=$2 AND citation_id=ANY($3) ORDER BY array_position($3,citation_id)",
        )
        .bind(scope.principal)
        .bind(scope.collection_id)
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?;
        if rows.len() != ids.len() {
            return Err(Error::Denied);
        }
        let search_id = crate::query_history::record(
            &mut tx,
            scope.principal,
            Some(scope.collection_id),
            save,
            &rows,
            elapsed_ms,
        )
        .await?;
        let _stage = Stage::ReceiptCommit.enter();
        tx.commit().await?;
        Ok((search_id, rows))
    }
}

async fn pending(tx: &mut Tx<'_>, scope: &Scope, lower: Uuid) -> Result<Vec<KnowledgeHit>, Error> {
    Ok(sqlx::query_as(
        "SELECT p.*,p.content excerpt FROM readable_passages p
        WHERE p.collection_id=$1 AND p.principal_id=$2 AND p.citation_id >= $5
          AND NOT EXISTS(SELECT 1 FROM knowledge_indexed_passages a
              WHERE a.generation_id=$3 AND a.citation_id=p.citation_id)
        ORDER BY p.citation_id LIMIT $4",
    )
    .bind(scope.collection_id)
    .bind(scope.principal)
    .bind(scope.id)
    .bind(BATCH as i64)
    .bind(lower)
    .fetch_all(&mut **tx)
    .await?)
}

pub fn valid_vector(values: &[f32], dimensions: usize) -> bool {
    values.len() == dimensions
        && values.iter().all(|v| v.is_finite())
        && values.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() > 1e-20
}
