use super::*;
use crate::{
    Deploy, NewConnection, Preparation, ProviderResult, RegisterModel, Revocable, SeatBudget,
};
use openemployee_domain::{Grant, Mode, RolePack};
use std::collections::BTreeSet;

fn policy(connection: Uuid) -> DeliveryPolicy {
    DeliveryPolicy {
        connection,
        change: "issue-044".into(),
        repository: "example/books".into(),
        target: "main".into(),
        ci_config_sha256: "c".repeat(64),
        minimum_approvals: 1,
        merge: MergePolicy::Approval,
        github: None,
        gitlab: None,
        deploy_to: None,
        remote_agent: Some(RemoteAgent {
            name: "external-sandbox".into(),
            ceiling_micros: 123,
        }),
    }
}
fn state() -> Value {
    json!({"repository":"example/books","change":"issue-044","target":"main","head":"a".repeat(40),"tree":"b".repeat(40),
        "ci":{"run":"build-7","head":"a".repeat(40),"tree":"b".repeat(40),"config_sha256":"c".repeat(64),"passed":true},
        "review":{"head":"a".repeat(40),"approvals":1,"open_threads":0},
        "merged":{"head":"a".repeat(40),"revision":"e".repeat(40),"target_contains":true}})
}

#[test]
fn accepts_only_current_ci_and_review_for_the_exact_merged_tree() {
    let mut p = policy(Uuid::new_v4());
    let change = |v: Value| serde_json::from_value::<Change>(v).unwrap();
    assert!(change(state()).complete(&p));
    for (path, value) in [
        ("/repository", json!("other/books")),
        ("/change", json!("issue-045")),
        ("/target", json!("dev")),
        ("/ci/config_sha256", json!("d".repeat(64))),
        ("/ci/passed", json!(false)),
        ("/ci/head", json!("7".repeat(40))),
        ("/ci/tree", json!("8".repeat(40))),
        ("/review/head", json!("0".repeat(40))),
        ("/review/open_threads", json!(1)),
        ("/review/approvals", json!(0)),
        ("/merged/head", json!("f".repeat(40))),
        ("/merged/target_contains", json!(false)),
        ("/merged", Value::Null),
    ] {
        let mut stale = state();
        *stale.pointer_mut(path).unwrap() = value;
        assert!(!change(stale).complete(&p), "{path}");
    }
    p.deploy_to = Some("approved".into());
    let mut deployed = state();
    deployed["deployment"] =
        json!({"environment":"preview","revision":"e".repeat(40),"healthy":true});
    assert!(!change(deployed.clone()).complete(&p));
    deployed["deployment"]["environment"] = json!("approved");
    assert!(change(deployed.clone()).complete(&p));
    deployed["deployment"]["revision"] = json!("9".repeat(40));
    assert!(!change(deployed).complete(&p));
}

struct Fixture {
    store: Store,
    admin: Human,
    team: Uuid,
    task: Uuid,
    seat: Uuid,
    connection: Uuid,
}
impl Fixture {
    async fn new(pool: sqlx::PgPool) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        let token = store
            .bootstrap("Development", "Administrator")
            .await
            .unwrap();
        let admin = store.authenticate(&token).await.unwrap();
        let team = store.add_team(&admin, "Development").await.unwrap().id;
        let pack: RolePack = serde_json::from_str(include_str!(
            "../../../../../fixtures/roles/software-developer.json"
        ))
        .unwrap();
        let digest = store.publish_role(&admin, pack.clone()).await.unwrap();
        let model = store
            .register_model(
                &admin,
                RegisterModel {
                    profile: serde_json::from_value(json!({
                        "label":"Fixture","endpoint":"http://127.0.0.1:1","model":"test",
                        "data":{"scope":"all_authorized"},"max_call_micros":0
                    }))
                    .unwrap(),
                    credential: None,
                },
                None,
            )
            .await
            .unwrap();
        let connection = store
            .register_connection(
                &admin,
                NewConnection {
                    team_id: Some(team),
                    label: "Delivery".into(),
                    provider: PROVIDER.into(),
                    endpoint: "http://127.0.0.1:1".into(),
                    credential: None,
                    operations: development_operations(),
                },
                None,
            )
            .await
            .unwrap()
            .id;
        let mut bindings = BTreeSet::new();
        for operation in development_operations() {
            let id = store
                .allow_binding(
                    &admin,
                    team,
                    Grant {
                        capability: operation.capability,
                        connection,
                        resource: "issue-044".into(),
                        include_children: false,
                        require_review: false,
                        expires_at: None,
                        arguments: Default::default(),
                    },
                )
                .await
                .unwrap();
            bindings.insert(id);
        }
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    name: "Worker".into(),
                    role: pack.role,
                    digest,
                    mode: Mode::Supervised,
                    primary: model.id,
                    fallback: None,
                    bindings,
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        store.company_budget(&admin, 0).await.unwrap();
        store
            .seat_budget(
                &admin,
                seat,
                SeatBudget {
                    daily_ceiling: 0,
                    priority_reserve: 0,
                    reserve_priority: 90,
                },
            )
            .await
            .unwrap();
        let task = store
            .submit(&admin, seat, "Ship change", json!({}), "change")
            .await
            .unwrap()
            .id;
        Self {
            store,
            admin,
            team,
            seat,
            task,
            connection,
        }
    }

    async fn desk(&self) -> Value {
        self.store
            .engineering_desk(&self.admin, self.task)
            .await
            .unwrap()
    }

    async fn bind(&self, p: DeliveryPolicy, previous: Option<Uuid>) -> DeliveryBinding {
        let revision = self
            .store
            .detail(&self.admin, self.task)
            .await
            .unwrap()
            .task
            .revision;
        self.store
            .bind_delivery(
                &self.admin,
                self.task,
                BindDelivery {
                    revision,
                    previous,
                    policy: p,
                },
            )
            .await
            .unwrap()
    }
    fn effect(&self, cap: &str, args: Value) -> Effect {
        Effect {
            capability: cap.into(),
            target: Target {
                connection: self.connection,
                resource: "issue-044".into(),
            },
            arguments: serde_json::from_value(args).unwrap(),
        }
    }

    async fn read(&self, value: Value) -> Uuid {
        let lease = self.store.claim_live().await.unwrap().unwrap();
        let plan = self.store.plan_live(&lease).await.unwrap();
        assert_eq!(plan.delivery.unwrap().policy.connection, self.connection);
        let id = self
            .store
            .propose(&lease, self.effect(READ, json!({})))
            .await
            .unwrap();
        let Preparation::Dispatch(permit) = self.store.prepare_live(&lease, id).await.unwrap()
        else {
            panic!("not dispatched")
        };
        let attempt = permit.id();
        self.store
            .finish_live(
                &lease,
                *permit,
                ProviderResult::Verified { evidence: value },
            )
            .await
            .unwrap();
        attempt
    }

    async fn check(&self, lease: &Lease, e: Effect) -> Result<bool, Error> {
        let mut tx = self.store.postgres().begin().await?;
        let access = operation(&mut tx, &e).await?;
        dispatch(&mut tx, lease, &e, &access).await
    }
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn fresh_change_evidence_gates_proposal_and_final_signoff(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut p = policy(f.connection);
    p.merge = MergePolicy::Human;
    let b = f.bind(p.clone(), None).await;
    let mut open = state();
    open["merged"] = Value::Null;
    let old = f.read(open.clone()).await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let merge = || {
        f.effect(MERGE,json!({"repository":"example/books","target":"main","head":"a".repeat(40),"tree":"b".repeat(40),"ci_config_sha256":"c".repeat(64),"ci_run":"build-7"}))
    };
    assert!(f.check(&lease, merge()).await.is_err());
    assert!(
        f.store
            .propose_outcome(&lease, "Opened PR", &[old])
            .await
            .is_err()
    );
    f.store
        .hold(&lease, "requested_owner_review")
        .await
        .unwrap();
    p.merge = MergePolicy::Approval;
    f.bind(p, Some(b.binding_id)).await;
    let held = f.store.detail(&f.admin, f.task).await.unwrap();
    f.store
        .retry_held(&f.admin, f.task, held.task.revision)
        .await
        .unwrap();
    let id = f.read(open).await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert!(f.check(&lease, merge()).await.unwrap());
    let mut wrong = merge();
    wrong.arguments.insert("head".into(), json!("b".repeat(40)));
    assert!(f.check(&lease, wrong).await.is_err());
    assert!(
        f.check(
            &lease,
            f.effect(
                DEPLOY,
                json!({"repository":"example/books","revision":"e".repeat(40),"environment":"prod"})
            )
        )
        .await
        .is_err()
    );
    let proposal = f.store.propose(&lease, merge()).await.unwrap();
    assert!(matches!(
        f.store.prepare_live(&lease, proposal).await.unwrap(),
        Preparation::WaitingReview
    ));
    let review = f
        .store
        .detail(&f.admin, f.task)
        .await
        .unwrap()
        .review
        .unwrap();
    f.store
        .approve(&f.admin, review.id, &review.digest)
        .await
        .unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    sqlx::query(
        "UPDATE attempts SET started_at=clock_timestamp()-interval '6 minutes' WHERE id=$1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(f.store.prepare_live(&lease, proposal).await.is_err());
    f.store.hold(&lease, "stale_provider").await.unwrap();
    let held = f.store.detail(&f.admin, f.task).await.unwrap();
    f.store
        .retry_held(&f.admin, f.task, held.task.revision)
        .await
        .unwrap();
    let current = f.read(state()).await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert!(
        f.store
            .propose_outcome(&lease, "Merged", &[old])
            .await
            .is_err()
    );
    f.store
        .propose_outcome(&lease, "Merged", &[current])
        .await
        .unwrap();
    let waiting = f.store.detail(&f.admin, f.task).await.unwrap();
    f.store
        .revoke(&f.admin, Revocable::Connection, f.connection)
        .await
        .unwrap();
    assert!(
        f.store
            .verify_outcome(&f.admin, f.task, waiting.task.revision, None)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn remote_job_requires_the_assigned_agent_and_budget_then_confirms_verified_merge(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool).await;
    f.bind(policy(f.connection), None).await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let request = |agent: &str, cost: i64| {
        f.effect(AGENT,json!({"repository":"example/books","target":"main","agent":agent,"ceiling_micros":cost}))
    };
    assert!(
        f.check(&lease, request("external-sandbox", 124))
            .await
            .is_err()
    );
    assert!(f.check(&lease, request("unapproved", 123)).await.is_err());
    let id = f
        .store
        .propose(&lease, request("external-sandbox", 123))
        .await
        .unwrap();
    assert!(matches!(
        f.store.prepare_live(&lease, id).await.unwrap(),
        Preparation::WaitingReview
    ));
    let review = f
        .store
        .detail(&f.admin, f.task)
        .await
        .unwrap()
        .review
        .unwrap();
    f.store.approve(&f.admin, id, &review.digest).await.unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    let Preparation::Dispatch(permit) = f.store.prepare_live(&lease, id).await.unwrap() else {
        panic!("agent not dispatched")
    };
    f.store
        .finish_live(
            &lease,
            *permit,
            ProviderResult::Verified {
                evidence: json!({"provider_receipt":"cloud-job-6"}),
            },
        )
        .await
        .unwrap();
    let current = f.read(state()).await;
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert!(
        f.check(&lease, request("external-sandbox", 123))
            .await
            .is_err()
    );
    f.store
        .propose_outcome(&lease, "The updated change is merged", &[current])
        .await
        .unwrap();
    let waiting = f.store.detail(&f.admin, f.task).await.unwrap();
    f.store
        .verify_outcome(&f.admin, f.task, waiting.task.revision, None)
        .await
        .unwrap();
    let done = f.store.detail(&f.admin, f.task).await.unwrap();
    assert_eq!(done.task.state, "done");
    assert_eq!(done.task.seat_id, f.seat);
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn only_current_approved_project_patch_can_be_submitted(pool: sqlx::PgPool) {
    use crate::{AssignProject, WorkspaceCodeGrant, WorkspaceProvider};
    use openemployee_domain::guest::CodingAgent;
    let f = Fixture::new(pool).await;
    let host = "patch-host";
    f.store
        .configure_workspace_host(host, WorkspaceProvider::Libvirt, 1, 300)
        .await
        .unwrap();
    let setup = f.desk().await;
    assert_eq!(setup["hosts"][0]["name"], host);
    assert_eq!(setup["can_assign"], false);
    let change_host = |seat, revision, enabled| {
        f.store.grant_project_host(
            &f.admin,
            f.task,
            seat,
            revision,
            setup["policy_revision"].as_i64().unwrap(),
            WorkspaceCodeGrant {
                host: host.into(),
                enabled,
            },
        )
    };
    assert!(matches!(
        change_host(Uuid::new_v4(), 1, true).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        change_host(f.seat, 2, true).await,
        Err(Error::Conflict(_))
    ));
    change_host(f.seat, 1, true).await.unwrap();
    assert!(matches!(
        change_host(f.seat, 1, false).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(f.desk().await["can_assign"], true);
    let project = f
        .store
        .assign_project(
            &f.admin,
            f.task,
            AssignProject {
                revision: 1,
                bundle_sha256: "a".repeat(64),
                base_commit: "d".repeat(40),
                branch: "worker/fix".into(),
                agent: CodingAgent::Native,
                max_commands: 2,
            },
        )
        .await
        .unwrap()
        .project
        .0;
    f.bind(policy(f.connection), None).await;
    let assignment = f.desk().await;
    assert_eq!(assignment["project"]["project"]["id"], json!(project.id));
    assert_eq!(assignment["can_assign"], false);
    f.read(state()).await;
    let mut controller = f
        .store
        .workspace_controller(host, WorkspaceProvider::Libvirt)
        .await
        .unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    f.store
        .submit_development(&lease, project.id, "git diff HEAD")
        .await
        .unwrap();
    let after = f.desk().await;
    assert_eq!(after["project"]["submitted"], 1);
    assert_eq!(after["proof"]["state"], "superseded");
    assert!(after["proof"].get("head").is_none());
    let boot = controller.next().await.unwrap().unwrap();
    controller.finish(&boot, true).await.unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    let proof = job.request.job;
    assert!(controller.authorize_code(&job).await.unwrap());
    let patch = "diff --git a/total b/total\n--- a/total\n+++ b/total\n@@ -1 +1 @@\n-41\n+42\n";
    controller
        .finish_code(job, Some(json!({"exit_code":0,"stdout":patch,"stderr":""})))
        .await
        .unwrap();
    let submit = |text: &str| {
        f.effect(SUBMIT,json!({"repository":"example/books","target":"main","branch":"worker/fix","base_commit":"d".repeat(40),"proof":proof,"patch":text}))
    };
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert!(f.check(&lease, submit(patch)).await.unwrap());
    assert!(
        f.check(&lease, submit("diff --git a/other b/other"))
            .await
            .is_err()
    );
    f.store
        .submit_development(&lease, project.id, "git diff HEAD")
        .await
        .unwrap();
    let job = controller.claim_code().await.unwrap().unwrap();
    assert!(controller.authorize_code(&job).await.unwrap());
    controller
        .finish_code(
            job,
            Some(json!({"exit_code":1,"stdout":"","stderr":"failed"})),
        )
        .await
        .unwrap();
    let lease = f.store.claim_live().await.unwrap().unwrap();
    assert!(f.check(&lease, submit(patch)).await.is_err());
    assert!(
        f.store
            .submit_development(&lease, project.id, "git diff HEAD")
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn desk_distinguishes_review_and_deployment_from_a_verified_outcome(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let mut p = policy(f.connection);
    p.deploy_to = Some("preview".into());
    let b = f.bind(p.clone(), None).await;
    let view = f.desk().await;
    assert_eq!(
        view["targets"],
        json!([{"label":"Delivery","connection":f.connection,"change":"issue-044"}])
    );
    assert_eq!(view["proof"]["state"], "awaiting_read");
    assert_eq!(view["previous"], json!(b.binding_id));
    assert!(!view.to_string().contains("127.0.0.1"));
    assert!(matches!(
        f.store
            .bind_delivery(
                &f.admin,
                f.task,
                BindDelivery {
                    revision: 1,
                    previous: None,
                    policy: p
                }
            )
            .await,
        Err(Error::Conflict(_))
    ));

    let mut response = state();
    response["repository"] = json!("different/private-name");
    f.read(response).await;
    let mismatch = f.desk().await;
    assert_eq!(mismatch["proof"]["state"], "target_mismatch");
    assert!(!mismatch.to_string().contains("different/private-name"));
    assert!(mismatch["proof"].get("head").is_none());

    let mut open = state();
    open["review"]["approvals"] = json!(0);
    open["review"]["open_threads"] = json!(2);
    open["ci"]["passed"] = json!(false);
    open["merged"] = Value::Null;
    f.read(open).await;
    let blocked = f.desk().await;
    assert_eq!(blocked["proof"]["state"], "blocked");
    assert_eq!(
        blocked["proof"]["blockers"],
        json!(["ci_run", "approvals", "open_threads", "merge_pending"])
    );
    let mut deployed = state();
    deployed["deployment"] =
        json!({"environment":"preview","revision":"e".repeat(40),"healthy":false});
    f.read(deployed.clone()).await;
    assert_eq!(
        f.desk().await["proof"]["blockers"],
        json!(["deployment_unhealthy"])
    );
    deployed["deployment"]["healthy"] = json!(true);
    let id = f.read(deployed).await;
    let passed = f.desk().await;
    assert_eq!(passed["proof"]["state"], "verified");
    assert_eq!(passed["proof"]["attempt_id"], json!(id));
    assert_eq!(passed["proof"]["cited"], false);
    let lease = f.store.claim_live().await.unwrap().unwrap();
    f.store
        .propose_outcome(&lease, "Merged and healthy", &[id])
        .await
        .unwrap();
    assert_eq!(f.desk().await["proof"]["cited"], true);
    sqlx::query("UPDATE development_delivery SET approved_at=clock_timestamp()-interval '7 minutes' WHERE task_id=$1")
        .bind(f.task).execute(&pool).await.unwrap();
    sqlx::query("UPDATE attempts SET started_at=started_at-interval '6 minutes' WHERE seat_id=$1")
        .bind(f.seat)
        .execute(&pool)
        .await
        .unwrap();
    let stale = f.desk().await;
    assert_eq!(stale["proof"]["state"], "expired");
    assert!(stale["proof"].get("head").is_none());
    f.store
        .revoke(&f.admin, Revocable::Connection, f.connection)
        .await
        .unwrap();
    let revoked = f.desk().await;
    assert_eq!(revoked["proof"], json!({"state":"read_denied"}));
    assert_eq!(revoked["targets"], json!([]));
}

#[sqlx::test(migrations = "./migrations")]
#[ignore = "requires a disposable Postgres cluster"]
async fn engineering_views_require_source_access_and_hide_admin_controls(pool: sqlx::PgPool) {
    let f = Fixture::new(pool.clone()).await;
    let binding = f.bind(policy(f.connection), None).await;
    let employee = f.store.add_employee(&f.admin, "Avery").await.unwrap().id;
    let token = f.store.employee_session(&f.admin, employee).await.unwrap();
    let viewer = f.store.authenticate(&token).await.unwrap();
    f.store
        .add_membership(&f.admin, employee, f.team, "member")
        .await
        .unwrap();
    assert!(
        !f.store
            .detail(&viewer, f.task)
            .await
            .unwrap()
            .has_engineering
    );
    assert!(matches!(
        f.store.engineering_desk(&viewer, f.task).await,
        Err(Error::NotFound)
    ));
    f.store
        .add_membership(&f.admin, employee, f.team, "reviewer")
        .await
        .unwrap();
    assert!(
        f.store
            .detail(&viewer, f.task)
            .await
            .unwrap()
            .has_engineering
    );
    let view = f.store.engineering_desk(&viewer, f.task).await.unwrap();
    assert_eq!(view["admin"], false);
    assert_eq!(view["delivery"]["binding_id"], json!(binding.binding_id));
    for field in [
        "targets",
        "hosts",
        "previous",
        "can_assign",
        "can_bind",
        "policy_revision",
    ] {
        assert!(view.get(field).is_none(), "{field}");
    }
    let replace = || BindDelivery {
        revision: 1,
        previous: Some(binding.binding_id),
        policy: policy(f.connection),
    };
    assert!(matches!(
        f.store.bind_delivery(&viewer, f.task, replace()).await,
        Err(Error::Denied)
    ));
    // Pinned source was removed upstream, leaving only the historical dependency.
    sqlx::query("INSERT INTO task_knowledge_dependencies(task_id,citation_id,principal_id,collection_id,
        revision,digest,binding,generation) SELECT $1,gen_random_uuid(),principal_id,gen_random_uuid(),
        1,repeat('a',64),gen_random_uuid(),1 FROM seats WHERE id=$2")
        .bind(f.task).bind(f.seat).execute(&pool).await.unwrap();
    for who in [&f.admin, &viewer] {
        assert!(!f.store.detail(who, f.task).await.unwrap().has_engineering);
        assert!(matches!(
            f.store.engineering_desk(who, f.task).await,
            Err(Error::NotFound)
        ));
        assert!(matches!(
            f.store.delivery(who, f.task).await,
            Err(Error::NotFound)
        ));
        assert!(matches!(
            f.store.workspace_proof(who, f.task).await,
            Err(Error::NotFound)
        ));
    }
    assert!(matches!(
        f.store.bind_delivery(&f.admin, f.task, replace()).await,
        Err(Error::Denied)
    ));
}
