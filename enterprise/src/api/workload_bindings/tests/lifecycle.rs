use super::*;
mod dispatch;
use crate::workload::{Broker, Challenge, Target, Trust};
use ed25519_dalek::{Signer, SigningKey};

struct Enrollment {
    id: Uuid,
    digest: String,
    target: Target,
    trust: Trust,
    key: SigningKey,
}

fn uuid(value: &Value) -> Uuid {
    serde_json::from_value(value.clone()).unwrap()
}

impl Fixture {
    fn broker(&self) -> Broker<'_> {
        Broker { site: &self.site }
    }

    async fn reviewed(&self, request: Value, account: Uuid) -> Enrollment {
        let plan = self
            .call(&self.token, "", Some(request), StatusCode::CREATED)
            .await;
        self.call(
            &self.token,
            &action(&plan, "review"),
            Some(confirmation(&plan)),
            StatusCode::OK,
        )
        .await;
        let row = &plan["registration"];
        let who = &row["authority"];
        let identity = &row["identity"];
        let key = SigningKey::from_bytes(&[0x32; 32]);
        Enrollment {
            id: uuid(&plan["id"]),
            digest: plan["digest"].as_str().unwrap().to_owned(),
            target: Target {
                seat: uuid(&who["seat_id"]),
                principal: uuid(&who["principal_id"]),
                connection: uuid(&who["grant"]["connection"]),
                resource: who["grant"]["resource"].as_str().unwrap().to_owned(),
                capability: CAPABILITY.to_owned(),
            },
            trust: Trust {
                tenant: uuid(&identity["tenant_id"]),
                client: uuid(&identity["client_id"]),
                account,
                issuer: identity["issuer"].as_str().unwrap().to_owned(),
                verifier: key.verifying_key(),
            },
            key,
        }
    }

    async fn enrolled(&self) -> Enrollment {
        let row = self.reviewed(self.request.clone(), Uuid::new_v4()).await;
        assert_eq!(
            self.broker()
                .enroll(row.id, &row.digest, 0, &row.trust)
                .await
                .unwrap(),
            1
        );
        row
    }

    async fn withdraw_review(&self, registration: &Enrollment) {
        self.call(
            &self.token,
            &format!("/{}/withdraw", registration.id),
            Some(json!({"digest":registration.digest})),
            StatusCode::NO_CONTENT,
        )
        .await;
    }
}

impl Enrollment {
    fn confirm(&self, claim: Challenge) -> impl Future<Output = Option<ed25519_dalek::Signature>> {
        std::future::ready(Some(self.key.sign(&claim.message())))
    }

    async fn permit(&self, f: &Fixture) -> crate::workload::Permit {
        f.broker()
            .issue(
                self.id,
                1,
                Uuid::new_v4(),
                self.target.clone(),
                &self.trust,
                |claim| self.confirm(claim),
            )
            .await
            .unwrap()
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn broker_checks_scope_signed_reply_rotation_and_exact_one_time_use(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut e = f.enrolled().await;
    let broker = f.broker();
    let first = Uuid::new_v4();
    let permit = broker
        .issue(e.id, 1, first, e.target.clone(), &e.trust, |c| e.confirm(c))
        .await
        .unwrap();
    broker.consume(permit, &e.target).await.unwrap();
    assert!(
        broker
            .issue(e.id, 1, first, e.target.clone(), &e.trust, |_| async {
                panic!("repeated exchange")
            })
            .await
            .is_err()
    );
    for changed in [
        "issuer",
        "audience",
        "scope",
        "subject",
        "resource",
        "application_role",
        "tenant_id",
        "client_id",
    ] {
        let bad = broker
            .issue(
                e.id,
                1,
                Uuid::new_v4(),
                e.target.clone(),
                &e.trust,
                |mut c| {
                    c.identity[changed] = json!("changed");
                    e.confirm(c)
                },
            )
            .await;
        assert!(bad.is_err(), "{changed}");
    }
    let mut other = e.target.clone();
    other.resource.push_str("-other");
    assert!(broker.consume(e.permit(&f).await, &other).await.is_err());
    let old = e.permit(&f).await;
    e.key = SigningKey::from_bytes(&[0x33; 32]);
    e.trust.verifier = e.key.verifying_key();
    assert_eq!(
        broker.enroll(e.id, &e.digest, 1, &e.trust).await.unwrap(),
        2
    );
    assert!(broker.consume(old, &e.target).await.is_err());
    assert!(broker.enroll(e.id, &e.digest, 1, &e.trust).await.is_err());
    let new = broker
        .issue(e.id, 2, Uuid::new_v4(), e.target.clone(), &e.trust, |c| {
            e.confirm(c)
        })
        .await
        .unwrap();
    broker.consume(new, &e.target).await.unwrap();
    let view = f.call(&f.token, "", None, StatusCode::OK).await;
    assert_eq!(view["lifecycle"]["generation"], 2);
    let used:i64=sqlx::query_scalar("SELECT count(*) FROM history WHERE actor_id=$1 AND event='identity.workload_used' AND detail->>'seat_id'=$2")
      .bind(e.target.principal).bind(e.target.seat.to_string()).fetch_one(&f.pool).await.unwrap();
    assert_eq!(used, 2);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn withdrawal_while_issuing_holds_late_confirmation_and_requires_fresh_enrollment(
    pool: PgPool,
) {
    let f = Fixture::new(pool).await;
    let e = f.enrolled().await;
    let broker = f.broker();
    let request = Uuid::new_v4();
    let pending = broker.issue(e.id, 1, request, e.target.clone(), &e.trust, |c| async {
        f.withdraw_review(&e).await;
        e.confirm(c).await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(6), pending)
            .await
            .unwrap()
            .is_err()
    );
    let state: (String, bool, bool) = sqlx::query_as(
        "SELECT state, retired_at IS NOT NULL,confirmed_withdrawal_at IS NULL
        FROM oe_workload_issuance i JOIN oe_workload_enrollments e USING(registration_id,generation)
        WHERE i.id=$1",
    )
    .bind(request)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(state, ("withheld".to_owned(), true, true));
    let pending = broker.outstanding(e.id).await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, request);
    let claim = &pending[0];
    let wrong = SigningKey::from_bytes(&[0x34; 32]);
    let receipt = wrong.sign(&claim.withdrawal_message());
    assert!(
        broker
            .confirm_withdrawal(claim, &wrong.verifying_key(), &receipt)
            .await
            .is_err()
    );
    assert_eq!(broker.outstanding(e.id).await.unwrap().len(), 1);
    let ack = e.key.sign(&claim.withdrawal_message());
    broker
        .confirm_withdrawal(claim, &e.trust.verifier, &ack)
        .await
        .unwrap();
    assert!(broker.outstanding(e.id).await.unwrap().is_empty());
    assert!(
        broker
            .confirm_withdrawal(claim, &e.trust.verifier, &ack)
            .await
            .is_err()
    );
    let replacement = f.reviewed(f.request.clone(), e.trust.account).await;
    assert_ne!(replacement.id, e.id);
    assert!(
        broker
            .issue(
                replacement.id,
                1,
                Uuid::new_v4(),
                replacement.target.clone(),
                &replacement.trust,
                |_| async { panic!("a reviewed replacement is not enrolled") }
            )
            .await
            .is_err()
    );
    broker
        .enroll(replacement.id, &replacement.digest, 0, &replacement.trust)
        .await
        .unwrap();
    broker
        .consume(replacement.permit(&f).await, &replacement.target)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_shared_provider_account_does_not_merge_target_grants_or_attribution(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let a = f.enrolled().await;
    let (team_id, role, digest, primary): (Uuid, String, String, Uuid) =
        sqlx::query_as("SELECT team_id,role,role_digest,primary_model FROM seats WHERE id=$1")
            .bind(f.seat)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    let binding = f
        .site
        .core
        .allow_binding(
            &f.admin,
            team_id,
            Grant {
                connection: f.connection,
                capability: CAPABILITY.into(),
                resource: format!("{}/19:accounts@thread.tacv2", Uuid::new_v4()),
                include_children: false,
                require_review: true,
                expires_at: None,
                arguments: Default::default(),
            },
        )
        .await
        .unwrap();
    let other = f
        .site
        .core
        .deploy(
            &f.admin,
            Deploy {
                team_id,
                role,
                digest,
                primary,
                name: "Accounts reviewer".into(),
                mode: Mode::Supervised,
                fallback: None,
                bindings: [binding].into(),
                company_requests: false,
            },
        )
        .await
        .unwrap();
    let mut request = f.request.clone();
    request["seat_id"] = json!(other);
    request["binding_id"] = json!(binding);
    request["client_id"] = json!(Uuid::new_v4());
    let b = f.reviewed(request, a.trust.account).await;
    let broker = f.broker();
    broker.enroll(b.id, &b.digest, 0, &b.trust).await.unwrap();
    assert_ne!(a.target.principal, b.target.principal);
    for target in [
        b.target.clone(),
        Target {
            principal: b.target.principal,
            ..a.target.clone()
        },
        Target {
            resource: b.target.resource.clone(),
            ..a.target.clone()
        },
        Target {
            capability: "chat.channel.post".into(),
            ..a.target.clone()
        },
    ] {
        assert!(
            broker
                .issue(a.id, 1, Uuid::new_v4(), target, &a.trust, |_| async {
                    panic!("unapproved target reached the issuer")
                })
                .await
                .is_err()
        );
    }
    let pa = a.permit(&f).await;
    let pb = b.permit(&f).await;
    broker.consume(pa, &a.target).await.unwrap();
    f.site
        .core
        .revoke(
            &f.admin,
            openemployee_store::Revocable::Binding,
            uuid(&f.request["binding_id"]),
        )
        .await
        .unwrap();
    assert!(
        broker
            .issue(
                a.id,
                1,
                Uuid::new_v4(),
                a.target.clone(),
                &a.trust,
                |_| async { panic!("withdrawn grant reached the issuer") }
            )
            .await
            .is_err()
    );
    broker.consume(pb, &b.target).await.unwrap();
    let ledger: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT actor_id,detail FROM history WHERE event='identity.workload_used' ORDER BY seq",
    )
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(ledger.len(), 2);
    for ((actor, details), worker) in ledger.iter().zip([a, b]) {
        assert_eq!(*actor, worker.target.principal);
        assert_eq!(details["seat_id"], json!(worker.target.seat));
        assert_eq!(details["account_id"], json!(worker.trust.account));
        assert!(details.get("identity").is_none() && details.get("signature").is_none());
        assert!(!details.to_string().contains(&worker.target.resource));
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn signed_cutoff_during_exchange_refuses_new_use_until_a_fresh_review(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let e = f.enrolled().await;
    let old = e.permit(&f).await;
    let broker = f.broker();
    let (signing, _) = signer();
    let mut cutoff = f.term.clone();
    cutoff.revision += 1;
    cutoff.valid_until = Utc::now() - chrono::Duration::seconds(1);
    let late=broker.issue(e.id,1,Uuid::new_v4(),e.target.clone(),&e.trust,|claim|async {
        // Use the same synthetic expired interval as the workstation lapse tests.
        sqlx::query("INSERT INTO oe_entitlements(organization_id,license_id,revision,token) VALUES($1,$2,$3,$4)")
            .bind(cutoff.organization_id).bind(cutoff.license_id).bind(i64::from(cutoff.revision))
            .bind(issue(&signing,&cutoff)).execute(&f.pool).await.unwrap();
        e.confirm(claim).await
    }).await;
    assert!(late.is_err());
    assert!(broker.consume(old, &e.target).await.is_err());
    assert!(matches!(
        broker
            .issue(
                e.id,
                1,
                Uuid::new_v4(),
                e.target.clone(),
                &e.trust,
                |_| async { panic!("paid exchange attempted after cutoff") }
            )
            .await,
        Err(StatusCode::PAYMENT_REQUIRED)
    ));
    assert!(matches!(
        broker.enroll(e.id, &e.digest, 1, &e.trust).await,
        Err(StatusCode::PAYMENT_REQUIRED)
    ));
    f.withdraw_review(&e).await;
    let mut renewal = f.term.clone();
    renewal.revision += 2;
    f.site
        .licenses
        .import(&issue(&signing, &renewal))
        .await
        .unwrap();
    assert!(
        broker
            .issue(
                e.id,
                1,
                Uuid::new_v4(),
                e.target.clone(),
                &e.trust,
                |_| async { panic!("renewal revived a withdrawn generation") }
            )
            .await
            .is_err()
    );
    let renewed = f.enrolled().await;
    assert_ne!(renewed.id, e.id);
    broker
        .consume(renewed.permit(&f).await, &renewed.target)
        .await
        .unwrap();
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM history WHERE event='identity.workload_used' AND detail->>'id'=$1",
    )
    .bind(e.id.to_string())
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(events, 0);
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn expired_or_unavailable_issuer_proofs_cannot_fall_back_to_static_access(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let e = f.enrolled().await;
    let broker = f.broker();
    assert!(
        broker
            .issue(
                e.id,
                1,
                Uuid::new_v4(),
                e.target.clone(),
                &e.trust,
                |_| async { None }
            )
            .await
            .is_err()
    );
    let pending = e.permit(&f).await;
    sqlx::query(
        "UPDATE oe_workload_issuance SET requested_at=clock_timestamp()-interval '2 minutes',
        valid_until=clock_timestamp()-interval '1 second' WHERE state='issued'",
    )
    .execute(&f.pool)
    .await
    .unwrap();
    assert!(broker.consume(pending, &e.target).await.is_err());
    let active = e.permit(&f).await;
    sqlx::query("UPDATE connections SET secret='unusable-fixture'::bytea WHERE id=$1")
        .bind(f.connection)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(broker.consume(active, &e.target).await.is_err());
    assert!(
        broker
            .issue(
                e.id,
                1,
                Uuid::new_v4(),
                e.target.clone(),
                &e.trust,
                |_| async { panic!("a connection with a static credential must not be used") }
            )
            .await
            .is_err()
    );
    let stopped: bool = sqlx::query_scalar(
        "SELECT bool_and(state='withheld') AND count(*)=3 FROM oe_workload_issuance",
    )
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(stopped);
    assert_eq!(f.status().await, "stale");
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn interrupted_issue_survives_restart_and_only_the_original_trust_can_confirm(pool: PgPool) {
    let f = Fixture::new(pool).await;
    let mut e = f.enrolled().await;
    let attempt = Uuid::new_v4();
    {
        let (started, received) = tokio::sync::oneshot::channel();
        let broker = f.broker();
        let issue = broker.issue(e.id, 1, attempt, e.target.clone(), &e.trust, |challenge| {
            assert_eq!(challenge.request, attempt);
            started.send(()).unwrap();
            std::future::pending()
        });
        tokio::select! {
            _ = issue => panic!("the issuer has not replied"),
            signal = received => signal.unwrap(),
        }
        // Drop the interrupted future. A new broker must use only journaled state.
    }
    install(&f.pool).await.unwrap();
    let restarted = Official {
        core: Store::from_pool(f.pool.clone()).await.unwrap(),
        licenses: f.site.licenses.clone(),
    };
    let after = Broker { site: &restarted };
    assert!(
        after
            .issue(e.id, 1, attempt, e.target.clone(), &e.trust, |_| async {
                panic!("an uncertain issue was repeated after recovery")
            })
            .await
            .is_err()
    );
    let new = SigningKey::from_bytes(&[0x37; 32]);
    e.trust.verifier = new.verifying_key();
    after.enroll(e.id, &e.digest, 1, &e.trust).await.unwrap();
    e.trust.verifier = e.key.verifying_key();
    assert!(after.enroll(e.id, &e.digest, 2, &e.trust).await.is_err());
    let outstanding = after.outstanding(e.id).await.unwrap();
    assert_eq!(outstanding.len(), 1);
    let row = &outstanding[0];
    assert_eq!((row.generation, row.id), (1, attempt));
    let msg = row.withdrawal_message();
    assert!(
        after
            .confirm_withdrawal(row, &new.verifying_key(), &new.sign(&msg))
            .await
            .is_err()
    );
    after
        .confirm_withdrawal(row, &e.key.verifying_key(), &e.key.sign(&msg))
        .await
        .unwrap();
    e.trust.verifier = new.verifying_key();
    let fresh = after
        .issue(
            e.id,
            2,
            Uuid::new_v4(),
            e.target.clone(),
            &e.trust,
            |claim| async move { Some(new.sign(&claim.message())) },
        )
        .await
        .unwrap();
    after.consume(fresh, &e.target).await.unwrap();
    let events: Vec<String> =
        sqlx::query_scalar("SELECT event FROM history WHERE detail->>'request_id'=$1 ORDER BY seq")
            .bind(attempt.to_string())
            .fetch_all(&f.pool)
            .await
            .unwrap();
    assert_eq!(
        events,
        [
            "identity.workload_requested",
            "identity.workload_withdrawal_confirmed"
        ]
    );
}
