use super::*;
use openemployee_domain::calculation::{Operand, Operator, Step};

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn old_comma_receipts_reopen_without_authorizing_another_signoff(pool: sqlx::PgPool) {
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
            text: "Unit cost: 0,125".into(),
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
    let spec = Specification {
        inputs: vec![Selection {
            citation_id: hit.citation_id,
            offset: hit.excerpt.find("0,125").unwrap(),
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
    for approved in [false, true] {
        let id = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        let historical = resolve(&mut tx, &owner, id, spec.clone(), expiry)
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
            assert_eq!(prior.review.evidence[0].number.raw, "0,125");
            assert!(
                matches!(&prior.steps[0],ResultValue::Decimal {display,..} if display=="125.00")
            );
            assert!(prior.review.check_quantities().is_err());
        } else {
            assert!(matches!(
                store
                    .approve_calculation(&owner, id, &historical.review.digest)
                    .await,
                Err(Error::Invalid("select a complete source quantity"))
            ));
            assert!(store.calculation_proof(&owner, id).await.is_err());
        }
    }
}
