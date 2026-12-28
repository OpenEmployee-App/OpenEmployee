use super::*;
use crate::knowledge::calculation::{Selection, Specification};
use openemployee_domain::calculation::{Formula, Operand, Operator, Step};

const DATA: &str = "Basin,Turbidity,Depth\nUnits,NTU,metres\nBrackenmere,48.5,7\nWillowend,,19\n";

fn grid(data: &str) -> Extraction {
    let records = data
        .lines()
        .enumerate()
        .map(|(i, line)| {
            let cells = line
                .split(',')
                .zip(['A', 'B', 'C'])
                .map(|(value, col)| format!("{col}: {value}"))
                .collect::<Vec<_>>();
            Fragment::new(
                Method::Table,
                format!("Row {} / A:C", i + 1),
                cells.join("\t"),
            )
        })
        .collect();
    Extraction {
        records,
        warnings: vec![],
    }
}

#[test]
fn hints_require_intact_rows_and_never_inherit_missing_or_mixed_values() {
    let hints = table::terms("csv", &grid(DATA)).unwrap();
    assert_eq!(hints[3].trim(), "Depth metres");
    let annual = grid("Station,Unit,2025\nHarbour,NTU,91\n");
    assert_eq!(table::terms("csv", &annual).unwrap()[1].trim(), "2025");
    let plain = grid("Harbour,Tonnage,Length\nElm,19,none\nKingfisher,23,45\n");
    let hints = table::terms("tsv", &plain).unwrap();
    assert_eq!(hints[1].trim(), "Tonnage");
    assert_eq!(hints[2].trim(), "Tonnage");
    assert!(table::terms("txt", &plain).is_none());
    for data in [
        "Oak,17,32\nPine,21,41",
        "Oak,17 NTU,32 metres\nPine,21,41",
        "Port,Length,length\nElm,19,25",
        "Port,Length,Width\nElm,19,25\nSite,Units,Value\nPoplar,40,51",
    ] {
        assert!(table::terms("csv", &grid(data)).is_none());
    }
    let mut broken = grid(DATA);
    broken.records[2].locator = "Row 4 / A:C".into();
    assert!(table::terms("csv", &broken).is_none());
    let mut broken = grid(DATA);
    broken.records[3].text = "A: Willowend\tB: 19".into();
    assert!(table::terms("csv", &broken).is_none());
    let mut split = grid(DATA);
    split.records[2].text.push_str(&" x".repeat(512));
    assert!(table::terms("csv", &split).is_none());
    let mut partial = grid(DATA);
    partial.warnings.push(Warning::RecordLimit);
    assert!(table::terms("csv", &partial).is_none());
}

#[test]
fn only_explicit_period_columns_give_years_to_populated_readings() {
    for header in [
        "Year,2024,2025",
        "Fiscal year,2025,2024",
        "Calendar Year,2018,2024",
    ] {
        let sheet = grid(&format!("{header}\nHarbour,17,-\nMarket,,0\nValley,18,12"));
        let hints = table::terms("tsv", &sheet).expect("an explicit period and two year columns");
        let years: Vec<_> = header.split(',').skip(1).collect();
        assert_eq!(hints[1].trim(), years[0]);
        assert_eq!(hints[2].trim(), years[1]);
        assert_eq!(hints[3].trim(), years.join(" "));
    }
    for header in [
        "Oak,2024,2025",
        "Year,2024,2024",
        "Year,2024,73",
        "Year,2024,Cost",
        "Year,0016,0017",
        "Year,2024,2025.5",
    ] {
        assert!(table::terms("csv", &grid(&format!("{header}\nMarket,8,9"))).is_none());
    }
}

#[test]
fn currency_prefixes_do_not_turn_codes_or_missing_amounts_into_readings() {
    let costs = grid(
        "Route,Quoted freight,Invoiced freight\n\
         Coast,USD 32.00,USD (3.00)\n\
         Hills,N/A,USD 0\n\
         Port,USD 19.00,-",
    );
    let hints = table::terms("csv", &costs).expect("monetary readings");
    assert_eq!(hints[1].trim(), "Quoted freight Invoiced freight");
    assert_eq!(hints[2].trim(), "Invoiced freight");
    assert_eq!(hints[3].trim(), "Quoted freight");
    for mixed in ["Ref 125", "ABC 125", "USD 18 of 20", "USD 10%", "USD - 20"] {
        let grid = grid(&format!(
            "Route,Charge,Credits\nTrip,USD 18,7\nPort,{mixed},8"
        ));
        let hints = table::terms("tsv", &grid).unwrap();
        assert_eq!(hints[1].trim(), "Credits", "{mixed}");
        assert_eq!(hints[2].trim(), "Credits", "{mixed}");
    }
    let missing_header = grid("Port,USD 400,USD 180\nCoast,30,5");
    assert!(table::terms("csv", &missing_header).is_none());
}

#[test]
fn currency_hints_handle_unicode_spaces_but_do_not_change_a_printed_unit() {
    for space in ["\u{00a0}", "\u{202f}", "\u{2009}"] {
        let data = grid(&format!(
            "Route,Charge,Stops\nUnits,USD,count\nWest,USD{space}80,3\nEast,EUR{space}50,2\nSouth,9,1"
        ));
        let hints = table::terms("csv", &data).unwrap();
        assert_eq!(hints[2].trim(), "Charge USD Stops count");
        assert_eq!(hints[3].trim(), "Charge Stops count");
        assert_eq!(hints[4].trim(), "Charge USD Stops count");
        let split = grid(&format!("Route,Charge,Stops\nWest,USD 10{space}50,3"));
        assert_eq!(table::terms("tsv", &split).unwrap()[1].trim(), "Stops");
        let fraction = grid(&format!("Route,Charge,Stops\nWest,10/{space}50,3"));
        assert_eq!(table::terms("csv", &fraction).unwrap()[1].trim(), "Stops");
    }
    let marked = grid("Route,Charge,Rate\nUnit,CHF,days\nNorth,$30,13%\nSouth,22,7");
    let hints = table::terms("csv", &marked).unwrap();
    assert_eq!(hints[2].trim(), "Charge Rate");
    assert_eq!(hints[3].trim(), "Charge CHF Rate days");
}

async fn publish(
    store: &Store,
    owner: &Human,
    collection: Uuid,
    data: &str,
    revision: i64,
) -> Publication {
    let info = FileMetadata {
        name: "readings.csv".into(),
        format: "csv".into(),
        sha256: sha256(data.as_bytes()),
        bytes: data.len(),
        external_id: "water-survey".into(),
        title: "Marsh observations".into(),
        expected_revision: revision,
        authority: KnowledgeUse::Record,
        allow_transcription: false,
    };
    let FileStart::Extract(ticket) = store
        .begin_file_review(owner, collection, Uuid::new_v4(), info)
        .await
        .unwrap()
    else {
        panic!()
    };
    let review = store
        .save_file_review(owner, *ticket, grid(data))
        .await
        .unwrap();
    store
        .publish_file_review(owner, review.id, &review.digest, false)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn year_lookup_ranks_the_populated_record_but_keeps_its_original_citation(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool).await.unwrap();
    let token = store.bootstrap("Example", "Editor").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let c = store
        .create_collection(&owner, Uuid::new_v4(), "Weather records")
        .await
        .unwrap();
    let data = "Fiscal year,2025,2024\nHighland,60,50\nLowland,-,13\n";
    publish(&store, &owner, c, data, 0).await;
    let query = |s: &str| KnowledgeQuery {
        query: s.into(),
        collection_id: Some(c),
        limit: None,
    };
    let results = store
        .search_knowledge(&owner, query("Highland 2024"))
        .await
        .unwrap();
    let row = &results[0];
    assert_eq!(row.locator, "Row 2 / A:C");
    assert_eq!(row.excerpt, "A: Highland\tB: 60\tC: 50");
    let current = store
        .checked_citation(&owner, row.citation_id)
        .await
        .unwrap();
    assert_eq!(current.hit, *row);
    assert_eq!(current.file.unwrap()["sha256"], sha256(data.as_bytes()));
    let heading = store.search_knowledge(&owner, query("2025")).await.unwrap();
    assert_eq!(heading[0].locator, "Row 1 / A:C");
    assert!(heading.iter().any(|hit| hit.citation_id == row.citation_id));
    assert!(heading.iter().all(|hit| hit.locator != "Row 3 / A:C"));
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn a_column_and_its_unit_find_the_value_without_becoming_its_evidence(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Example", "Editor").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Field notes")
        .await
        .unwrap();
    let receipt = publish(&store, &owner, collection, DATA, 0).await;
    store
        .publish_knowledge(
            &owner,
            collection,
            0,
            KnowledgeDocument {
                external_id: "minutes".into(),
                source_revision: "v1".into(),
                title: "Planning".into(),
                url: None,
                authority: KnowledgeUse::Reference,
                effective_from: None,
                effective_until: None,
                records: vec![KnowledgeRecord {
                    locator: "Notes".into(),
                    text: "Discuss Brackenmere turbidity next week.".into(),
                }],
            },
        )
        .await
        .unwrap();
    let query = |query: &str| KnowledgeQuery {
        query: query.into(),
        collection_id: Some(collection),
        limit: Some(1),
    };
    let request = || query("Brackenmere turbidity NTU");
    let (search, hits) = store
        .search_with_receipt(&owner, request(), false)
        .await
        .unwrap();
    let hit = &hits[0];
    assert_eq!(hit.external_id, "water-survey");
    assert_eq!(hit.locator, "Row 3 / A:C");
    assert_eq!(hit.title, "Marsh observations");
    assert_eq!(hit.excerpt, "A: Brackenmere\tB: 48.5\tC: 7");
    assert_eq!(hit.authority, "record");
    assert_eq!(hit.object_id, receipt.object_id);
    let current = store
        .checked_citation(&owner, hit.citation_id)
        .await
        .unwrap();
    assert_eq!(&current.hit, hit);
    let file = current.file.unwrap();
    assert_eq!(file["sha256"], sha256(DATA.as_bytes()));
    assert_eq!(file["locations"][0]["locator"], hit.locator);
    let count: i32 =
        sqlx::query_scalar("SELECT hits FROM knowledge_queries WHERE id=$1 AND principal_id=$2")
            .bind(search)
            .bind(owner.id())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(count, 1);
    // A heading-only query prefers the actual heading over inherited terms.
    for (term, expected) in [("Depth", "Row 1 / A:C"), ("NTU", "Row 2 / A:C")] {
        let found = store.search_knowledge(&owner, query(term)).await.unwrap();
        assert_eq!(found[0].locator, expected);
    }
    let all = store
        .search_knowledge(
            &owner,
            KnowledgeQuery {
                limit: Some(20),
                ..query("NTU")
            },
        )
        .await
        .unwrap();
    assert_eq!(
        all.iter()
            .map(|row| row.locator.as_str())
            .collect::<Vec<_>>(),
        ["Row 2 / A:C", "Row 3 / A:C"]
    );
    let guest = store.add_employee(&owner, "Reader").await.unwrap();
    let reader = store
        .authenticate(&store.employee_session(&owner, guest.id).await.unwrap())
        .await
        .unwrap();
    assert!(
        store
            .search_knowledge(&reader, request())
            .await
            .unwrap()
            .is_empty()
    );
    store
        .set_collection_grant(
            &owner,
            collection,
            1,
            guest.id,
            Some(CollectionGrant {
                principal_id: guest.id,
                can_publish: false,
                can_delegate: false,
                expires_at: None,
            }),
        )
        .await
        .unwrap();
    let available = store.search_knowledge(&reader, request()).await.unwrap();
    assert_eq!(available[0].citation_id, hit.citation_id);
    store
        .set_collection_grant(&owner, collection, 2, guest.id, None)
        .await
        .unwrap();
    assert!(
        store
            .checked_citation(&reader, hit.citation_id)
            .await
            .is_err()
    );
    assert!(
        store
            .search_knowledge(&reader, request())
            .await
            .unwrap()
            .is_empty()
    );
    let mut tx = pool.begin().await.unwrap();
    assert!(
        crate::query_history::require_current(&mut tx, guest.id, &available)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reimport_removes_a_contradictory_unit_without_changing_the_citation(pool: sqlx::PgPool) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Freight", "Editor").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Invoices")
        .await
        .unwrap();
    let data = "Route,Charge,Stops\nUnits,USD,count\nWest,EUR\u{202f}80,3\nSouth,9,1";
    let file = publish(&store, &owner, collection, data, 0).await;
    let find = |term: &str| {
        store.search_knowledge(
            &owner,
            KnowledgeQuery {
                query: term.into(),
                collection_id: Some(collection),
                limit: Some(10),
            },
        )
    };
    let west = find("West").await.unwrap().remove(0);
    assert_eq!(west.locator, "Row 3 / A:C");
    assert!(west.excerpt.contains("EUR\u{202f}80"));
    let west_in = |hits: Vec<KnowledgeHit>| hits.iter().any(|h| h.citation_id == west.citation_id);
    assert!(!west_in(find("USD").await.unwrap()));
    sqlx::query("UPDATE knowledge_passages SET lexemes=lexemes || strip(to_tsvector('simple','USD')) WHERE id=$1")
        .bind(west.citation_id).execute(&pool).await.unwrap();
    assert!(west_in(find("USD").await.unwrap()));
    assert_eq!(publish(&store, &owner, collection, data, 1).await, file);
    let usd = find("USD").await.unwrap();
    assert!(usd.iter().any(|h| h.locator == "Row 4 / A:C"));
    assert!(!west_in(usd));
    assert!(west_in(find("Charge").await.unwrap()));
    assert_eq!(
        store
            .checked_citation(&owner, west.citation_id)
            .await
            .unwrap()
            .hit,
        west
    );
}

#[sqlx::test(migrator = "crate::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn reviewing_an_older_file_refreshes_only_search_context_and_preserves_its_proof(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let token = store.bootstrap("Field station", "Curator").await.unwrap();
    let owner = store.authenticate(&token).await.unwrap();
    let collection = store
        .create_collection(&owner, Uuid::new_v4(), "Readings")
        .await
        .unwrap();
    let file = publish(&store, &owner, collection, DATA, 0).await;
    // Reproduce the pre-upgrade index, with the original IDs, approved file
    // and text intact. Derive a real proof before the publisher reimports it.
    sqlx::query("UPDATE knowledge_passages p SET lexemes=knowledge_terms(
        setweight(to_tsvector('simple',r.title),'A') || setweight(to_tsvector('simple',p.locator),'B') ||
        to_tsvector('simple',p.content),r.title,p.locator,p.content)
        FROM knowledge_revisions r WHERE p.object_id=$1 AND r.object_id=p.object_id AND r.revision=p.revision")
        .bind(file.object_id).execute(&pool).await.unwrap();
    let find = |q: &str| {
        store.search_knowledge(
            &owner,
            KnowledgeQuery {
                query: q.into(),
                collection_id: Some(collection),
                limit: Some(10),
            },
        )
    };
    let hit = find("Brackenmere").await.unwrap().remove(0);
    assert_eq!(find("NTU").await.unwrap().len(), 1);
    let id = Uuid::new_v4();
    let review = store
        .preview_calculation(
            &owner,
            id,
            Specification {
                inputs: vec![Selection {
                    citation_id: hit.citation_id,
                    offset: hit.excerpt.find("48.5").unwrap(),
                }],
                formula: Formula {
                    steps: vec![Step {
                        operator: Operator::Sum,
                        arguments: vec![Operand::Input(0)],
                    }],
                    places: 1,
                },
                manifests: vec![],
                output_unit: None,
                column_rows: vec![],
            },
        )
        .await
        .unwrap();
    let proof = store
        .approve_calculation(&owner, id, &review.digest)
        .await
        .unwrap();
    assert_eq!(publish(&store, &owner, collection, DATA, 1).await, file);
    assert_eq!(find("NTU").await.unwrap()[1], hit);
    let reopened = store.calculation_proof(&owner, id).await.unwrap();
    assert_eq!(proof.digest, reopened.digest);
    assert_eq!(reopened.review.evidence[0].passage, hit);
    assert_eq!(reopened.review.cells[&0], "B3");
    assert!(reopened.review.columns.is_empty());
    let next = DATA.replace("Turbidity", "Salinity").replace("NTU", "ppt");
    let changed = publish(&store, &owner, collection, &next, 1).await;
    assert_eq!(changed.revision, 2);
    assert!(find("Turbidity NTU").await.unwrap().is_empty());
    assert_eq!(
        find("Brackenmere salinity ppt").await.unwrap()[0].locator,
        "Row 3 / A:C"
    );
    assert!(
        store
            .checked_citation(&owner, hit.citation_id)
            .await
            .is_err()
    );
    assert!(store.calculation_proof(&owner, id).await.is_err());
}
