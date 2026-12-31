use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use chrono::{Duration, Utc};
use openemployee_domain::integrations::{DataRule, ModelProfile};
use openemployee_store::{
    BindSource, CollectionGrant, Delegate, Error, Human, Keyring, NewSource, RegisterModel,
    ResearchPolicy, ResearchSettings, SeatBudget, SelectSource,
};
use std::{io::Write, os::unix::fs::OpenOptionsExt};

fn keyring() -> Keyring {
    let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(Keyring::generate().as_ref()).unwrap();
    let key = Keyring::load(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    key
}

async fn prepare_source(
    store: &Store,
    admin: &Human,
    employee: &Human,
    seat: Uuid,
    key: &Keyring,
) -> Delegate {
    let model = store
        .register_model(
            admin,
            RegisterModel {
                profile: ModelProfile {
                    label: "Model fixture".into(),
                    endpoint: "http://127.0.0.1/model".into(),
                    model: "fixture".into(),
                    quote_review_tokens: Default::default(),
                    direct_task_replies: false,
                    omit_knowledge_answer_response_format: false,
                    omit_worker_response_format: false,
                    max_call_micros: Some(0),
                    data: DataRule::AllAuthorized,
                    teams: Default::default(),
                    seats: Default::default(),
                },
                credential: None,
            },
            None,
        )
        .await
        .unwrap();
    sqlx::query("UPDATE seats SET mode='supervised',primary_model=$2 WHERE id=$1")
        .bind(seat)
        .bind(model.id)
        .execute(store.postgres())
        .await
        .unwrap();
    store.company_budget(admin, 0).await.unwrap();
    store
        .seat_budget(
            admin,
            seat,
            SeatBudget {
                daily_ceiling: 0,
                priority_reserve: 0,
                reserve_priority: 80,
            },
        )
        .await
        .unwrap();
    let source = store
        .register_knowledge_source(
            admin,
            NewSource {
                label: "Project".into(),
                provider: "github.issues".into(),
                endpoint: "http://127.0.0.1/repos/team/jobs".into(),
                index_credential: None,
            },
            None,
        )
        .await
        .unwrap();
    let collection = store
        .select_source(
            admin,
            source,
            SelectSource {
                label: "Issues".into(),
                external_id: "issues".into(),
                synchronized: false,
            },
        )
        .await
        .unwrap();
    let settings = store.research_settings(admin, seat).await.unwrap();
    let worker: Uuid = serde_json::from_value(settings["principal_id"].clone()).unwrap();
    for (index, principal_id) in [employee.id(), worker].into_iter().enumerate() {
        store
            .set_collection_grant(
                admin,
                collection,
                index as i64 + 1,
                principal_id,
                Some(CollectionGrant {
                    principal_id,
                    can_publish: false,
                    can_delegate: principal_id == employee.id(),
                    expires_at: None,
                }),
            )
            .await
            .unwrap();
    }
    let duty = settings["duties"][0]["id"].as_str().unwrap().to_owned();
    store
        .configure_research(
            admin,
            seat,
            ResearchSettings {
                revision: 0,
                role_digest: settings["role_digest"].as_str().unwrap().into(),
                policy: Some(ResearchPolicy {
                    duty: duty.clone(),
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
    store
        .bind_source_identity(
            employee,
            source,
            BindSource {
                principal_id: employee.id(),
                subject: "personal".into(),
                credential: "synthetic-personal".into(),
                expires_at: Utc::now() + Duration::days(7),
            },
            key,
        )
        .await
        .unwrap();
    Delegate {
        id: Uuid::new_v4(),
        collection,
        seat,
        item: "19".into(),
        purpose: "Check deadline".into(),
        duty,
        standing: true,
        expires_at: Utc::now() + Duration::days(1),
    }
}

async fn directory_transition(
    pool: &PgPool,
    hold: &'static str,
) -> (Directory, HeaderMap, impl Future<Output = ()>) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    store
        .bootstrap("Directory fixture", "Recovery")
        .await
        .unwrap();
    let (issuer, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let site = Directory::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    let mut term = claims(licenses.status().await.unwrap().organization_id, Utc::now());
    licenses.import(&issue(&issuer, &term)).await.unwrap();
    let token = site.rotate().await.unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().unwrap(),
    );

    let mut gate = pool.begin().await.unwrap();
    sqlx::query(hold).execute(&mut *gate).await.unwrap();
    term.revision += 1;
    term.valid_from = Utc::now() + Duration::seconds(4);
    assert!(
        licenses
            .import(&issue(&issuer, &term))
            .await
            .unwrap()
            .pending
            .is_some()
    );
    // Observe a real wait on this transaction before crossing the signed
    // boundary. Inspect locks on the gate connection itself, not a third one.
    let release = async move {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM pg_locks WHERE NOT granted
                 AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *gate)
            .await
            .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the directory change did not reach its gate");
        tokio::time::sleep((term.valid_from - Utc::now()).to_std().unwrap()).await;
        gate.commit().await.unwrap();
    };
    (site, headers, release)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn interrupted_client_rotation_keeps_the_previous_verifier(pool: PgPool) {
    let (site, headers, release) = directory_transition(
        &pool,
        "SELECT actor_id FROM oe_scim_client WHERE singleton FOR UPDATE",
    )
    .await;
    let (rotation, ()) = tokio::join!(site.rotate(), release);
    assert!(rotation.is_err());
    assert!(site.authenticate(&headers).await.is_ok());
    assert!(site.rotate().await.is_ok());
    assert!(matches!(
        site.authenticate(&headers).await,
        Err(ScimError(StatusCode::UNAUTHORIZED, _))
    ));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_directory_refusal_cannot_commit_under_another_signed_term(pool: PgPool) {
    crate::delivery::Delivery::install(&pool).await.unwrap();
    let (site, headers, release) =
        directory_transition(&pool, "LOCK TABLE oe_audit_evidence IN SHARE MODE").await;
    let employee: Uuid = sqlx::query_scalar(
        "WITH p AS (
           INSERT INTO principals(id,kind,name,enabled)
           VALUES(gen_random_uuid(),'employee','Inactive employee',false) RETURNING id
         ) INSERT INTO oe_scim_users(id,external_id,user_name)
           SELECT id,'pending','pending@example.test' FROM p RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let enable = || {
        change(
            State(site.clone()),
            Path(employee),
            headers.clone(),
            Json(PatchUser {
                schemas: vec![PATCH.into()],
                operations: vec![Change {
                    op: "replace".into(),
                    path: Some("active".into()),
                    value: json!(true),
                }],
            }),
        )
    };
    // The audit insert waits after the history insert. Neither record may
    // outlive the signed decision that created it.
    let (blocked, ()) = tokio::join!(enable(), release);
    assert_eq!(blocked.unwrap_err().0, StatusCode::CONFLICT);
    let state = || {
        sqlx::query_as::<_, (bool, i64, i64)>(
            "SELECT enabled,
           (SELECT count(*) FROM history WHERE event='scim.employee_version_required'),
           (SELECT count(*) FROM oe_audit_evidence WHERE event='scim.employee_version_required')
         FROM principals WHERE id=$1",
        )
        .bind(employee)
        .fetch_one(&pool)
    };
    assert_eq!(state().await.unwrap(), (false, 0, 0));
    assert_eq!(
        enable().await.unwrap_err().0,
        StatusCode::PRECONDITION_REQUIRED
    );
    assert_eq!(state().await.unwrap(), (false, 1, 1));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn a_provisioning_write_cannot_finish_under_a_different_signed_term(pool: PgPool) {
    // The handler inserts both the principal and the directory mapping
    // before its journal write. Hold it there as the pending term starts.
    let (site, headers, release) =
        directory_transition(&pool, "LOCK TABLE history IN SHARE MODE").await;
    let provision = || {
        create(
            State(site.clone()),
            headers.clone(),
            Json(CreateUser {
                schemas: vec![USER.into()],
                external_id: "interrupted".into(),
                user_name: "interrupted@example.test".into(),
                display_name: None,
                active: true,
            }),
        )
    };

    let (result, ()) = tokio::join!(provision(), release);
    assert_eq!(result.unwrap_err().0, StatusCode::CONFLICT);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM principals WHERE name='interrupted@example.test'),
                (SELECT count(*) FROM oe_scim_users WHERE external_id='interrupted'),
                (SELECT count(*) FROM history WHERE event='scim.employee_provisioned')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0));
    assert_eq!(
        provision()
            .await
            .unwrap_or_else(IntoResponse::into_response)
            .status(),
        StatusCode::CREATED
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires a disposable Postgres cluster"]
async fn directory_changes_fence_delegated_results_without_erasing_independent_authority(
    pool: PgPool,
) {
    let core = Store::from_pool(pool.clone()).await.unwrap();
    let fixture = core.seed_fixture().await.unwrap();
    let admin = core.authenticate(&fixture.admin_token).await.unwrap();
    let seat = fixture.seats[0];
    let (signing, verifier) = signer();
    let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
    let org = licenses.status().await.unwrap().organization_id;
    licenses
        .import(&issue(&signing, &claims(org, Utc::now())))
        .await
        .unwrap();
    let site = Directory::open(pool.clone(), licenses.clone())
        .await
        .unwrap();
    let provision = site.rotate().await.unwrap();
    let router = mount(core.clone(), licenses).await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let user:Value=http.post(format!("{root}/scim/v2/Users")).bearer_auth(&provision)
        .json(&json!({"schemas":[USER],"externalId":"external-requester","userName":"member@example.invalid"}))
        .send().await.unwrap().error_for_status().unwrap().json().await.unwrap();
    let id: Uuid = serde_json::from_value(user["id"].clone()).unwrap();
    let group: Value = http
        .post(format!("{root}/scim/v2/Groups"))
        .bearer_auth(&provision)
        .json(
            &json!({"schemas":["urn:ietf:params:scim:schemas:core:2.0:Group"],
        "externalId":"directory-research","displayName":"Research","members":[{"value":id}]}),
        )
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let gid = group["id"].as_str().unwrap();
    http.put(format!(
        "{root}/enterprise/seats/{seat}/request-groups/{gid}"
    ))
    .bearer_auth(&fixture.admin_token)
    .send()
    .await
    .unwrap()
    .error_for_status()
    .unwrap();
    let group_update = |op: &str| {
        http.patch(format!("{root}/scim/v2/Groups/{gid}"))
        .bearer_auth(&provision).json(&json!({"schemas":[PATCH],"Operations":[{"op":op,"path":"members","value":[{"value":id}]}]}))
    };
    let activation = |enabled: bool| {
        http.patch(format!("{root}/scim/v2/Users/{id}"))
        .bearer_auth(&provision).json(&json!({"schemas":[PATCH],"Operations":[{"op":"replace","path":"active","value":enabled}]}))
    };

    // As in the Core delegation tests, simulate independent employee login.
    let token = core.employee_session(&admin, id).await.unwrap();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let person = core.authenticate(&token).await.unwrap();
    let key = keyring();
    let mut input = prepare_source(&core, &admin, &person, seat, &key).await;
    let collection = input.collection;
    let duty = input.duty.clone();
    let grant = core.delegate_source(&person, input).await.unwrap();
    let task = core
        .submit(
            &person,
            seat,
            "Private check",
            json!({"personal_research":grant}),
            "first",
        )
        .await
        .unwrap();
    let promise = core
        .create_commitment(
            &admin,
            task.id,
            "Report the deadline",
            Utc::now() + Duration::hours(1),
        )
        .await
        .unwrap();
    let lease = core.claim_live().await.unwrap().unwrap();
    assert_eq!(
        core.delegated_read(&lease).await.unwrap().unwrap().id,
        grant
    );
    core.prepare_delegated_read(&lease, grant, json!({"body":"Friday"}))
        .await
        .unwrap();
    let removed = group_update("remove")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(core.delegated_read(&lease).await.is_err());
    group_update("add")
        .header("If-Match", removed.headers()["etag"].clone())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(matches!(
        core.finish_delegated_read(&lease, grant, "v1", "Friday", &key)
            .await,
        Err(Error::Denied)
    ));
    core.hold(&lease, "permission_lost").await.unwrap();
    assert_eq!(core.commitments(&admin).await.unwrap()[0].id, promise.id);

    core.set_requester(&admin, seat, id, true).await.unwrap();
    input = Delegate {
        id: Uuid::new_v4(),
        seat,
        collection,
        duty,
        item: "20".into(),
        purpose: "Confirm date".into(),
        standing: true,
        expires_at: Utc::now() + Duration::hours(2),
    };
    let second = core.delegate_source(&person, input).await.unwrap();
    // One draft is ready for the employee while a second response on
    // the same standing grant is still outstanding at directory disable.
    let ready = core
        .submit(
            &person,
            seat,
            "Private follow-up",
            json!({"personal_research": second}),
            "ready",
        )
        .await
        .unwrap();
    let lease = core.claim_live().await.unwrap().unwrap();
    assert_eq!(lease.task_id(), ready.id);
    core.prepare_delegated_read(&lease, second, json!({"body":"Tuesday"}))
        .await
        .unwrap();
    core.finish_delegated_read(&lease, second, "v2", "Tuesday", &key)
        .await
        .unwrap();
    assert!(core.personal_evidence(&person, ready.id).await.is_ok());
    let other = core
        .submit(
            &person,
            seat,
            "Check another date",
            json!({"personal_research":second}),
            "second",
        )
        .await
        .unwrap();
    let lease = core.claim_live().await.unwrap().unwrap();
    core.prepare_delegated_read(&lease, second, json!({"body":"Tuesday"}))
        .await
        .unwrap();
    group_update("remove")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        core.delegated_read(&lease).await.unwrap().unwrap().id,
        second
    );
    let disabled = activation(false)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    activation(true)
        .header("If-Match", disabled.headers()["etag"].clone())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(matches!(
        core.finish_delegated_read(&lease, second, "v2", "Tuesday", &key)
            .await,
        Err(Error::Denied)
    ));
    let ended: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_delegations d
         JOIN knowledge_delegations g ON g.id=d.grant_id
         JOIN tasks t ON t.id=d.task_id
         WHERE d.task_id=ANY($1) AND t.requester_id=$2 AND g.revoked_at IS NOT NULL
           AND d.report IS NULL AND d.source_revision IS NULL AND d.expires_at<=clock_timestamp()",
    )
    .bind([task.id, ready.id, other.id])
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(ended, 3);
    assert!(core.authenticate(&token).await.is_err());
    let fresh = core
        .authenticate(&core.employee_session(&admin, id).await.unwrap())
        .await
        .unwrap();
    assert!(core.personal_evidence(&fresh, ready.id).await.is_err());
    assert!(
        core.submit(&fresh, seat, "New manual request", json!({}), "new")
            .await
            .is_ok()
    );
    assert_eq!(core.commitments(&admin).await.unwrap()[0].seat_id, seat);
    server.abort();
}
