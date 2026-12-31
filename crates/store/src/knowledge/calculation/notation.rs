use super::*;
use openemployee_domain::calculation::{Operand, Operator, Step};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn old_comma_receipts_reopen_without_authorizing_another_signoff(pool: sqlx::PgPool) {
    check_legacy_quantity(pool, "0,125", "0,125", "125.00", None).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn old_bare_rate_receipts_reopen_but_only_the_whole_rate_can_be_signed(pool: sqlx::PgPool) {
    check_legacy_quantity(pool, "18 %", "18", "18.00", Some("0.18")).await;
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn debit_reopens_old_inner_number_but_only_signs_whole_negative_span(pool: sqlx::PgPool) {
    check_legacy_quantity(pool, "( $ 85 )", "85", "85.00", Some("-85.00")).await;
}

async fn check_legacy_quantity(
    pool: sqlx::PgPool,
    amount: &str,
    previous: &str,
    display_before: &str,
    display_now: Option<&str>,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Tools", "Owner").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Purchases")
        .await
        .unwrap();
    let doc = KnowledgeDocument {
        title: "Unit costs".into(),
        external_id: "Tape".into(),
        source_revision: "r1".into(),
        authority: KnowledgeUse::Record,
        url: None,
        effective_from: None,
        effective_until: None,
        records: vec![KnowledgeRecord {
            locator: "Packaging".into(),
            text: format!("Unit cost; {amount}"),
        }],
    };
    store
        .publish_knowledge(&owner, collection, 0, doc)
        .await
        .unwrap();
    let hit = store
        .search_knowledge(
            &owner,
            KnowledgeQuery {
                query: "Tape".into(),
                collection_id: Some(collection),
                limit: Some(1),
            },
        )
        .await
        .unwrap()
        .remove(0);
    let mut spec = Specification {
        inputs: vec![Selection {
            citation_id: hit.citation_id,
            offset: hit.excerpt.find(previous).unwrap(),
        }],
        formula: Formula {
            steps: vec![Step {
                operator: Operator::Sum,
                arguments: vec![Operand::Input(0)],
            }],
            places: 2,
        },
        output_unit: None,
        column_rows: vec![],
        manifests: vec![],
    };
    // Seed the two historical states using the original receipt format.
    // Neither can be created through the new preview path.
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let expiry = now + chrono::Duration::minutes(15);
    let mut receipts = vec![];
    for approved in [false, true] {
        let id = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        let historical = resolve_spans(&mut tx, &owner, id, spec.clone(), expiry, true)
            .await
            .unwrap()
            .proof(now)
            .unwrap();
        sqlx::query(
            "INSERT INTO knowledge_calculations
            (id,principal_id,specification,proposal_digest,expires_at,approved_at,receipt_digest)
            VALUES ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(id)
        .bind(owner.id())
        .bind(Json(&spec))
        .bind(&historical.review.digest)
        .bind(expiry)
        .bind(approved.then_some(now))
        .bind(approved.then_some(&historical.digest))
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        if approved {
            let prior = store.calculation_proof(&owner, id).await.unwrap();
            assert_eq!(prior.digest, historical.digest);
            assert_eq!(prior.review.evidence[0].number.raw, previous);
            assert!(
                matches!(&prior.steps[0],ResultValue::Decimal {display,..} if display==display_before)
            );
            assert!(prior.review.check_quantities().is_err());
            receipts.push(id);
        } else {
            let signed = store
                .approve_calculation(&owner, id, &historical.review.digest)
                .await;
            if amount == previous || !amount.starts_with(previous) {
                assert!(matches!(
                    signed,
                    Err(Error::Invalid("select a complete source quantity"))
                ));
            } else {
                assert!(matches!(signed, Err(Error::Conflict(_))));
            }
            assert!(store.calculation_proof(&owner, id).await.is_err());
        }
    }
    if let Some(expected) = display_now {
        let id = Uuid::new_v4();
        spec.inputs[0].offset = hit.excerpt.find(amount).unwrap();
        let preview = store.preview_calculation(&owner, id, spec).await.unwrap();
        assert_eq!(preview.evidence[0].number.raw, amount);
        assert!(
            matches!(&preview.preview_steps[0],ResultValue::Decimal {display,..} if display==expected)
        );
        let receipt = store
            .approve_calculation(&owner, id, &preview.digest)
            .await
            .unwrap();
        assert_eq!(
            store.calculation_proof(&owner, id).await.unwrap().digest,
            receipt.digest
        );
        receipts.push(id);
    }
    store
        .remove_knowledge(&owner, collection, hit.object_id, 1)
        .await
        .unwrap();
    for id in receipts {
        assert!(matches!(
            store.calculation_proof(&owner, id).await,
            Err(Error::NotFound)
        ));
    }
}
