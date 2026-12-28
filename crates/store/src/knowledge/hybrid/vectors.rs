use super::*;
use sqlx::AssertSqlSafe;

// Only server-generated UUIDs and a bounded integer enter DDL. One typed
// table per generation lets two model dimensions coexist during cutover.
fn table(id: Uuid) -> String {
    format!("oe_dense_{}", id.simple())
}

pub(super) async fn create(tx: &mut Tx<'_>, id: Uuid, dimensions: usize) -> Result<(), Error> {
    let version: Option<String> =
        sqlx::query_scalar("SELECT extversion FROM pg_extension WHERE extname='vector'")
            .fetch_optional(&mut **tx)
            .await?;
    let available = version.is_some_and(|v| {
        let mut parts = v.split('.').map(|s| s.parse::<u16>().unwrap_or(0));
        (parts.next().unwrap_or(0), parts.next().unwrap_or(0)) >= (0, 8)
    });
    if !available {
        return Err(Error::Conflict(
            "pgvector 0.8 or newer must be installed in this database",
        ));
    }
    sqlx::query(AssertSqlSafe(format!(
        "CREATE TABLE {} (citation_id uuid PRIMARY KEY REFERENCES knowledge_passages(id),
        embedding vector({dimensions}) NOT NULL)",
        table(id)
    )))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn insert(
    tx: &mut Tx<'_>,
    id: Uuid,
    citations: &[Uuid],
    embeddings: &[Vec<f32>],
) -> Result<(), Error> {
    let vectors = embeddings
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO {} (citation_id, embedding)
         SELECT id, value::vector FROM unnest($1::uuid[], $2::text[]) AS batch(id,value)",
        table(id)
    )))
    .bind(citations)
    .bind(vectors)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn seal(tx: &mut Tx<'_>, id: Uuid) -> Result<(), Error> {
    let table = table(id);
    sqlx::query(AssertSqlSafe(format!("CREATE INDEX IF NOT EXISTS {table}_hnsw ON {table} USING hnsw (embedding vector_cosine_ops)")))
        .execute(&mut **tx).await?;
    Ok(())
}

pub(super) async fn candidates(
    tx: &mut Tx<'_>,
    scope: &Scope,
    query: &[f32],
) -> Result<Vec<Uuid>, Error> {
    let mode = scope.configuration.pgvector_effort;
    let effort = match mode {
        PgvectorEffort::Ef128 => Some(128),
        PgvectorEffort::Ef256 => Some(256),
        PgvectorEffort::Database | PgvectorEffort::Exact => None,
    };
    if let Some(value) = effort {
        // Both overrides belong to the search transaction, never the pooled session.
        sqlx::query(
            "SELECT set_config('hnsw.iterative_scan','strict_order',true),
                    set_config('hnsw.ef_search',$1,true)",
        )
        .bind(value.to_string())
        .execute(&mut **tx)
        .await?;
    } else if mode == PgvectorEffort::Database {
        sqlx::query("SET LOCAL hnsw.iterative_scan='strict_order'")
            .execute(&mut **tx)
            .await?;
    }
    // Keep the cast in an InitPlan: with a reusable plan PostgreSQL can
    // otherwise parse the entire query vector again for each distance.
    let projection = if effort.is_some() {
        ", v.embedding <=> (SELECT $3::text::vector) AS score"
    } else {
        ""
    };
    // Exact selection must order all eligible distances before the cutoff.
    // Adding zero prevents an approximate index from supplying that order.
    let ordering = if mode == PgvectorEffort::Exact {
        " + 0, v.citation_id"
    } else {
        ""
    };
    // PostgreSQL can rescan a small proof table once for every object.
    // Probe only its size, never use the sample as an authorization set.
    // Either plan reads the complete current readable_passages view.
    let start_from_grants = mode == PgvectorEffort::Exact
        && scope.origin == "synchronized"
        && sqlx::query_scalar::<_, bool>(include_str!("small_proof_table.sql"))
            .fetch_one(&mut **tx)
            .await?;
    let mut sql = if start_from_grants {
        format!(include_str!("synchronized.sql"), table(scope.id))
    } else {
        format!(
            include_str!("candidates.sql"),
            table(scope.id),
            projection = projection,
            ordering = ordering,
        )
    };
    if effort.is_some() {
        // Keep the indexable distance sort inside the limit. The outer sort
        // resolves ties only among those selected, not at the cutoff.
        sql = format!(
            "WITH nearest AS MATERIALIZED ({sql}) SELECT citation_id FROM nearest ORDER BY score,citation_id"
        );
    }
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(scope.principal)
        .bind(scope.collection_id)
        .bind(serde_json::to_string(query)?)
        .fetch_all(&mut **tx)
        .await?)
}
