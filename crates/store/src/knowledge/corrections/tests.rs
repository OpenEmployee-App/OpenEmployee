use super::*;
use crate::{
    Deploy, RegisterModel,
    handbook::{Change, Entry, Update},
};
use openemployee_domain::Mode;

mod independent;
mod repeats;
mod upgrade;

// Move the fixture grant past its deadline at the journal boundary. This
// avoids a sleep whose outcome would depend on the speed of the CI runner.
async fn expire_worker_during_publication(pool: &sqlx::PgPool) {
    sqlx::raw_sql(
        "CREATE FUNCTION end_reader_grant() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
           UPDATE knowledge_members m SET expires_at=clock_timestamp()
            FROM seats s WHERE s.id=(NEW.detail->>'seat')::uuid
              AND m.principal_id=s.principal_id;
           IF NOT FOUND THEN RAISE EXCEPTION 'missing fixture reader'; END IF;
           RETURN NEW;
         END $$;
         CREATE TRIGGER end_reader AFTER INSERT ON history FOR EACH ROW
            WHEN (NEW.event='knowledge.correction_published')
            EXECUTE FUNCTION end_reader_grant();",
    )
    .execute(pool)
    .await
    .unwrap();
}

struct Fixture {
    store: Store,
    admin: Human,
    operator: Human,
    team: Uuid,
    seat: Uuid,
    agent: Uuid,
    collection: Uuid,
}

impl Fixture {
    async fn new(pool: sqlx::PgPool, mode: Mode) -> Self {
        let store = Store::from_pool(pool).await.unwrap();
        Self::seed(store, mode).await
    }

    async fn seed(store: Store, mode: Mode) -> Self {
        let data = store.seed_fixture().await.unwrap();
        let admin = store.authenticate(&data.admin_token).await.unwrap();
        let operator = store.add_employee(&admin, "Supervisor").await.unwrap();
        let operator = store
            .authenticate(&store.employee_session(&admin, operator.id).await.unwrap())
            .await
            .unwrap();
        let team = store.add_team(&admin, "Customer care").await.unwrap().id;
        store
            .add_membership(&admin, operator.id(), team, "owner")
            .await
            .unwrap();
        let role = store.directory(&admin).await.unwrap().remove(0);
        let model=store.register_model(&admin,RegisterModel{profile:serde_json::from_value(json!({
            "model":"fixture","label":"Local","endpoint":"http://127.0.0.1:8191/","data":{"scope":"all_authorized"},
            "max_call_micros":0
        })).unwrap(),credential:None},None).await.unwrap().id;
        if mode == Mode::Autonomous {
            let run = store
                .prepare_model_replay(&admin, model, &role.role, &role.role_digest)
                .await
                .unwrap();
            let suite = json!({"test":"local"});
            let evidence = json!({"passed":true,"suite_sha256":hash(&suite).unwrap()});
            store
                .finish_model_replay(&admin, &run, suite, evidence)
                .await
                .unwrap();
        }
        let seat = store
            .deploy(
                &admin,
                Deploy {
                    team_id: team,
                    role: role.role,
                    digest: role.role_digest,
                    name: "Shift lead".into(),
                    mode,
                    primary: model,
                    fallback: None,
                    bindings: Default::default(),
                    company_requests: false,
                },
            )
            .await
            .unwrap();
        let agent = sqlx::query_scalar("SELECT principal_id FROM seats WHERE id=$1")
            .bind(seat)
            .fetch_one(store.postgres())
            .await
            .unwrap();
        let collection = store
            .create_collection(&admin, Uuid::new_v4(), "Desk manual")
            .await
            .unwrap();
        for (i, id) in [agent, operator.id()].into_iter().enumerate() {
            store
                .set_collection_grant(&admin, collection, i as i64 + 1, id, Some(read(id)))
                .await
                .unwrap();
        }
        Self {
            store,
            admin,
            operator,
            team,
            seat,
            agent,
            collection,
        }
    }
    async fn publish(&self, document: KnowledgeDocument, expected: i64) -> Uuid {
        let p = self
            .store
            .publish_knowledge(&self.admin, self.collection, expected, document)
            .await
            .unwrap();
        sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1 AND revision=$2 ORDER BY ordinal DESC LIMIT 1")
            .bind(p.object_id).bind(p.revision).fetch_one(self.store.postgres()).await.unwrap()
    }
    async fn handbook(&self, evidence: Uuid, guidance: &str, revision: i64) {
        self.handbook_by(&self.operator, evidence, guidance, revision)
            .await;
    }
    async fn handbook_by(&self, editor: &Human, evidence: Uuid, guidance: &str, revision: i64) {
        let change = Change::Edit {
            entries: vec![Entry {
                section: Section::Term,
                title: "Dispatch desk".into(),
                guidance: guidance.into(),
            }],
            citations: [evidence].into(),
        };
        self.store
            .update_handbook(
                editor,
                self.seat,
                Update {
                    expected_revision: revision,
                    change,
                    confirm_responsibilities: false,
                },
            )
            .await
            .unwrap();
    }
}

fn read(principal_id: Uuid) -> CollectionGrant {
    CollectionGrant {
        principal_id,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    }
}

fn document(external: &str, text: &str, authority: KnowledgeUse) -> KnowledgeDocument {
    KnowledgeDocument {
        external_id: external.into(),
        source_revision: "v1".into(),
        title: external.into(),
        url: None,
        authority,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "Dispatch desk".into(),
            text: text.into(),
        }],
    }
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn ownership_handoff_retires_sponsored_rules_and_requires_new_reviews(pool: sqlx::PgPool) {
    use crate::collection_ownership::Request;
    let f = Fixture::new(pool.clone(), Mode::Autonomous).await;
    let s = &f.store;
    let c = f.collection;
    let recipient = f.operator.id();
    sqlx::query("UPDATE sessions SET proof_kind='oidc' WHERE principal_id=$1")
        .bind(recipient)
        .execute(&pool)
        .await
        .unwrap();
    s.set_collection_grant(
        &f.admin,
        c,
        3,
        recipient,
        Some(CollectionGrant {
            can_publish: true,
            ..read(recipient)
        }),
    )
    .await
    .unwrap();
    let prior = f
        .publish(document("Previous", "Pine Street", KnowledgeUse::Record), 0)
        .await;
    let evidence = f
        .publish(document("Current", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document("Guide", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    let current = s.resolve_knowledge_hit(&f.admin, evidence).await.unwrap();
    let old = s.resolve_knowledge_hit(&f.admin, prior).await.unwrap();
    let choice = precedence::Attestation {
        id: Uuid::new_v4(),
        generation: 4,
        governing: (&current).into(),
        alternative: (&old).into(),
    };
    let generation = s.attest_precedence(&f.admin, c, choice).await.unwrap();
    f.handbook(evidence, "Oak Street", 0).await;
    let proposal = Proposal {
        id: Uuid::new_v4(),
        target,
        handbook_revision: 1,
        entry: 0,
        evidence,
        before: "Cedar Street".into(),
        after: "Oak Street".into(),
    };
    let suggestion = proposal.id;
    s.propose_correction(&f.operator, c, f.seat, proposal)
        .await
        .unwrap();
    let rule = TermRule {
        max_publications: None,
        id: Uuid::new_v4(),
        target,
        evidence,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    let preview = s
        .preview_term_rule(&f.admin, c, f.seat, rule.clone())
        .await
        .unwrap();
    let authorization = Authorize {
        rule,
        digest: preview["digest"].as_str().unwrap().into(),
    };
    let rule_id = s
        .authorize_term_rule(&f.admin, c, f.seat, authorization)
        .await
        .unwrap();
    let data = s
        .collection_directory(&f.admin, c, Some("Supervisor"), None)
        .await
        .unwrap();
    let selection = data["items"][0]["selection"].as_str().unwrap().to_owned();
    let id = Uuid::new_v4();
    s.change_collection_ownership(
        &f.admin,
        c,
        Request::Offer {
            id,
            generation,
            recipient,
            selection,
        },
    )
    .await
    .unwrap();
    s.change_collection_ownership(&f.operator, c, Request::Accept { id, generation })
        .await
        .unwrap();
    let history = s.precedence_history(&f.operator, c, None).await.unwrap();
    assert_eq!(history[0].end_reason.as_deref(), Some("owner_changed"));
    assert!(
        s.resolve_knowledge_hit(&f.operator, evidence)
            .await
            .unwrap()
            .precedence
            .is_none()
    );
    assert!(
        s.review_correction(&f.operator, c, f.seat, suggestion)
            .await
            .is_err()
    );
    let stale:bool=sqlx::query_scalar("SELECT d.expires_at<=clock_timestamp() AND d.state='pending'
        AND r.ended_at IS NOT NULL AND r.outcome='revoked' FROM knowledge_corrections d,knowledge_term_rules r
        WHERE d.id=$1 AND r.id=$2")
        .bind(suggestion).bind(rule_id).fetch_one(&pool).await.unwrap();
    assert!(stale);
    assert_eq!(
        s.resolve_knowledge_hit(&f.operator, target)
            .await
            .unwrap()
            .excerpt,
        "Cedar Street"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn exact_review_preserves_unedited_bytes_and_does_not_grant_the_author_publication(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, Mode::Supervised).await;
    let s = &f.store;
    let coll = f.collection;
    let old = format!(
        "  {}Contact Cedar Street before shipping.  ",
        "filler ".repeat(490)
    );
    let mut doc = document("Manual", &old, KnowledgeUse::Procedure);
    doc.records.insert(
        0,
        KnowledgeRecord {
            locator: "Dispatch desk".into(),
            text: "Cedar Street is on a different page.\n".into(),
        },
    );
    let target = f.publish(doc, 0).await;
    let evidence = f
        .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let id = Uuid::new_v4();
    let request = || Proposal {
        id,
        target,
        handbook_revision: 1,
        entry: 0,
        evidence,
        before: "Cedar Street".into(),
        after: "Oak Street".into(),
    };
    assert!(
        s.propose_correction(&f.operator, coll, f.seat, request())
            .await
            .is_err()
    );
    f.handbook(evidence, "Call Oak Street first.", 0).await;
    for invalid in [
        Proposal {
            after: "Unsupported".into(),
            ..request()
        },
        Proposal {
            before: "filler".into(),
            ..request()
        },
        Proposal {
            entry: 4,
            ..request()
        },
        Proposal {
            evidence: target,
            ..request()
        },
    ] {
        assert!(
            s.propose_correction(&f.operator, coll, f.seat, invalid)
                .await
                .is_err()
        );
    }
    for _ in 0..2 {
        s.propose_correction(&f.operator, coll, f.seat, request())
            .await
            .unwrap();
    }
    let row = s
        .review_correction(&f.admin, coll, f.seat, id)
        .await
        .unwrap();
    assert_eq!(row["review"]["previous"], old);
    assert_eq!(
        row["review"]["proposed"],
        old.replace("Cedar Street", "Oak Street")
    );
    let approve = || Decision {
        digest: row["digest"].as_str().unwrap().into(),
        publish: true,
    };
    assert!(
        s.decide_correction(&f.operator, coll, f.seat, id, approve())
            .await
            .is_err()
    );
    assert!(
        s.decide_correction(
            &f.admin,
            coll,
            f.seat,
            id,
            Decision {
                digest: "changed".into(),
                publish: true
            }
        )
        .await
        .is_err()
    );
    expire_worker_during_publication(s.postgres()).await;
    let late = s
        .decide_correction(&f.admin, coll, f.seat, id, approve())
        .await;
    assert!(
        matches!(late, Err(Error::Denied | Error::Conflict(_))),
        "{late:?}"
    );
    assert!(s.resolve_knowledge_hit(&f.admin, target).await.is_ok());
    sqlx::query("DROP TRIGGER end_reader ON history")
        .execute(s.postgres())
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        s.decide_correction(&f.admin, coll, f.seat, id, approve()),
        s.decide_correction(&f.admin, coll, f.seat, id, approve())
    );
    let result = a.unwrap();
    assert_eq!(result, b.unwrap());
    assert_eq!(result["publication"]["revision"], 2);
    assert!(s.resolve_knowledge_hit(&f.admin, target).await.is_err());
    let records: Value = sqlx::query_scalar(
        "SELECT document->'records' FROM knowledge_editable_text WHERE revision=2",
    )
    .fetch_one(s.postgres())
    .await
    .unwrap();
    assert_eq!(records[0]["text"], "Cedar Street is on a different page.\n");
    assert_eq!(
        records[1]["text"],
        old.replace("Cedar Street", "Oak Street")
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn document_races_replacement_memberships_and_role_changes_invalidate_pending_edits(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, Mode::Supervised).await;
    let s = &f.store;
    let c = f.collection;
    let evidence = f
        .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document("Local", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    f.handbook(evidence, "Oak Street", 0).await;
    let req = || Proposal {
        id: Uuid::new_v4(),
        target,
        evidence,
        handbook_revision: 1,
        entry: 0,
        before: "Cedar Street".into(),
        after: "Oak Street".into(),
    };
    let first = req();
    let id = first.id;
    s.propose_correction(&f.operator, c, f.seat, first)
        .await
        .unwrap();
    let draft = s.review_correction(&f.admin, c, f.seat, id).await.unwrap();
    let approve = || Decision {
        digest: draft["digest"].as_str().unwrap().to_owned(),
        publish: true,
    };
    s.add_membership(&f.admin, f.operator.id(), f.team, "member")
        .await
        .unwrap();
    assert!(
        s.decide_correction(&f.admin, c, f.seat, id, approve())
            .await
            .is_err()
    );
    s.add_membership(&f.admin, f.operator.id(), f.team, "owner")
        .await
        .unwrap();
    // A replacement appointment cannot revive the former owner's proposal.
    assert!(s.review_correction(&f.admin, c, f.seat, id).await.is_err());
    assert!(
        s.decide_correction(&f.admin, c, f.seat, id, approve())
            .await
            .is_err()
    );
    let state = s
        .correction_desk(&f.admin, c, f.seat, None, None)
        .await
        .unwrap();
    assert_eq!(state["items"][0]["state"], "resubmit");
    assert_eq!(state["items"][0]["target"], json!(target));
    let replacement = req();
    let id = replacement.id;
    s.propose_correction(&f.operator, c, f.seat, replacement)
        .await
        .unwrap();
    let draft = s.review_correction(&f.admin, c, f.seat, id).await.unwrap();
    let approve = || Decision {
        digest: draft["digest"].as_str().unwrap().to_owned(),
        publish: true,
    };
    let mut concurrent = document("Local", "New publisher revision", KnowledgeUse::Reference);
    concurrent.source_revision = "v2".into();
    let new_target = f.publish(concurrent, 1).await;
    assert!(
        s.decide_correction(&f.admin, c, f.seat, id, approve())
            .await
            .is_err()
    );
    let next = Proposal {
        target: new_target,
        before: "New publisher revision".into(),
        ..req()
    };
    let second = next.id;
    s.propose_correction(&f.operator, c, f.seat, next)
        .await
        .unwrap();
    s.set_collection_grant(&f.admin, c, 3, f.agent, None)
        .await
        .unwrap();
    assert!(
        s.review_correction(&f.admin, c, f.seat, second)
            .await
            .is_err()
    );
    s.set_collection_grant(&f.admin, c, 4, f.agent, Some(read(f.agent)))
        .await
        .unwrap();
    assert!(
        s.review_correction(&f.admin, c, f.seat, second)
            .await
            .is_err()
    );
    assert!(
        s.propose_correction(
            &f.operator,
            c,
            f.seat,
            Proposal {
                target: new_target,
                before: "New publisher revision".into(),
                ..req()
            }
        )
        .await
        .is_err()
    );
    assert_eq!(
        s.resolve_knowledge_hit(&f.admin, new_target)
            .await
            .unwrap()
            .excerpt,
        "New publisher revision"
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn corrections_cannot_republish_superseded_terms_or_retire_pairs_automatically(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, Mode::Autonomous).await;
    let s = &f.store;
    let c = f.collection;
    let prior = f
        .publish(
            document("Old directory", "Oak Street", KnowledgeUse::Record),
            0,
        )
        .await;
    let current = f
        .publish(
            document("New directory", "Pine Street", KnowledgeUse::Record),
            0,
        )
        .await;
    let target = f
        .publish(
            document("Guide", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    let admin = &f.admin;
    let confirm = |first, second| async move {
        let a = s.resolve_knowledge_hit(admin, first).await.unwrap();
        let b = s.resolve_knowledge_hit(admin, second).await.unwrap();
        s.attest_precedence(
            admin,
            c,
            precedence::Attestation {
                id: Uuid::new_v4(),
                generation: a.generation,
                governing: (&a).into(),
                alternative: (&b).into(),
            },
        )
        .await
        .unwrap()
    };
    confirm(current, prior).await;
    let rule = |evidence| TermRule {
        max_publications: None,
        id: Uuid::new_v4(),
        target,
        evidence,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    assert!(matches!(
        s.preview_term_rule(&f.admin, c, f.seat, rule(prior)).await,
        Err(Error::Conflict(
            "use the governing source for this correction"
        ))
    ));
    f.handbook(prior, "Oak Street", 0).await;
    let proposal = Proposal {
        id: Uuid::new_v4(),
        target,
        handbook_revision: 1,
        entry: 0,
        evidence: prior,
        before: "Cedar Street".into(),
        after: "Oak Street".into(),
    };
    assert!(matches!(
        s.propose_correction(&f.operator, c, f.seat, proposal).await,
        Err(Error::Conflict(
            "use the governing source for this correction"
        ))
    ));
    s.preview_term_rule(&f.admin, c, f.seat, rule(current))
        .await
        .unwrap();
    let other = f
        .publish(
            document("Old guide", "Ash Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    confirm(target, other).await;
    assert!(matches!(
        s.preview_term_rule(&f.admin, c, f.seat, rule(current))
            .await,
        Err(Error::Conflict("review the paired reference manually"))
    ));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn term_refresh_requires_exact_prior_company_authority_and_a_new_human_approval(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, Mode::Autonomous).await;
    let s = &f.store;
    let c = f.collection;
    let source = f
        .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document("Reference", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    let rule = TermRule {
        max_publications: None,
        id: Uuid::new_v4(),
        target,
        evidence: source,
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    assert!(
        s.preview_term_rule(&f.operator, c, f.seat, rule.clone())
            .await
            .is_err()
    );
    let preview = s
        .preview_term_rule(&f.admin, c, f.seat, rule.clone())
        .await
        .unwrap();
    assert_eq!(preview["before"], "Cedar Street");
    assert_eq!(preview["after"], "Oak Street");
    let authorize = || Authorize {
        rule: rule.clone(),
        digest: preview["digest"].as_str().unwrap().into(),
    };
    let mut changed = authorize();
    changed.rule.expires_at += chrono::Duration::hours(1);
    assert!(
        s.authorize_term_rule(&f.admin, c, f.seat, changed)
            .await
            .is_err()
    );
    for _ in 0..2 {
        s.authorize_term_rule(&f.admin, c, f.seat, authorize())
            .await
            .unwrap();
    }
    assert_eq!(
        s.handbook(&f.operator, f.seat, None).await.unwrap()["term_refresh_pending"],
        true
    );
    assert_eq!(
        s.resolve_knowledge_hit(&f.admin, target)
            .await
            .unwrap()
            .excerpt,
        "Cedar Street"
    );
    f.handbook(source, "Oak Street", 0).await;
    let state = s
        .correction_desk(&f.admin, c, f.seat, None, None)
        .await
        .unwrap();
    assert_eq!(state["term_rule"]["state"], "applied");
    assert_eq!(state["items"][0]["publication"]["revision"], 2);
    assert_eq!(state["items"][0]["routine"], true);
    assert!(s.resolve_knowledge_hit(&f.admin, target).await.is_err());
    assert!(
        s.authorize_term_rule(&f.admin, c, f.seat, authorize())
            .await
            .is_err()
    );
    let applied: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT proposed_by,decided_by FROM knowledge_corrections WHERE routine_id=$1",
    )
    .bind(rule.id)
    .fetch_all(s.postgres())
    .await
    .unwrap();
    assert_eq!(applied, vec![(f.operator.id(), f.admin.id())]);
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn routine_rechecks_policy_and_does_not_block_handbook_edits_when_authority_is_lost(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, Mode::Autonomous).await;
    let s = &f.store;
    let c = f.collection;
    let evidence = f
        .publish(document("Contact", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document("Guide", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    let procedure = f
        .publish(
            document("Procedure", "Cedar Street", KnowledgeUse::Procedure),
            0,
        )
        .await;
    let issue = |target| TermRule {
        max_publications: None,
        id: Uuid::new_v4(),
        target,
        evidence,
        expires_at: Utc::now() + chrono::Duration::hours(2),
    };
    assert!(
        s.preview_term_rule(&f.admin, c, f.seat, issue(procedure))
            .await
            .is_err()
    );
    for (idx, outcome) in ["revoked", "skipped", "skipped"].into_iter().enumerate() {
        let rule = issue(target);
        let preview = s
            .preview_term_rule(&f.admin, c, f.seat, rule.clone())
            .await
            .unwrap();
        s.authorize_term_rule(
            &f.admin,
            c,
            f.seat,
            Authorize {
                rule: rule.clone(),
                digest: preview["digest"].as_str().unwrap().into(),
            },
        )
        .await
        .unwrap();
        match idx {
            0 => s
                .revoke_term_rule(&f.admin, c, f.seat, rule.id)
                .await
                .unwrap(),
            1 => f.handbook(evidence, "Not the approved text", 0).await,
            _ => {
                sqlx::query("INSERT INTO company_control_versions(revision,rules,created_by) VALUES (1,$1,$2)")
                    .bind(json!({"require_review":["knowledge.revise"]})).bind(f.admin.id()).execute(s.postgres()).await.unwrap();
                f.handbook(evidence, "Oak Street", 1).await;
            }
        }
        let state = s
            .correction_desk(&f.admin, c, f.seat, None, None)
            .await
            .unwrap();
        assert_eq!(state["term_rule"]["state"], outcome);
        assert_eq!(state["items"], json!([]));
        assert_eq!(
            s.resolve_knowledge_hit(&f.admin, target)
                .await
                .unwrap()
                .excerpt,
            "Cedar Street"
        );
    }
    assert_eq!(
        s.handbook(&f.operator, f.seat, None).await.unwrap()["revision"],
        2
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable Postgres"]
async fn upgrade_recovers_only_exact_authored_records_and_pagination_stays_in_scope(
    pool: sqlx::PgPool,
) {
    let f = Fixture::new(pool, Mode::Supervised).await;
    let s = &f.store;
    let c = f.collection;
    let evidence = f
        .publish(document("Directory", "Oak Street", KnowledgeUse::Record), 0)
        .await;
    let target = f
        .publish(
            document("Old guide", "Cedar Street", KnowledgeUse::Reference),
            0,
        )
        .await;
    let ambiguous = f
        .publish(
            document(
                "Old guide with formatting",
                "  Cedar Street  ",
                KnowledgeUse::Reference,
            ),
            0,
        )
        .await;
    // Reproduce a pre-migration local publication with only search projections.
    sqlx::query("DELETE FROM knowledge_editable_text")
        .execute(s.postgres())
        .await
        .unwrap();
    f.handbook(evidence, "Oak Street", 0).await;
    let make = |target| Proposal {
        id: Uuid::new_v4(),
        target,
        evidence,
        handbook_revision: 1,
        entry: 0,
        before: "Cedar Street".into(),
        after: "Oak Street".into(),
    };
    assert!(
        s.propose_correction(&f.operator, c, f.seat, make(ambiguous))
            .await
            .is_err()
    );
    let first = make(target);
    let id = first.id;
    s.propose_correction(&f.operator, c, f.seat, first)
        .await
        .unwrap();
    let current = s.review_correction(&f.admin, c, f.seat, id).await.unwrap();
    assert_eq!(current["review"]["previous"], "Cedar Street");
    // Exercise tie-breaking when a batch shares exactly one timestamp.
    sqlx::query("INSERT INTO knowledge_corrections
        (id,collection_id,seat_id,handbook_id,proposed_by,scope,change,digest,created_at,state,decided_by,decided_at)
        SELECT gen_random_uuid(),collection_id,seat_id,handbook_id,proposed_by,scope,change,digest,now(),'dismissed',proposed_by,now()
        FROM knowledge_corrections CROSS JOIN generate_series(1,50) WHERE id=$1")
        .bind(id).execute(s.postgres()).await.unwrap();
    let page = s
        .correction_desk(&f.admin, c, f.seat, None, None)
        .await
        .unwrap();
    assert_eq!(page["items"].as_array().unwrap().len(), 50);
    let cursor: Uuid = serde_json::from_value(page["next_before"].clone()).unwrap();
    let page = s
        .correction_desk(&f.admin, c, f.seat, None, Some(cursor))
        .await
        .unwrap();
    assert_eq!(page["items"][0]["id"], json!(id));
    assert_eq!(page["items"][0]["title"], "Old guide");
    assert!(page.get("next_before").is_none());
    s.set_collection_grant(&f.admin, c, 3, f.operator.id(), Some(read(f.operator.id())))
        .await
        .unwrap();
    let changed = s
        .correction_desk(&f.admin, c, f.seat, None, Some(cursor))
        .await
        .unwrap();
    assert_eq!(changed["items"], json!([]));
    assert!(s.review_correction(&f.admin, c, f.seat, id).await.is_err());
}
