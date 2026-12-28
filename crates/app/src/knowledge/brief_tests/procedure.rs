//! Synthetic ledger entries only. No model transport or generated escalations.
use super::*;
use openemployee_store::{
    FieldSupport, KnowledgeRecord, KnowledgeUse,
    precedence::{Attestation, Passage},
};

struct Press {
    store: Store,
    admin: Human,
    collection: Uuid,
    seat: Uuid,
    first: Option<Uuid>,
}

impl Press {
    async fn new(pool: sqlx::PgPool) -> Self {
        let (store, admin, seat, task) =
            guidance::setup(pool.clone(), "http://127.0.0.1:1/model").await;
        let collection =
            sqlx::query_scalar("SELECT id FROM knowledge_collections WHERE label='Deliveries'")
                .fetch_one(&pool)
                .await
                .unwrap();
        Self {
            store,
            admin,
            collection,
            seat,
            first: Some(task),
        }
    }

    async fn publish(&self, id: &str, duty: KnowledgeUse, site: &str, desk: &str) -> Uuid {
        self.publish_fields(
            id,
            duty,
            format!("Studio: {site}\nSend to: {desk}\nStatus: Signed"),
        )
        .await
    }

    async fn publish_fields(&self, id: &str, duty: KnowledgeUse, text: String) -> Uuid {
        let doc = KnowledgeDocument {
            external_id: id.into(),
            source_revision: "rev-a".into(),
            title: "Art proof routing".into(),
            authority: duty,
            effective_from: None,
            effective_until: None,
            url: None,
            records: vec![KnowledgeRecord {
                locator: "First proof".into(),
                text,
            }],
        };
        let row = self
            .store
            .publish_knowledge(&self.admin, self.collection, 0, doc)
            .await
            .unwrap();
        sqlx::query_scalar("SELECT id FROM knowledge_passages WHERE object_id=$1")
            .bind(row.object_id)
            .fetch_one(self.store.postgres())
            .await
            .unwrap()
    }

    async fn review(&mut self, ids: &[Uuid], both: bool, event: bool) -> (Uuid, Value) {
        let purpose = if event {
            json!({"kind":"reconcile","outcome_field":"desk","completion":{"label":"Status","equals":"Signed"}})
        } else {
            json!({"kind":"draft"})
        };
        let input = json!({"knowledge_citations":ids, "research_brief":{
            "question":"Which desk checks the first proof in the Finch studio?",
            "fields":["desk","studio"],"purpose":purpose,
            "field_specs":{
                "desk":{"kind":"text","support":"verbatim","source_label":"Send to"},
                "studio":{"kind":"text","support":"verbatim","source_label":"Studio"}
            }
        }});
        let title = "Check press routing";
        let task = if let Some(id) = self.first.take() {
            self.store
                .revise(&self.admin, id, 1, title, input)
                .await
                .unwrap();
            id
        } else {
            self.store
                .submit(
                    &self.admin,
                    self.seat,
                    title,
                    input,
                    &Uuid::new_v4().to_string(),
                )
                .await
                .unwrap()
                .id
        };
        let lease = self.store.claim_live().await.unwrap().unwrap();
        assert_eq!(lease.task_id(), task);
        let plan = self.store.plan_live(&lease).await.unwrap();
        let shown = plan.knowledge.as_ref().unwrap()["passages"]
            .as_array()
            .unwrap();
        for id in ids {
            assert!(shown.iter().any(|h| h["citation"] == json!(id)));
        }
        let call = self
            .store
            .start_model_call(plan.model.id, CallOrigin::Task(plan.reservation))
            .await
            .unwrap();
        self.store
            .finish_model_call(call, CallStatus::Success, None, None)
            .await
            .unwrap();
        let finding = Finding {
            decision: if event {
                FindingDecision::Reconciled
            } else {
                FindingDecision::Prepare
            },
            review: None,
            support_review: None,
            facts: [
                ("desk".into(), json!("Indigo")),
                ("studio".into(), json!("Finch")),
            ]
            .into(),
            support: ["desk", "studio"]
                .into_iter()
                .map(|name| (name.into(), FieldSupport::Verbatim { citation: ids[0] }))
                .collect(),
            citations: if both { ids.to_vec() } else { vec![ids[0]] },
        };
        self.store
            .submit_finding(&lease, finding, &plan)
            .await
            .unwrap();
        let detail = json!(self.store.detail(&self.admin, task).await.unwrap());
        assert_eq!(detail["task"]["state"], "waiting");
        assert_eq!(detail["receipts"], json!([]));
        assert!(detail["outcome"].is_null() && detail["shared_result"].is_null());
        let draft = &detail["research_brief"];
        assert_eq!(draft["facts"]["studio"], "Finch");
        assert_eq!(
            draft["review"]["proposed_decision"],
            if event { "reconciled" } else { "prepare" }
        );
        assert_eq!(
            draft["citations"],
            if both { json!(ids) } else { json!([ids[0]]) }
        );
        (task, detail)
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_reordered_procedure_cannot_hide_a_conflicting_destination(pool: sqlx::PgPool) {
    let mut f = Press::new(pool).await;
    let a = f
        .publish("original", KnowledgeUse::Procedure, "Finch", "Indigo")
        .await;
    let notice = |site| format!("Status: Signed\r\nSend to: Sage\r\nStudio: {site}");
    let other = f
        .publish_fields("annex", KnowledgeUse::Procedure, notice("Kestrel"))
        .await;
    let (_, clear) = f.review(&[a, other], false, false).await;
    assert_eq!(clear["research_brief"]["decision"], "prepare");
    let b = f
        .publish_fields("notice", KnowledgeUse::Procedure, notice("Finch"))
        .await;
    let (_, held) = f.review(&[a, b], false, false).await;
    assert_eq!(held["research_brief"]["decision"], "escalate");
    assert!(held["research_brief"]["facts"]["desk"].is_null());
    assert_eq!(held["research_gaps"][0]["sources"]["other"], json!(b));
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_draft_cannot_select_between_unlinked_procedures(pool: sqlx::PgPool) {
    let mut f = Press::new(pool.clone()).await;
    let a = f
        .publish("press", KnowledgeUse::Procedure, "Finch", "Indigo")
        .await;
    let b = f
        .publish("bindery", KnowledgeUse::Procedure, "Finch", "Sage")
        .await;
    for both in [true, false] {
        let (task, detail) = f.review(&[a, b], both, false).await;
        let draft = &detail["research_brief"];
        assert_eq!(draft["decision"], "escalate");
        assert!(draft["facts"]["desk"].is_null() && draft["support"].get("desk").is_none());
        let gap = if both {
            json!({"reason":"values_differ","stage":"evidence","field":"desk","sources":[1,2]})
        } else {
            json!({"reason":"other_record_differs","stage":"evidence","field":"desk","sources":{"cited":1,"other":b}})
        };
        assert_eq!(detail["research_gaps"], json!([gap]));
        let original: Value =
            sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
                .bind(task)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(&original, draft);
        // Older versions could accept this exact quote. A read must withhold
        // that choice while retaining the original evidence and recommendation.
        let mut old = original;
        old["decision"] = json!("prepare");
        old["facts"]["desk"] = json!("Indigo");
        old["support"]["desk"] = json!({"kind":"verbatim","citation":a});
        sqlx::query("UPDATE research_briefs SET finding=$2 WHERE task_id=$1")
            .bind(task)
            .bind(&old)
            .execute(&pool)
            .await
            .unwrap();
        let reopened = json!(f.store.detail(&f.admin, task).await.unwrap());
        assert_eq!(&reopened["research_brief"], draft);
        assert_eq!(reopened["research_gaps"], detail["research_gaps"]);
        let archived: Value =
            sqlx::query_scalar("SELECT finding FROM research_briefs WHERE task_id=$1")
                .bind(task)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(archived, old);
    }
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn precedence_resolves_only_its_pair_and_does_not_prove_a_signature(pool: sqlx::PgPool) {
    let mut f = Press::new(pool).await;
    let selected = f
        .publish("guide", KnowledgeUse::Procedure, "Finch", "Indigo")
        .await;
    let other = f
        .publish("notice", KnowledgeUse::Procedure, "Finch", "Sage")
        .await;
    let draft = f
        .publish("proposal", KnowledgeUse::Reference, "Finch", "Red")
        .await;
    let event = f
        .publish("signed-proof", KnowledgeUse::Record, "Finch", "Gold")
        .await;
    let annex = f
        .publish("annex", KnowledgeUse::Procedure, "Kestrel", "Pearl")
        .await;
    let lookup = async |id| f.store.resolve_knowledge_hit(&f.admin, id).await.unwrap();
    let (a, b) = (lookup(selected).await, lookup(other).await);
    f.store
        .attest_precedence(
            &f.admin,
            f.collection,
            Attestation {
                id: Uuid::new_v4(),
                generation: a.generation,
                governing: Passage::from(&a),
                alternative: Passage::from(&b),
            },
        )
        .await
        .unwrap();
    let (_, clear) = f
        .review(&[selected, other, draft, event, annex], false, false)
        .await;
    assert_eq!(clear["research_brief"]["decision"], "prepare");
    assert_eq!(clear["research_brief"]["facts"]["desk"], "Indigo");
    assert!(clear.get("research_gaps").is_none());
    let (_, held) = f.review(&[selected, other, event], false, true).await;
    assert_eq!(held["research_brief"]["decision"], "escalate");
    assert_eq!(held["research_gaps"][0]["reason"], "completion_required");
    assert!(held["research_gaps"][0].get("status_issue").is_none());

    // Only now add a third current procedure. Automatic context should
    // discover the conflict even when the assignment names only the pair.
    let independent = f
        .publish("third", KnowledgeUse::Procedure, "Finch", "Rose")
        .await;
    let (_, unresolved) = f.review(&[selected, other], false, false).await;
    assert_eq!(unresolved["research_brief"]["decision"], "escalate");
    assert_eq!(
        unresolved["research_gaps"][0]["sources"]["other"],
        json!(independent)
    );
}
