use super::*;
use crate::entitlement::tests::{claims, issue, signer};
use chrono::Utc;
use openemployee_store::{
    CollectionGrant, KnowledgeDocument, KnowledgeQuery, KnowledgeRecord, KnowledgeUse,
    onboarding::{
        HandbookEntry, OnboardingDraft, OnboardingOutput, Prediction, Recommendation, StudySource,
        TrainingCase,
    },
};

struct Interview {
    store: Store,
    session: Uuid,
    admin: String,
    member: String,
    member_id: Uuid,
    endpoint: String,
    client: reqwest::Client,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Interview {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Interview {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool.clone()).await.unwrap();
        let token = store.bootstrap("Example", "Editor").await.unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Studio").await.unwrap();
        let user = store.add_employee(&admin, "Subject expert").await.unwrap();
        let employee = store.employee_session(&admin, user.id).await.unwrap();
        let setup =
            serde_json::from_value(json!({"team_id":team.id,"brief":{"title":"Museum loans",
            "inputs":[{"kind":"goal","text":"Coordinate return dates with lenders."}]}}))
            .unwrap();
        let session = store
            .start_onboarding(&admin, Uuid::new_v4(), setup)
            .await
            .unwrap();
        let (issuer, verifier) = signer();
        let licenses = Licenses::open(pool.clone(), verifier).await.unwrap();
        let org = licenses.status().await.unwrap().organization_id;
        licenses
            .import(&issue(&issuer, &claims(org, Utc::now())))
            .await
            .unwrap();
        let router = mount(store.clone(), licenses).await.unwrap();
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "http://{}/api/v1/enterprise/interviews/{}",
            socket.local_addr().unwrap(),
            session.id
        );
        let server = tokio::spawn(async move { axum::serve(socket, router).await.unwrap() });
        Self {
            store,
            session: session.id,
            admin: token,
            member: employee,
            member_id: user.id,
            endpoint,
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            server,
        }
    }

    async fn send(&self, token: &str, revision: i64, action: Value) -> reqwest::Response {
        let view = if token == self.admin {
            Value::Null
        } else {
            self.get(token).await.json().await.unwrap_or(Value::Null)
        };
        self.send_from(token, revision, &view, action).await
    }

    async fn send_from(
        &self,
        token: &str,
        revision: i64,
        view: &Value,
        action: Value,
    ) -> reqwest::Response {
        let mut input = json!({"revision":revision,"request_id":Uuid::new_v4(),"action":action});
        if let Some(invitation) = view.get("invitation_id") {
            input["invitation_id"] = invitation.clone();
        }
        self.client
            .post(&self.endpoint)
            .bearer_auth(token)
            .json(&input)
            .send()
            .await
            .unwrap()
    }

    async fn get(&self, token: &str) -> reqwest::Response {
        self.client
            .get(&self.endpoint)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
    }

    async fn index(&self, token: &str) -> Value {
        self.client
            .get(self.endpoint.rsplit_once('/').unwrap().0)
            .bearer_auth(token)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    }

    async fn invite(&self, role: &str) -> Uuid {
        let reply=self.send(&self.admin,1,json!({"kind":"invite","permission":role,"participant":self.member_id,"minutes":60})).await;
        assert_eq!(reply.status(), StatusCode::OK);
        serde_json::from_value(reply.json::<Value>().await.unwrap()["invitation"].clone()).unwrap()
    }

    async fn save_fixture(&self, revision: i64, workbook: Workbook) {
        let changes = sqlx::query(
            "UPDATE onboarding_revisions SET state=$1 WHERE session_id=$2 AND revision=$3",
        )
        .bind(DbJson(workbook))
        .bind(self.session)
        .bind(revision)
        .execute(self.store.postgres())
        .await
        .unwrap();
        assert_eq!(changes.rows_affected(), 1);
    }
}

fn recommend(workbook: &mut Workbook) -> Value {
    let topics = workbook.next_topics();
    let offers = topics
        .iter()
        .map(|&topic| Recommendation {
            topic,
            question: Some("How should this be handled?".into()),
            recommendation: "Use the current register.".into(),
            evidence: vec!["input:1".into()],
        })
        .collect();
    workbook
        .accept_output(OnboardingOutput::Recommendations(offers), Uuid::new_v4())
        .unwrap();
    json!({"kind":"answer","answers":topics.iter().map(|topic|json!({"topic":topic,"answer":"Verify the lender's signed amendment."})).collect::<Vec<_>>()})
}

mod concurrency;
mod questions;
mod topics;

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn coauthor_has_only_current_session_and_loses_it_on_uncited_source_revocation(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool.clone()).await;
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    let guest = f.store.authenticate(&f.member).await.unwrap();
    let mut s = f
        .store
        .onboarding_session(&admin, f.session)
        .await
        .unwrap()
        .state
        .0;
    let mut collections = vec![];
    for label in ["Catalogue", "Uncited register"] {
        let c = f
            .store
            .create_collection(&admin, Uuid::new_v4(), label)
            .await
            .unwrap();
        f.store
            .publish_knowledge(
                &admin,
                c,
                0,
                KnowledgeDocument {
                    external_id: "loan".into(),
                    source_revision: "r1".into(),
                    title: label.into(),
                    url: None,
                    authority: KnowledgeUse::Procedure,
                    effective_from: None,
                    effective_until: None,
                    records: vec![KnowledgeRecord {
                        locator: "p1".into(),
                        text: "Loan evidence".into(),
                    }],
                },
            )
            .await
            .unwrap();
        let hit = f
            .store
            .search_knowledge(
                &admin,
                KnowledgeQuery {
                    query: "loan".into(),
                    collection_id: Some(c),
                    limit: None,
                },
            )
            .await
            .unwrap()
            .remove(0);
        let grant = CollectionGrant {
            principal_id: f.member_id,
            can_publish: false,
            can_delegate: false,
            expires_at: None,
        };
        let generation = f
            .store
            .set_collection_grant(&admin, c, hit.generation, f.member_id, Some(grant))
            .await
            .unwrap();
        s.setup.collections.insert(c);
        s.add_sources(vec![StudySource::from(&hit)]).unwrap();
        collections.push((c, generation));
    }
    let answers = recommend(&mut s);
    s.pending[0].evidence = vec![format!("citation:{}", s.sources[0].citation_id)];
    f.save_fixture(1, s).await;
    assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
    let id = f.invite("coauthor").await;
    let index = f.index(&f.member).await;
    assert!(index["items"][0]["title"].is_null());
    assert!(index["items"][0]["revocable"].is_null());
    assert!(index["items"][0]["revision"].is_null());
    let shared = f.get(&f.member).await.json::<Value>().await.unwrap();
    assert_eq!(shared["team"], json!([]));
    assert_eq!(shared["invitations"], json!([]));
    assert_eq!(shared["access_until"], shared["expires_at"]);
    assert!(f.store.onboarding_session(&guest, f.session).await.is_err());
    assert!(
        f.store
            .onboarding_sessions(&guest)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(f.get(&f.member).await.status(), StatusCode::OK);
    let extra =
        json!({"kind":"invite","participant":admin.id(),"permission":"reviewer","minutes":5});
    assert_eq!(
        f.send(&f.member, 1, extra).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.send(&f.member, 1, answers.clone()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.send(&f.member, 1, answers).await.status(),
        StatusCode::CONFLICT
    );
    let mut s = f.store.onboarding_session(&admin, f.session).await.unwrap();
    assert_eq!(s.revision, 2);
    let next = recommend(&mut s.state);
    f.save_fixture(2, s.state.0).await;
    assert_eq!(f.get(&f.member).await.status(), StatusCode::OK);
    let (c, generation) = collections[1];
    let revision = f
        .store
        .set_collection_grant(&admin, c, generation, f.member_id, None)
        .await
        .unwrap();
    assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        f.send(&f.member, 2, next).await.status(),
        StatusCode::NOT_FOUND
    );
    f.store
        .set_collection_grant(
            &admin,
            c,
            revision,
            f.member_id,
            Some(CollectionGrant {
                principal_id: f.member_id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
    // If the editor loses a source, the index must still allow revocation
    // without returning any workbook content or excerpts.
    sqlx::query("UPDATE knowledge_collections SET paused=true WHERE id=$1")
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.get(&f.admin).await.status(), StatusCode::NOT_FOUND);
    let removal = f.index(&f.admin).await;
    assert_eq!(removal["items"][0]["revocable"][0]["id"], json!(id));
    assert_eq!(removal["items"][0]["revision"], 2);
    assert!(!removal.to_string().contains("Loan evidence"));
    assert_eq!(
        f.send(&f.admin, 2, json!({"kind":"revoke","invitation":id}))
            .await
            .status(),
        StatusCode::OK
    );
    assert!(f.index(&f.admin).await["items"][0]["revocable"].is_null());
    sqlx::query("UPDATE knowledge_collections SET paused=false WHERE id=$1")
        .bind(c)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(f.get(&f.admin).await.status(), StatusCode::OK);
    let attributed: Uuid = sqlx::query_scalar(
        "SELECT actor_id FROM oe_interview_history WHERE session_id=$1 AND event='answered'",
    )
    .bind(f.session)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(attributed, f.member_id);
}

async fn prepared_draft(f: &Interview) -> (String, Workbook) {
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    let mut workbook = f
        .store
        .onboarding_session(&admin, f.session)
        .await
        .unwrap()
        .state
        .0;
    while !workbook.next_topics().is_empty() {
        let answers = recommend(&mut workbook);
        workbook
            .answer(
                serde_json::from_value(answers["answers"].clone()).unwrap(),
                false,
            )
            .unwrap();
    }
    let mut role: openemployee_domain::RolePack =
        serde_json::from_str(include_str!("../../../fixtures/roles/billing.json")).unwrap();
    role.role = "independent-example".into();
    let digest = role.digest();
    let handbook = workbook
        .decisions
        .keys()
        .map(|&topic| HandbookEntry {
            topic,
            guidance: "Check signed return terms.".into(),
            evidence: vec!["input:1".into()],
        })
        .collect();
    let scenarios = role
        .duties
        .iter()
        .enumerate()
        .map(|(n, d)| TrainingCase {
            duty: d.id.clone(),
            situation: "A delayed return".into(),
            expected: "Check the lender".into(),
            escalate: n == 1,
        })
        .collect();
    workbook
        .accept_output(
            OnboardingOutput::Draft(Box::new(OnboardingDraft {
                role,
                handbook,
                scenarios,
                gaps: vec![],
            })),
            Uuid::new_v4(),
        )
        .unwrap();
    (digest, workbook)
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn an_old_role_approval_cannot_publish_an_ambiguous_interview(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let (digest, valid) = prepared_draft(&f).await;
    f.save_fixture(1, valid.clone()).await;
    f.invite("reviewer").await;
    let approve = json!({"kind":"review","approve":true,"digest":digest,"note":"Reviewed."});
    assert_eq!(
        f.send(&f.member, 1, approve.clone()).await.status(),
        StatusCode::OK
    );
    for duplicate in [true, false] {
        // Restored snapshots may have a valid role digest and a saved
        // approval even though the handbook did not have unique topics.
        let mut restored = valid.clone();
        let lines = &mut restored.draft.as_mut().unwrap().handbook;
        if duplicate {
            let mut conflict = lines[0].clone();
            conflict.guidance = "Skip the original check.".into();
            lines.push(conflict);
        } else {
            lines.pop();
        }
        f.save_fixture(1, restored).await;
        let editor = f.get(&f.admin).await.json::<Value>().await.unwrap();
        let reviewer = f.get(&f.member).await.json::<Value>().await.unwrap();
        let review = f.send(&f.member, 1, approve.clone()).await.status();
        let publish = f
            .send(&f.admin, 1, json!({"kind":"publish","digest":digest}))
            .await
            .status();
        assert_eq!(
            (review, publish),
            (StatusCode::CONFLICT, StatusCode::CONFLICT)
        );
        assert_eq!(editor["readiness"]["review_ready"], false);
        assert_eq!(editor["can_publish"], false);
        assert_eq!(reviewer["can_review"], false);
        assert_eq!(editor["review"]["approved"], 1);
        assert!(editor["workbook"]["draft"]["handbook"].is_array());
    }
    let events: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM role_versions WHERE digest=$1),
              (SELECT count(*) FROM oe_interview_history WHERE event='approved'),
              (SELECT count(*) FROM oe_interview_history WHERE event='published')",
    )
    .bind(digest)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(events, (0, 1, 0));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn publication_needs_a_current_independent_review_and_never_issues_grants(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool.clone()).await;
    let (digest, workbook) = prepared_draft(&f).await;
    f.save_fixture(1, workbook).await;
    let publish = json!({"kind":"publish","digest":digest});
    let approval = json!({"kind":"review","approve":true,"digest":digest,"note":"Reviewed outcomes and scope."});
    assert_eq!(
        f.send(&f.admin, 1, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    let invite = f.invite("reviewer").await;
    let get = |token: &str| {
        let req = f.client.get(&f.endpoint).bearer_auth(token);
        async move {
            req.send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };
    assert_eq!(get(&f.admin).await["can_publish"], false);
    assert_eq!(get(&f.member).await["can_review"], true);
    assert_eq!(get(&f.admin).await["review"]["pending"], 1);
    assert_eq!(
        f.send(
            &f.member,
            1,
            json!({"kind":"review","approve":false,"note":"Check the exception","digest":digest})
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert_eq!(get(&f.admin).await["review"]["changes_requested"], 1);
    assert_eq!(
        f.send(&f.member, 1, publish.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.send(&f.member, 1, approval.clone()).await.status(),
        StatusCode::OK
    );
    sqlx::query("UPDATE oe_interview_invitations SET expires_at=clock_timestamp()-interval '1 minute' WHERE id=$1")
        .bind(invite).execute(&pool).await.unwrap();
    assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(get(&f.admin).await["can_publish"], false);
    assert_eq!(
        f.send(&f.admin, 1, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    f.invite("reviewer").await;
    assert_eq!(
        f.send(&f.admin, 1, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.send(&f.member, 1, approval).await.status(),
        StatusCode::OK
    );
    assert_eq!(get(&f.admin).await["can_publish"], true);
    assert_eq!(f.send(&f.admin, 1, publish).await.status(), StatusCode::OK);
    let published = get(&f.admin).await;
    assert_eq!(published["review"]["published"], true);
    assert_eq!(published["can_publish"], false);
    assert_eq!(get(&f.member).await["can_review"], false);
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM role_versions WHERE digest=$1),
        (SELECT count(*) FROM seats),(SELECT count(*) FROM grants)",
    )
    .bind(digest)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(counts, (1, 0, 0));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn existing_library_entry_must_match_the_reviewed_pack(pool: sqlx::PgPool) {
    let f = Interview::new(pool.clone()).await;
    let (digest, workbook) = prepared_draft(&f).await;
    let role = workbook.draft.as_ref().unwrap().role.clone();
    f.save_fixture(1, workbook).await;
    f.invite("reviewer").await;
    let approve = json!({"kind":"review","approve":true,"digest":digest,"note":"Reviewed."});
    let publish = json!({"kind":"publish","digest":digest});
    assert_eq!(f.send(&f.member, 1, approve).await.status(), StatusCode::OK);
    let mut other = role.clone();
    other.mission = "A different set of unapproved instructions".into();
    sqlx::query("INSERT INTO role_versions(role,digest,pack) VALUES ($1,$2,$3)")
        .bind(&role.role)
        .bind(&digest)
        .bind(DbJson(&other))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        f.send(&f.admin, 1, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    let owner = f.store.authenticate(&f.admin).await.unwrap();
    assert_eq!(
        f.store
            .export_role(&owner, &role.role, &digest)
            .await
            .unwrap(),
        other
    );
    assert!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM oe_interview_history WHERE event='published')
          OR EXISTS(SELECT FROM history WHERE event IN ('role.published','onboarding.published'))",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    );
    sqlx::query("UPDATE role_versions SET pack=$3 WHERE role=$1 AND digest=$2")
        .bind(&role.role)
        .bind(&digest)
        .bind(DbJson(&role))
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        f.send(&f.admin, 1, publish.clone()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.send(&f.admin, 1, publish).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        f.store
            .export_role(&owner, &role.role, &digest)
            .await
            .unwrap(),
        role
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM oe_interview_history WHERE event='published'"
        )
        .fetch_one(&pool)
        .await
        .unwrap(),
        1
    );
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn joint_revision_requires_fresh_review_and_keeps_the_role_and_owner_decisions(
    pool: sqlx::PgPool,
) {
    let f = Interview::new(pool.clone()).await;
    let (digest, mut workbook) = prepared_draft(&f).await;
    let (entry, authority, predictions) = {
        let draft = workbook.draft.as_mut().unwrap();
        draft.gaps.push("Which record proves completion?".into());
        let entry = draft
            .handbook
            .iter()
            .position(|h| h.topic == Topic::Outputs)
            .unwrap();
        let authority = draft
            .handbook
            .iter()
            .position(|h| h.topic == Topic::Authority)
            .unwrap();
        let predictions = draft
            .scenarios
            .iter()
            .enumerate()
            .map(|(case, scenario)| Prediction {
                case,
                duty: scenario.duty.clone(),
                escalate: scenario.escalate,
                work: None,
            })
            .collect();
        (entry, authority, predictions)
    };
    workbook
        .accept_output(OnboardingOutput::Exercise(predictions), Uuid::new_v4())
        .unwrap();
    let initial = json!(workbook);
    f.save_fixture(1, workbook).await;
    let admin = f.store.authenticate(&f.admin).await.unwrap();
    let person = f
        .store
        .add_employee(&admin, "Independent reader")
        .await
        .unwrap();
    let reviewer = f.store.employee_session(&admin, person.id).await.unwrap();
    let coauthor = f.invite("coauthor").await;
    let invite =
        json!({"kind":"invite","permission":"reviewer","participant":person.id,"minutes":15});
    assert_eq!(f.send(&f.admin, 1, invite).await.status(), StatusCode::OK);
    let publish = json!({"kind":"publish","digest":digest});
    let approve =
        json!({"kind":"review","digest":digest,"approve":true,"note":"Checked the draft."});
    assert_eq!(
        f.send(&reviewer, 1, approve.clone()).await.status(),
        StatusCode::OK
    );
    let edit = json!({"kind":"revise","entry":entry,"guidance":"Compare the signed register with the return date."});
    let close = json!({"kind":"revise","entry":entry,"guidance":"Capture the register revision and the verified return date.","resolve_gap":0});
    assert_eq!(
        f.send(&reviewer, 1, edit.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.send(&f.member, 1, close.clone()).await.status(),
        StatusCode::FORBIDDEN
    );
    let protected = json!({"kind":"revise","entry":authority,"guidance":"Change authorization."});
    assert_eq!(
        f.send(&f.member, 1, protected).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        f.send(&f.member, 1, edit.clone()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.send(&f.admin, 1, edit).await.status(),
        StatusCode::CONFLICT
    );
    let revised = f.get(&reviewer).await.json::<Value>().await.unwrap();
    let changed = &revised["workbook"];
    assert_eq!(changed["draft"]["role"], initial["draft"]["role"]);
    assert_eq!(
        changed["draft"]["handbook"][authority],
        initial["draft"]["handbook"][authority]
    );
    assert_eq!(changed["draft"]["handbook"][entry]["evidence"], json!([]));
    assert_eq!(changed["draft"]["scenarios"], initial["draft"]["scenarios"]);
    assert_eq!(changed["decisions"], initial["decisions"]);
    assert!(changed["exercise"].is_null());
    assert_eq!(
        f.send(&reviewer, 2, approve.clone()).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        f.send(&f.admin, 2, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(f.send(&f.admin, 2, close).await.status(), StatusCode::OK);
    assert_eq!(
        f.send(&f.admin, 3, publish.clone()).await.status(),
        StatusCode::CONFLICT
    );
    let revoke = json!({"kind":"revoke","invitation":coauthor});
    assert_eq!(f.send(&f.admin, 3, revoke).await.status(), StatusCode::OK);
    assert_eq!(f.get(&f.member).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(f.send(&reviewer, 3, approve).await.status(), StatusCode::OK);
    assert_eq!(f.send(&f.admin, 3, publish).await.status(), StatusCode::OK);
    let entries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM oe_interview_history WHERE session_id=$1 AND event='corrected'",
    )
    .bind(f.session)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(entries, 2);
}
