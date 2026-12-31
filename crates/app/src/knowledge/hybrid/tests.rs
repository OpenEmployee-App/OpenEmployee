use super::*;
use axum::routing::head;
use openemployee_store::{NewConnection, RegisterModel, Revocable};
use std::collections::BTreeMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tokio::sync::Notify;

mod registration;

#[derive(Default)]
struct Fixture {
    calls: AtomicUsize,
    created: AtomicBool,
    partial: AtomicBool,
    refreshes: AtomicUsize,
    documents: Mutex<BTreeMap<Uuid, Value>>,
    delay_upload: AtomicBool,
    started: Notify,
    proceed: Notify,
    remove: AtomicBool,
    bad_rank: AtomicBool,
    reranked: AtomicUsize,
    partial_candidates: AtomicUsize,
    delay_search: AtomicBool,
}

impl Fixture {
    fn candidates(&self, index: &str, collection: Uuid, request: &str) -> Value {
        assert!(request.ends_with('\n'));
        let lines: Vec<Value> = request
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        for pair in lines.chunks_exact(2) {
            assert_eq!(pair[0], json!({"allow_partial_search_results":false}));
            assert_eq!(pair[1]["_source"], false);
            assert_eq!(pair[1]["size"], 50);
        }
        let text = &lines[1]["query"]["bool"];
        let vector = &lines[3]["query"]["knn"]["embedding"];
        assert!(text["must"]["match"]["content"].is_string());
        assert_eq!(vector["vector"].as_array().unwrap().len(), 3);
        assert_eq!(vector["filter"]["bool"]["filter"], text["filter"]);
        assert_eq!(text["filter"][1]["term"]["collection"], json!(collection));
        let generation: Uuid =
            serde_json::from_value(text["filter"][0]["term"]["generation"].clone()).unwrap();
        assert_eq!(index, format!("oe-knowledge-{}", generation.simple()));

        let mut ids = self
            .documents
            .lock()
            .unwrap()
            .keys()
            .copied()
            .collect::<Vec<_>>();
        ids.insert(0, Uuid::new_v4());
        ids.push(ids[1]);
        let hits = ids
            .into_iter()
            .map(|id| {
                json!({"_index":index,"_id":id,
            "_source":{"content":"Private injected content"}})
            })
            .collect::<Vec<_>>();
        let channel = json!({"status":200,"timed_out":false,
            "_shards":{"failed":0,"total":2,"successful":2},"hits":{"hits":hits}});
        let mut responses = vec![channel.clone(), channel];
        match self.partial_candidates.load(Ordering::SeqCst) {
            1 => responses[1]["_shards"]["successful"] = json!(1),
            2 => responses[1]["terminated_early"] = json!(true),
            3 => responses[1]["_shards"] = json!({"failed":0}),
            4 => responses[0]["timed_out"] = json!(true),
            5 => responses[0]["status"] = json!(503),
            6 => responses[1]["error"] = json!({"type":"missing_shard"}),
            7 => responses.truncate(1),
            8 => responses.push(responses[1].clone()),
            9 => responses[0]["hits"]["hits"][0]["_index"] = json!("another-index"),
            _ => {}
        }
        json!({"responses":responses})
    }
}

async fn exercise(pool: sqlx::PgPool, pgvector: bool, chat: bool) {
    if pgvector {
        let available: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM pg_available_extensions WHERE name='vector')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if !available {
            return;
        }
        sqlx::query("CREATE EXTENSION IF NOT EXISTS vector")
            .execute(&pool)
            .await
            .unwrap();
    }
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Research lab", "Admin").await.unwrap();
    let admin = store.authenticate(&token).await.unwrap();
    let reader = store.add_employee(&admin, "Reader").await.unwrap();
    let user = store.employee_session(&admin, reader.id).await.unwrap();
    let collection = store
        .create_collection(&admin, Uuid::new_v4(), "Finance")
        .await
        .unwrap();
    store
        .set_collection_grant(
            &admin,
            collection,
            1,
            reader.id,
            Some(CollectionGrant {
                principal_id: reader.id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    for (name, text) in [
        ("PAY-42", "Reconcile invoices"),
        ("ADD-6", "Escalate missing funds"),
    ] {
        store
            .publish_knowledge(
                &admin,
                collection,
                0,
                serde_json::from_value(json!({
            "external_id":name,"source_revision":"r1","authority":"procedure","title":name,
            "records":[{"locator":"guide","text":text}]}))
                .unwrap(),
            )
            .await
            .unwrap();
    }
    let data = Arc::<Fixture>::default();
    let calls = data.clone();
    let ranking = data.clone();
    let setup = data.clone();
    let existing = data.clone();
    let bulk = data.clone();
    let refreshes = data.clone();
    let counts = data.clone();
    let candidates = data.clone();
    let duplicates = data.clone();
    let db = store.clone();
    let router=super::super::routes()
        .route("/embed",post(move|Json(body):Json<Value>|{
            let state=calls.clone();
            async move{
                state.calls.fetch_add(1,Ordering::SeqCst);
                assert_eq!(body["model"],"multilingual");
                let rows=body["input"].as_array().unwrap().iter().enumerate().map(|(pos,item)|{
                    let vector=if item.as_str().unwrap().contains("Escalate"){vec![0.,1.,0.]}else{vec![1.,0.,0.]};
                    json!({"index":pos,"embedding":vector})
                }).collect::<Vec<_>>();
                Json(json!({"data":rows,"usage":{"prompt_tokens":8,"total_tokens":8}}))
            }
        }))
        .route("/rank",post(move|Json(body):Json<Value>|{
            let state=ranking.clone();
            let db=db.clone();
            async move{
                state.reranked.fetch_add(1,Ordering::SeqCst);
                let input: Value = if chat {
                    assert_eq!(body["response_format"]["json_schema"]["schema"]["properties"]["first"]["enum"], json!([0,1]));
                    assert!(body.get("tools").is_none());
                    assert!(body.get("documents").is_none());
                    serde_json::from_str(body["messages"][1]["content"].as_str().unwrap()).unwrap()
                } else { Value::Null };
                let admitted = if chat {
                    input["passages"].as_array().unwrap().iter().enumerate().map(|(i, p)| {
                        assert_eq!(p["slot"], i);
                        assert_eq!(p.as_object().unwrap().len(),2);
                        p["text"].clone()
                    }).collect::<Vec<_>>()
                } else { body["documents"].as_array().unwrap().clone() };
                let docs=&admitted;
                assert!(docs.iter().all(|s|s.as_str().unwrap().contains("ADD-6")||s.as_str().unwrap().contains("PAY-42")));
                let rows=docs.iter().enumerate().map(|(i,s)|json!({
                    "index":if state.bad_rank.load(Ordering::SeqCst){0}else{i},
                    "relevance_score":if s.as_str().unwrap().contains("ADD-6"){1.0}else{0.1}
                })).collect::<Vec<_>>();
                if state.remove.load(Ordering::SeqCst){
                    sqlx::query("UPDATE knowledge_objects SET removed=true WHERE collection_id=$1 AND external_id='PAY-42'")
                        .bind(collection).execute(db.postgres()).await.unwrap();
                }
                if chat {
                    let first=if state.bad_rank.load(Ordering::SeqCst){docs.len()}else{
                        docs.iter().position(|s|s.as_str().unwrap().contains("ADD-6")).unwrap()
                    };
                    return Json(json!({"choices":[{"finish_reason":"stop",
                        "message":{"role":"assistant","content":json!({"first":first}).to_string()}}],
                        "usage":{"prompt_tokens":12,"completion_tokens":3,"total_tokens":15}}));
                }
                Json(json!({"results":rows,"usage":{"input_tokens":12,"total_tokens":12}}))
            }
        }))
        .route("/index/{alias}",head(move||{
            let created=existing.created.load(Ordering::SeqCst);
            async move{if created{StatusCode::OK}else{StatusCode::NOT_FOUND}}
        }).put(move|Json(mapping):Json<Value>|{
            let exists=setup.created.swap(true,Ordering::SeqCst);
            async move{
                assert_eq!(mapping["mappings"]["_source"]["enabled"],false);
                assert_eq!(mapping["mappings"]["properties"]["fingerprint"]["store"],true);
                assert!(!exists);
                Json(json!({"acknowledged":true}))
            }
        }))
        .route("/index/{alias}/_bulk",post(move |Path(alias):Path<String>,uri:axum::http::Uri,body:String|{
            let f=bulk.clone();
            async move{
                let interrupted=!f.partial.swap(true,Ordering::SeqCst);
                assert_eq!(uri.query(),Some(if interrupted {"refresh=wait_for"} else {"refresh=false"}));
                if f.delay_upload.swap(false, Ordering::SeqCst) {
                    f.started.notify_one();
                    f.proceed.notified().await;
                }
                let mut rows=vec![];
                let mut documents=f.documents.lock().unwrap();
                let mut errors=false;
                for pair in body.lines().collect::<Vec<_>>().chunks(2){
                    let obj:Value=serde_json::from_str(pair[0]).unwrap();
                    let id:Uuid=serde_json::from_value(obj["create"]["_id"].clone()).unwrap();
                    let row = if interrupted && !rows.is_empty() {
                        errors=true;
                        json!({"_index":alias,"_id":id,"status":429})
                    } else if let std::collections::btree_map::Entry::Vacant(entry) = documents.entry(id) {
                        entry.insert(serde_json::from_str(pair[1]).unwrap());
                        json!({"_index":alias,"_id":id,"status":201})
                    } else {
                        errors=true;
                        json!({"_index":alias,"_id":id,"status":409,"error":{"type":"version_conflict_engine_exception"}})
                    };
                    rows.push(json!({"create":row}));
                }
                Json(json!({"errors":errors,"items":rows}))
            }
        }))
        .route("/index/{alias}/_refresh",post(move||{
            let n = refreshes.refreshes.fetch_add(1,Ordering::SeqCst);
            async move {
                Json(match n {
                    0=>json!({"_shards":{"total":2,"successful":1,"failed":1}}),
                    1=>json!({"_shards":{"total":0,"successful":0,"failed":0}}),
                    _=>json!({"_shards":{"total":2,"successful":1,"failed":0}}),
                })
            }
        }))
        .route("/index/{alias}/_count",post(move|Path(alias):Path<String>,Json(body):Json<Value>|{
            let n=counts.refreshes.load(Ordering::SeqCst);
            async move {
                let filters=&body["query"]["bool"]["filter"];
                assert_eq!(filters[1]["term"]["collection"],json!(collection));
                let generation:Uuid=serde_json::from_value(filters[0]["term"]["generation"].clone()).unwrap();
                assert_eq!(alias, format!("oe-knowledge-{}",generation.simple()));
                Json(json!({"count":if n==4 {1} else {2},
                    "_shards":{"total":2,"successful":if n==3 {1} else {2},"failed":0}}))
            }
        }))
        .route("/index/{alias}/_search",post(move|Path(alias):Path<String>,Json(body):Json<Value>|{
            let f=duplicates.clone();
            async move{
                assert_eq!(body["_source"],false);
                assert!(body["query"].to_string().contains(&collection.to_string()));
                let documents=f.documents.lock().unwrap();
                assert_eq!(body["stored_fields"], json!(["fingerprint"]));
                let filters = &body["query"]["bool"]["filter"];
                let generation:Uuid=serde_json::from_value(filters[0]["term"]["generation"].clone()).unwrap();
                assert_eq!(alias, format!("oe-knowledge-{}",generation.simple()));
                let duplicate_ids: Vec<Uuid> = serde_json::from_value(filters[2]["ids"]["values"].clone()).unwrap();
                let hits = duplicate_ids.iter().map(|id| json!({"_index":alias,"_id":id,
                    "fields":{"fingerprint":[documents[id]["fingerprint"]]}})).collect::<Vec<_>>();
                Json(json!({"timed_out":false,"_shards":{"total":1,"successful":1,"failed":0},
                    "hits":{"hits":hits}}))
            }
        }))
        .route("/index/{alias}/_msearch",post(move|Path(alias):Path<String>,headers:HeaderMap,body:String|{
            let f=candidates.clone();
            async move {
                assert_eq!(headers[header::CONTENT_TYPE], "application/x-ndjson");
                if f.delay_search.swap(false, Ordering::SeqCst) {
                    f.started.notify_one();
                    f.proceed.notified().await;
                }
                Json(f.candidates(&alias,collection,&body))
            }
        }))
        .layer(Extension(CredentialKey(None))).with_state(store.clone());

    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", server.local_addr().unwrap());
    let listener = tokio::spawn(async move { axum::serve(server, router).await.unwrap() });
    let setup_model = |path: &str, model: &str, data: Value| RegisterModel {
        profile: serde_json::from_value(json!({"endpoint":format!("{root}/{path}"),
        "label":model,"model":model,"max_call_micros":7,"data":data}))
        .unwrap(),
        credential: None,
    };
    let all = json!({"scope":"all_authorized"});
    let embed = store
        .register_model(
            &admin,
            setup_model("embed", "multilingual", all.clone()),
            None,
        )
        .await
        .unwrap()
        .id;
    let rank = store
        .register_model(&admin, setup_model("rank", "reranker", all), None)
        .await
        .unwrap()
        .id;
    let denied = store
        .register_model(
            &admin,
            setup_model(
                "rank",
                "no-egress",
                json!({"scope":"sources","names":["knowledge.search"]}),
            ),
            None,
        )
        .await
        .unwrap()
        .id;
    let real_cluster = std::env::var("OE_TEST_OPENSEARCH")
        .ok()
        .filter(|_| !pgvector);
    if let Some(url) = &real_cluster {
        assert!(url.starts_with("http://127.0.0.1:"))
    }
    let backend = if pgvector {
        Backend::Pgvector
    } else {
        let op =
            serde_json::from_value(json!({"capability":"knowledge.index.access","method":"get",
            "path":[{"kind":"literal","text":"status"}],"verification":{"kind":"read"}}))
            .unwrap();
        let conn = store
            .register_connection(
                &admin,
                NewConnection {
                    provider: "opensearch".into(),
                    label: "Private index".into(),
                    team_id: None,
                    endpoint: real_cluster
                        .clone()
                        .unwrap_or_else(|| format!("{root}/index")),
                    credential: None,
                    operations: vec![op],
                },
                None,
            )
            .await
            .unwrap();
        Backend::OpenSearch {
            connection: conn.id,
        }
    };
    let config = |rerank| Settings {
        backend: backend.clone(),
        dimensions: 3,
        embedding_profile: embed,
        pgvector_effort: Default::default(),
        rerank_profile: Some(rerank),
        rerank_format: if chat {
            hybrid::RerankFormat::ChatChoice
        } else {
            Default::default()
        },
        team: None,
    };
    assert!(
        store
            .new_search_generation(&admin, collection, config(denied))
            .await
            .is_err()
    );
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let base = format!("{root}/api/v1/knowledge");
    let index_url = format!("{base}/collections/{collection}/hybrid");
    let mut proposed = json!(config(rank));
    assert!(proposed.get("pgvector_effort").is_none());
    assert_eq!(proposed.get("rerank_format").is_some(), chat);
    let configure = |body: &Value| http.put(&index_url).bearer_auth(&token).json(body).send();
    for format in [
        json!({"chat_choice":null}),
        json!({"scores":null}),
        json!(["chat_choice"]),
        Value::Null,
        json!("unknown"),
    ] {
        let mut invalid = proposed.clone();
        invalid["rerank_format"] = format;
        assert_eq!(
            configure(&invalid).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    let mut orphan = proposed.clone();
    orphan["rerank_profile"] = Value::Null;
    orphan["rerank_format"] = json!("chat_choice");
    assert_eq!(
        configure(&orphan).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    for invalid in [
        json!(0),
        json!(40),
        json!(129),
        json!(257),
        json!("128"),
        json!(true),
        Value::Null,
    ] {
        proposed["pgvector_effort"] = invalid;
        assert_eq!(
            configure(&proposed).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
    }
    proposed["pgvector_effort"] = json!(128);
    if !pgvector {
        assert_eq!(
            configure(&proposed).await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        proposed = json!(config(rank));
    }
    assert!(
        store
            .search_generations(&admin, collection)
            .await
            .unwrap()
            .is_empty()
    );
    let response = http
        .put(&index_url)
        .bearer_auth(&token)
        .json(&proposed)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let generation = serde_json::from_value::<Uuid>(
        response.json::<Value>().await.unwrap()["generation"].clone(),
    )
    .unwrap();
    let saved = store.search_generations(&admin, collection).await.unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(json!(saved[0].configuration), proposed);
    let (receipt_collection, receipt_request) =
        registration::check(&store, &admin, &token, &base, &proposed).await;
    let index = || {
        http.post(format!("{index_url}/{generation}/index"))
            .bearer_auth(&token)
            .json(&json!({"request_id":Uuid::new_v4()}))
            .send()
    };
    assert!(!index().await.unwrap().status().is_success());
    assert_eq!(data.calls.load(Ordering::SeqCst), 0);
    store.company_budget(&admin, 1000).await.unwrap();
    let mut late = None;
    if !pgvector {
        let scope = store
            .hybrid_scope(&admin, collection, Some(generation), true)
            .await
            .unwrap();
        let rows = store.hybrid_index_batch(&scope).await.unwrap();
        if real_cluster.is_none() {
            assert!(!index().await.unwrap().status().is_success());
            assert_eq!(data.documents.lock().unwrap().len(), 1);
        } else {
            // Reach OpenSearch but lose the local receipt for one document.
            let vector = if passage(&rows[0]).contains("Escalate") {
                vec![0., 1., 0.]
            } else {
                vec![1., 0., 0.]
            };
            assert!(
                opensearch::index(&store, &scope, None, &rows[..1], &[vector], false)
                    .await
                    .is_ok()
            );
        }
        // The same ID with changed vector bytes cannot be reconciled as
        // a successful retry. Subsequent matching creates may recover.
        assert!(
            opensearch::index(&store, &scope, None, &rows[..1], &[vec![0., 0., 1.]], true)
                .await
                .is_err()
        );
        if real_cluster.is_none() {
            let other = store.clone();
            data.delay_upload.store(true, Ordering::SeqCst);
            late = Some(tokio::spawn(async move {
                opensearch::index(
                    &other,
                    &scope,
                    None,
                    &rows,
                    &[vec![0., 0., 1.], vec![0., 0., 1.]],
                    true,
                )
                .await
                .is_err()
            }));
            tokio::time::timeout(Duration::from_secs(15), data.started.notified())
                .await
                .unwrap();
        }
        assert_eq!(
            store.search_generations(&admin, collection).await.unwrap()[0].indexed,
            0
        );
    }
    let deferred = || {
        http.post(format!("{index_url}/{generation}/index"))
            .bearer_auth(&token)
            .json(&json!({"request_id":Uuid::new_v4(),"defer_refresh":true}))
            .send()
    };
    let batch = if pgvector {
        assert_eq!(
            deferred().await.unwrap().status(),
            StatusCode::UNPROCESSABLE_ENTITY
        );
        index().await.unwrap()
    } else {
        deferred().await.unwrap()
    };
    assert_eq!(
        batch.status(),
        StatusCode::OK,
        "{}",
        batch.text().await.unwrap()
    );
    assert_eq!(
        index().await.unwrap().json::<Value>().await.unwrap()["indexed"],
        0
    );
    if !pgvector {
        let flush = |who: &str| {
            http.post(format!("{index_url}/{generation}/refresh"))
                .bearer_auth(who)
                .send()
        };
        let preview = || {
            http.post(format!("{base}/hybrid/search")).bearer_auth(&token)
            .json(&json!({"collection_id":collection,"generation":generation,"request_id":Uuid::new_v4(),"query":"preview"})).send()
        };
        let before = data.calls.load(Ordering::SeqCst);
        assert_eq!(preview().await.unwrap().status(), StatusCode::CONFLICT);
        assert_eq!(
            http.post(format!("{index_url}/{generation}/activate"))
                .bearer_auth(&token)
                .json(&json!({"previous":null}))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(flush(&user).await.unwrap().status(), StatusCode::FORBIDDEN);
        if real_cluster.is_none() {
            for _ in 0..4 {
                assert_eq!(flush(&token).await.unwrap().status(), StatusCode::CONFLICT);
                assert!(
                    store.search_generations(&admin, collection).await.unwrap()[0].refresh_pending
                );
            }
        }
        assert_eq!(
            flush(&token).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            flush(&token).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        assert!(!store.search_generations(&admin, collection).await.unwrap()[0].refresh_pending);
        if real_cluster.is_none() {
            assert_eq!(data.refreshes.load(Ordering::SeqCst), 5);
        }
        assert_eq!(data.calls.load(Ordering::SeqCst), before);
    }
    let switch = http
        .post(format!("{index_url}/{generation}/activate"))
        .bearer_auth(&token)
        .json(&json!({"previous":null}))
        .send()
        .await
        .unwrap();
    assert_eq!(switch.status(), StatusCode::NO_CONTENT);
    if let Some(late) = late {
        let activated = data.documents.lock().unwrap().clone();
        data.proceed.notify_one();
        assert!(late.await.unwrap());
        assert_eq!(*data.documents.lock().unwrap(), activated);
    }

    let preview = || {
        http.get(format!("{index_url}/options"))
            .bearer_auth(&user)
            .send()
    };
    let reserved = async || {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM processing_reservations")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let initial = (reserved().await, data.calls.load(Ordering::SeqCst));
    let options: Value = preview()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        options,
        json!({"enabled":true, "admin":false, "clusters":[], "pgvector":false,
        "reservation":{"calls":2,"max_micros":14}})
    );
    assert_eq!(
        (reserved().await, data.calls.load(Ordering::SeqCst)),
        initial
    );
    let query = |q: &str, key: Uuid| {
        http.post(format!("{base}/hybrid/search"))
            .bearer_auth(&user)
            .json(&json!({"collection_id":collection,"request_id":key,"query":q,"limit":2}))
            .send()
    };
    let override_attempt = http.post(format!("{base}/hybrid/search"))
        .bearer_auth(&user)
        .json(&json!({"collection_id":collection,"request_id":Uuid::new_v4(),"query":"search","pgvector_effort":256}))
        .send().await.unwrap();
    assert_eq!(override_attempt.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let switch_mode = http
        .post(format!("{base}/hybrid/search"))
        .bearer_auth(&user)
        .json(
            &json!({"collection_id":collection,"request_id":Uuid::new_v4(),"query":"search",
            "rerank_format":if chat {"scores"} else {"chat_choice"}}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(switch_mode.status(), StatusCode::UNPROCESSABLE_ENTITY);
    // An eligible reader still needs the options page when either cost
    // bound disappears. Neither the preview nor a search may spend money.
    for profile in [embed, rank] {
        sqlx::query("UPDATE model_profiles SET profile=profile-'max_call_micros' WHERE id=$1")
            .bind(profile)
            .execute(&pool)
            .await
            .unwrap();
        let unavailable: Value = preview()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            unavailable,
            json!({"enabled":false, "admin":false, "clusters":[], "pgvector":false, "reservation":null})
        );
        assert_eq!(
            query("missing cost bound", Uuid::new_v4())
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            (reserved().await, data.calls.load(Ordering::SeqCst)),
            initial
        );
        sqlx::query("UPDATE model_profiles SET profile=jsonb_set(profile,'{max_call_micros}','7') WHERE id=$1")
            .bind(profile).execute(&pool).await.unwrap();
    }
    let key = Uuid::new_v4();
    let response = query("unrelated wording", key).await.unwrap();
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
    let search_id = response.headers()["x-openemployee-search-id"]
        .to_str()
        .unwrap()
        .parse::<Uuid>()
        .unwrap();
    let result: Value = response.json().await.unwrap();
    assert_eq!(result["hits"].as_array().unwrap().len(), 2);
    let rating = http
        .put(format!("{base}/history/{search_id}/feedback"))
        .bearer_auth(&user)
        .json(&json!({"revision":0,"rating":"helpful"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(rating, json!({"revision":1,"rating":"helpful"}));
    assert_eq!(result["hits"][0]["external_id"], "ADD-6");
    assert_eq!(result["hits"][0]["excerpt"], "Escalate missing funds");
    assert_eq!(
        query("duplicate request", key).await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let exact: Value = query("PAY-42", Uuid::new_v4())
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exact["hits"][0]["external_id"], "PAY-42");
    assert_eq!(data.reranked.load(Ordering::SeqCst), 2);
    let totals:Vec<(String,i64)>=sqlx::query_as("SELECT purpose,sum(input_tokens)::bigint FROM model_calls WHERE status='success' AND output_tokens=CASE WHEN purpose='rerank' THEN $1 ELSE 0 END GROUP BY purpose ORDER BY purpose")
        .bind(if chat {3i64} else {0i64})
        .fetch_all(&pool).await.unwrap();
    assert_eq!(totals[0], ("embedding".into(), 16));
    assert_eq!(
        totals[1],
        (
            "indexing".into(),
            if pgvector || real_cluster.is_some() {
                8
            } else {
                16
            }
        )
    );
    assert_eq!(totals[2], ("rerank".into(), 24));
    if !pgvector && real_cluster.is_none() {
        for partial in 1..=9 {
            data.partial_candidates.store(partial, Ordering::SeqCst);
            assert_eq!(
                query("partial results", Uuid::new_v4())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
        }
        data.partial_candidates.store(0, Ordering::SeqCst);
        // End the requesting session while the remote cluster is processing the
        // batch. Even two complete channels must not reach the reranker.
        let other = store.employee_session(&admin, reader.id).await.unwrap();
        let current = store.authenticate(&other).await.unwrap();
        let id = store.own_sessions(&current, None).await.unwrap().current.id;
        let retained = store.authenticate(&user).await.unwrap();
        let pending = http.post(format!("{base}/hybrid/search")).bearer_auth(&other)
            .json(&json!({"collection_id":collection,"request_id":Uuid::new_v4(),"query":"revoked in flight"}))
            .send();
        data.delay_search.store(true, Ordering::SeqCst);
        let revoke = async {
            tokio::time::timeout(Duration::from_secs(15), data.started.notified())
                .await
                .unwrap();
            store
                .end_other_sessions(
                    &retained,
                    openemployee_store::sessions::EndSignIns::One { id },
                )
                .await
                .unwrap();
            data.proceed.notify_one();
        };
        let (response, ()) = tokio::join!(pending, revoke);
        assert_eq!(response.unwrap().status(), StatusCode::FORBIDDEN);
        assert_eq!(data.reranked.load(Ordering::SeqCst), 2);
    }
    worker_exercise(&store, &admin, collection, embed, &data).await;
    data.bad_rank.store(true, Ordering::SeqCst);
    assert!(
        !query("duplicate ranks", Uuid::new_v4())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    data.bad_rank.store(false, Ordering::SeqCst);
    data.remove.store(true, Ordering::SeqCst);
    assert!(
        !http.post(format!("{base}/hybrid/search")).bearer_auth(&user)
            .json(&json!({"collection_id":collection,"request_id":Uuid::new_v4(),"query":"changed source","limit":1}))
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let before = data.calls.load(Ordering::SeqCst);
    store.revoke(&admin, Revocable::Model, rank).await.unwrap();
    assert!(
        store
            .search_generation_receipt(&admin, receipt_collection, receipt_request)
            .await
            .is_err()
    );
    let options: Value = preview()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(options["enabled"], false);
    assert!(options["reservation"].is_null());
    assert!(
        !query("revoked", Uuid::new_v4())
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(data.calls.load(Ordering::SeqCst), before);
    let history: Vec<(i32, Uuid)> =
        sqlx::query_as("SELECT hits,collection_id FROM knowledge_queries WHERE principal_id=$1")
            .bind(reader.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(history, vec![(2, collection), (2, collection)]);
    if let Some(endpoint) = real_cluster {
        let index = format!("oe-knowledge-{}", generation.simple());
        assert!(
            http.delete(format!("{endpoint}/{index}"))
                .send()
                .await
                .unwrap()
                .status()
                .is_success()
        );
    }
    listener.abort();
}

async fn worker_exercise(
    store: &Store,
    admin: &Human,
    collection: Uuid,
    primary: Uuid,
    data: &Fixture,
) {
    use openemployee_domain::{Mode, RolePack};
    use openemployee_store::{Deploy, ResearchPolicy, ResearchSettings, SeatBudget};
    let team = store.add_team(admin, "Analysis").await.unwrap();
    let role: RolePack = serde_json::from_str(include_str!(
        "../../../../../fixtures/roles/data-analyst.json"
    ))
    .unwrap();
    let digest = store.publish_role(admin, role.clone()).await.unwrap();
    let seat = store
        .deploy(
            admin,
            Deploy {
                team_id: team.id,
                name: "Research worker".into(),
                role: role.role,
                digest: digest.clone(),
                mode: Mode::Supervised,
                primary,
                fallback: None,
                bindings: Default::default(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let principal: Uuid = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
        .bind(seat)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    let epoch = store
        .set_collection_grant(
            admin,
            collection,
            2,
            principal,
            Some(CollectionGrant {
                principal_id: principal,
                can_delegate: false,
                can_publish: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    store
        .configure_research(
            admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: digest,
                policy: Some(ResearchPolicy {
                    duty: role.duties[0].id.clone(),
                    collections: [collection].into(),
                    deep: false,
                    longer_brief_replies: false,
                    brief_reply_tokens: None,
                    direct_brief_replies: false,
                    guided_brief_replies: false,
                    review_packet_findings: false,
                }),
            },
        )
        .await
        .unwrap();
    let budget = |daily_ceiling| SeatBudget {
        daily_ceiling,
        priority_reserve: 0,
        reserve_priority: 80,
    };
    store.seat_budget(admin, seat, budget(14)).await.unwrap();
    let task = store
        .submit(
            admin,
            seat,
            "Check policy",
            json!({
                "research_brief":{"question":"Which invoice needs review?","fields":["status"]}
            }),
            "test",
        )
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    assert!(
        investigate(store, &lease, None, "check policy", Some(collection), &[])
            .await
            .unwrap()
    );
    let charged: Vec<String> = sqlx::query_scalar(
        "SELECT c.purpose FROM model_calls c JOIN model_reservations r ON c.reservation_id=r.id
        WHERE r.seat_id=$1 AND c.status='success' ORDER BY c.purpose",
    )
    .bind(seat)
    .fetch_all(store.postgres())
    .await
    .unwrap();
    assert_eq!(charged, ["worker_embedding", "worker_rerank"]);
    let pinned: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_knowledge_dependencies WHERE task_id=$1 AND principal_id=$2",
    )
    .bind(task.id)
    .bind(principal)
    .fetch_one(store.postgres())
    .await
    .unwrap();
    assert_eq!(pinned, 2);
    let lease = store.claim_live().await.unwrap().unwrap();
    let before = data.calls.load(Ordering::SeqCst);
    assert!(
        investigate(store, &lease, None, "other query", None, &[])
            .await
            .is_err()
    );
    assert_eq!(data.calls.load(Ordering::SeqCst), before);
    store.seat_budget(admin, seat, budget(35)).await.unwrap();
    let plan = store
        .begin_worker_search(&lease, Some(collection), "third")
        .await
        .unwrap()
        .unwrap();
    let selected: Uuid = sqlx::query_scalar(
        "SELECT citation_id FROM task_knowledge_dependencies
        WHERE task_id=$1 AND principal_id=$2 ORDER BY citation_id LIMIT 1",
    )
    .bind(task.id)
    .bind(principal)
    .fetch_one(store.postgres())
    .await
    .unwrap();
    for invalid in [vec![Uuid::new_v4()], vec![selected, selected]] {
        assert!(
            store
                .finish_worker_search_with_selection(&lease, &plan, &[], &invalid)
                .await
                .is_err()
        );
    }
    store
        .finish_worker_search_with_selection(&lease, &plan, &[], &[selected])
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let kept = store.plan_live(&lease).await.unwrap().knowledge.unwrap();
    assert_eq!(kept["retained"], json!(["P1"]));
    assert_eq!(kept["passages"][0]["citation"], json!(selected));
    assert_eq!(kept["last_result_count"], 0);
    assert_eq!(kept["searches_remaining"], 0);
    store.hold(&lease, "review").await.unwrap();
    let fresh = store
        .submit(admin, seat, "Another check", json!({}), "expiry")
        .await
        .unwrap();
    let lease = store.claim_live().await.unwrap().unwrap();
    let plan = store
        .begin_worker_search(&lease, Some(collection), "expiry")
        .await
        .unwrap()
        .unwrap();
    let permit = store
        .reserve_worker_search(&plan, &lease, ProcessingPurpose::Embedding, &[])
        .await
        .unwrap();
    sqlx::query(
        "UPDATE leases SET expires_at=clock_timestamp()-interval '1 second' WHERE task_id=$1",
    )
    .bind(fresh.id)
    .execute(store.postgres())
    .await
    .unwrap();
    assert!(
        store
            .start_model_call(permit.model.id, permit.origin)
            .await
            .is_err()
    );
    assert!(
        store
            .finish_worker_search(&lease, &plan, &[])
            .await
            .is_err()
    );
    store
        .set_collection_grant(admin, collection, epoch, principal, None)
        .await
        .unwrap();
    let valid: bool = sqlx::query_scalar("SELECT task_knowledge_current($1)")
        .bind(task.id)
        .fetch_one(store.postgres())
        .await
        .unwrap();
    assert!(!valid);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres; optional real OpenSearch on loopback"]
async fn remote_search_ignores_untrusted_hits_and_rechecks_revoked_access(pool: sqlx::PgPool) {
    exercise(pool, false, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres with pgvector"]
async fn pgvector_queries_are_metered_and_reranked(pool: sqlx::PgPool) {
    exercise(pool, true, false).await;
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres with pgvector"]
async fn chat_choice_rechecks_candidates_and_rejects_unknown_slots(pool: sqlx::PgPool) {
    exercise(pool, true, true).await;
}

#[test]
fn vector_batch_requires_unique_indexes_and_exact_dimensions() {
    let body = json!({"data":[{"index":1,"embedding":[0.,1.]},{"index":0,"embedding":[1.,0.]}]});
    assert_eq!(vectors(&body, 2, 2).unwrap()[0], vec![1., 0.]);
    assert!(vectors(&body, 2, 3).is_none());
    let mut duplicate = body.clone();
    duplicate["data"][0]["index"] = json!(0);
    assert!(vectors(&duplicate, 2, 2).is_none());
    let mut empty = body;
    empty["data"][0]["embedding"] = json!([0, 0]);
    assert!(vectors(&empty, 2, 2).is_none());
}
