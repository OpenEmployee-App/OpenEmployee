//! OpenSearch is an administrator-selected index, never an evidence provider.
use super::*;
use openemployee_domain::{canonical_json, sha256};
use reqwest::{Method, StatusCode};
use std::collections::{BTreeMap, BTreeSet};

fn index_name(scope: &Scope) -> String {
    format!("oe-knowledge-{}", scope.id.simple())
}

struct Cluster<'a> {
    store: &'a Store,
    scope: &'a Scope,
    key: Option<&'a openemployee_store::Keyring>,
    client: reqwest::Client,
}

impl Cluster<'_> {
    async fn call(
        &self,
        ids: &[Uuid],
        method: Method,
        operation: &str,
        body: String,
    ) -> Result<Value, ApiError> {
        let writer = !ids.is_empty() || matches!(operation, "/_refresh" | "/_count");
        let site = self.store.hybrid_cluster(self.scope, ids, writer).await?;
        let secret = site.credential(self.key)?;
        let token = secret.as_deref().map(String::as_str);
        let url = format!(
            "{}/{}{}",
            site.endpoint.trim_end_matches('/'),
            index_name(self.scope),
            operation
        );
        let kind = if operation.starts_with("/_bulk") || operation == "/_msearch" {
            "application/x-ndjson"
        } else {
            "application/json"
        };
        let probe = method == Method::HEAD;
        let mut req = self
            .client
            .request(method, url)
            .header(header::CONTENT_TYPE, kind)
            .body(body);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let _stage = Stage::OpenSearch.enter();
        let response = req
            .send()
            .await
            .map_err(|_| Error::Conflict("search cluster unavailable"))?;
        let status = response.status();
        if probe && matches!(status, StatusCode::OK | StatusCode::NOT_FOUND) {
            return Ok(json!({"exists":status==StatusCode::OK}));
        }
        if !status.is_success() {
            return Err(Error::Conflict("search service rejected this operation").into());
        }
        let value = crate::execute::bounded_json(response, 1024 * 1024, token)
            .await
            .ok_or(Error::Conflict("search cluster response unavailable"))?;
        Ok(value)
    }

    // An earlier attempt may have reached only some shards. A duplicate
    // is a receipt only if the same document (including the vector) is
    // already visible. Never replace it, even from a delayed request.
    async fn verify_duplicates(
        &self,
        mut expected: BTreeMap<Uuid, String>,
    ) -> Result<(), ApiError> {
        let ids: Vec<_> = expected.keys().copied().collect();
        let query = json!({
            "size":ids.len(), "_source":false, "stored_fields":["fingerprint"],
            "query":{"bool":{"filter":[
                {"term":{"generation":self.scope.id}},
                {"term":{"collection":self.scope.collection_id}},
                {"ids":{"values":ids}}
            ]}}
        });
        let response = self
            .call(&ids, Method::POST, "/_search", query.to_string())
            .await?;
        let invalid = || Error::Conflict("could not verify existing OpenSearch documents");
        if response["timed_out"] != false || !complete_shards(&response) {
            return Err(invalid().into());
        }
        let index = index_name(self.scope);
        let hits = response["hits"]["hits"].as_array().ok_or_else(invalid)?;
        if hits.len() != expected.len() {
            return Err(invalid().into());
        }
        for hit in hits {
            let id = serde_json::from_value::<Uuid>(hit["_id"].clone()).map_err(|_| invalid())?;
            let fingerprint = expected.remove(&id).ok_or_else(invalid)?;
            if hit["_index"] != index || hit["fields"]["fingerprint"] != json!([fingerprint]) {
                return Err(invalid().into());
            }
        }
        Ok(())
    }
}

fn complete_shards(response: &Value) -> bool {
    let shards = &response["_shards"];
    shards["failed"].as_u64() == Some(0)
        && matches!((shards["successful"].as_u64(), shards["total"].as_u64()),
            (Some(successful), Some(total)) if successful > 0 && successful == total)
        && response.get("terminated_early").is_none_or(|v| v == false)
        && response.get("timed_out").is_none_or(|v| v == false)
}

pub(super) async fn index(
    store: &Store,
    scope: &Scope,
    key: Option<&openemployee_store::Keyring>,
    items: &[KnowledgeHit],
    embeddings: &[Vec<f32>],
    defer_refresh: bool,
) -> Result<(), ApiError> {
    let cluster = Cluster {
        store,
        scope,
        key,
        client: client()?,
    };
    let ids = items.iter().map(|h| h.citation_id).collect::<Vec<_>>();
    if !scope.backend_ready
        && cluster.call(&ids, Method::HEAD, "", String::new()).await?["exists"] == false
    {
        let mapping = json!({"settings":{"index":{"knn":true}},"mappings":{
            "dynamic":"strict","_source":{"enabled":false},
            "properties":{
                "generation":{"type":"keyword"},"collection":{"type":"keyword"},"object":{"type":"keyword"},
                "fingerprint":{"type":"keyword","store":true,"index":false,"doc_values":false},
                "content":{"type":"text"},"embedding":{"type":"knn_vector","dimension":scope.configuration.dimensions,
                    "method":{"name":"hnsw","space_type":"cosinesimil","engine":"lucene"}}
            }
        }});
        let response = cluster
            .call(&ids, Method::PUT, "", mapping.to_string())
            .await?;
        if response["acknowledged"] != true {
            return Err(Error::Conflict("index creation was not acknowledged").into());
        }
    }
    let mut body = String::new();
    let mut fingerprints = Vec::with_capacity(items.len());
    for (hit, vector) in items.iter().zip(embeddings) {
        body.push_str(&json!({"create":{"_id":hit.citation_id}}).to_string());
        body.push('\n');
        let mut document = json!({"generation":scope.id,"collection":scope.collection_id,
            "object":hit.object_id,"content":passage(hit),"embedding":vector});
        let fingerprint = sha256(&canonical_json(&document));
        document["fingerprint"] = json!(fingerprint);
        fingerprints.push(fingerprint);
        body.push_str(&document.to_string());
        body.push('\n');
    }
    let operation = if defer_refresh {
        "/_bulk?refresh=false"
    } else {
        "/_bulk?refresh=wait_for"
    };
    let response = cluster.call(&ids, Method::POST, operation, body).await?;
    let incomplete = || Error::Conflict("incomplete distributed index batch");
    let results = response["items"].as_array().ok_or_else(incomplete)?;
    if results.len() != items.len() || fingerprints.len() != items.len() {
        return Err(incomplete().into());
    }
    let index = index_name(scope);
    let mut duplicates = BTreeMap::new();
    for ((row, id), fingerprint) in results.iter().zip(&ids).zip(fingerprints) {
        let result = &row["create"];
        if result["_id"] != json!(id) || result["_index"] != index {
            return Err(incomplete().into());
        }
        match result["status"].as_u64() {
            Some(201) if result.get("error").is_none() => (),
            Some(409) if result["error"]["type"] == "version_conflict_engine_exception" => {
                duplicates.insert(*id, fingerprint);
            }
            _ => return Err(incomplete().into()),
        }
    }
    if response["errors"] != !duplicates.is_empty() {
        return Err(incomplete().into());
    }
    if !duplicates.is_empty() {
        cluster.verify_duplicates(duplicates).await?;
    }
    Ok(())
}

pub(super) async fn refresh(
    store: &Store,
    scope: &Scope,
    key: Option<&openemployee_store::Keyring>,
) -> Result<u64, ApiError> {
    let cluster = Cluster {
        store,
        scope,
        key,
        client: client()?,
    };
    let response = cluster
        .call(&[], Method::POST, "/_refresh", String::new())
        .await?;
    let shards = &response["_shards"];
    if shards["failed"].as_u64() != Some(0)
        || !matches!((shards["successful"].as_u64(), shards["total"].as_u64()),
            (Some(successful), Some(total)) if successful > 0 && successful <= total)
    {
        return Err(Error::Conflict("OpenSearch did not confirm the refresh").into());
    }
    // Refresh can include unassigned replicas. Count must cover all primary
    // shard groups, for this generation and collection only.
    let query = json!({"query":{"bool":{"filter":[
        {"term":{"generation":scope.id}},{"term":{"collection":scope.collection_id}}
    ]}}});
    let counted = cluster
        .call(&[], Method::POST, "/_count", query.to_string())
        .await?;
    if !complete_shards(&counted) {
        return Err(Error::Conflict("incomplete OpenSearch visibility check").into());
    }
    counted["count"]
        .as_u64()
        .ok_or_else(|| Error::Conflict("missing OpenSearch count").into())
}

fn candidate_ids(value: &Value, index: &str) -> Option<Vec<Uuid>> {
    if value["status"] != 200
        || value.get("error").is_some()
        || value["timed_out"] != false
        || !complete_shards(value)
    {
        return None;
    }
    let rows = value["hits"]["hits"].as_array()?;
    if rows.len() > 50 {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut ids = vec![];
    for hit in rows {
        if hit["_index"] != index {
            return None;
        }
        let id = Uuid::parse_str(hit["_id"].as_str()?).ok()?;
        if seen.insert(id) {
            ids.push(id)
        }
    }
    Some(ids)
}

fn candidate_channels(value: &Value, index: &str) -> Option<Vec<Vec<Uuid>>> {
    // A successful multi-search HTTP response may contain per-query errors.
    // Never fuse a surviving channel with a missing or partial one.
    if value.get("error").is_some() {
        return None;
    }
    let [text, vector] = value["responses"].as_array()?.as_slice() else {
        return None;
    };
    Some(vec![
        candidate_ids(text, index)?,
        candidate_ids(vector, index)?,
    ])
}

pub(super) async fn search(
    store: &Store,
    scope: &Scope,
    key: Option<&openemployee_store::Keyring>,
    query: &str,
    embedding: &[f32],
) -> Result<Vec<Vec<Uuid>>, ApiError> {
    let cluster = Cluster {
        store,
        scope,
        key,
        client: client()?,
    };
    let mut filters = vec![
        json!({"term":{"generation":scope.id}}),
        json!({"term":{"collection":scope.collection_id}}),
    ];
    if scope.origin == "synchronized" {
        let allowed = store.hybrid_acl(scope).await?;
        if allowed.is_empty() {
            return Err(Error::Denied.into());
        }
        filters.push(json!({"terms":{"object":allowed}}));
    }
    // Both queries go to the same generation with identical access filters.
    // Authorize once immediately before this single outbound request.
    let mut body = String::new();
    for clause in [
        json!({"bool":{"filter":filters,"must":{"match":{"content":query}}}}),
        json!({"knn":{"embedding":{"vector":embedding,"k":50,"filter":{"bool":{"filter":filters}}}}}),
    ] {
        let query = json!({"size":50,"_source":false,"track_total_hits":false,"query":clause});
        body.push_str("{\"allow_partial_search_results\":false}\n");
        body.push_str(&query.to_string());
        body.push('\n');
    }
    let response = cluster.call(&[], Method::POST, "/_msearch", body).await?;
    candidate_channels(&response, &index_name(scope))
        .ok_or_else(|| Error::Conflict("incomplete or invalid distributed candidates").into())
}
