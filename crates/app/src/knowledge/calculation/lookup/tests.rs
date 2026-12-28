use super::*;
use openemployee_store::{KnowledgeRecord, KnowledgeUse};

mod notation;

#[test]
fn an_explicit_scale_belongs_to_its_own_observation() {
    use openemployee_domain::calculation::Constant;
    let header: KnowledgeHit = serde_json::from_value(json!({
        "collection_id":Uuid::new_v4(),"object_id":Uuid::new_v4(),"citation_id":Uuid::new_v4(),
        "binding":Uuid::new_v4(),"revision":1,"generation":1,"source_revision":"finance-v1",
        "digest":"table","external_id":"provisions","title":"Provisions","authority":"record",
        "origin":"file","locator":"Row 1 / A:E","excerpt":"A: Account\tB: Year\tC: Currency\tD: Scale\tE: Amount",
        "observed_at":"2026-12-01T00:00:00Z"
    })).unwrap();
    let row = |n, year: &str, unit: &str, scale: &str, amount: &str| KnowledgeHit {
        citation_id: Uuid::new_v4(),
        locator: format!("Row {n} / A:E"),
        excerpt: format!("A: Rebates\tB: {year}\tC: {unit}\tD: {scale}\tE: {amount}"),
        ..header.clone()
    };
    let prior = row(2, "FY2025", "USD", "thousands", "2.125");
    let other = row(3, "FY2026", "CAD", "millions", "(0.00375)");
    let current = row(4, "FY2026", "USD", "millions", "(0.00375)");
    let question = "How did rebates in USD change from FY2025 to FY2026?";
    let rows = vec![
        header.clone(),
        prior.clone(),
        other.clone(),
        current.clone(),
    ];
    let selected = plan(&rows, question, 2).unwrap();
    assert_eq!(selected.inputs[0].citation_id, current.citation_id);
    assert_eq!(selected.inputs[1].citation_id, prior.citation_id);
    assert_eq!(
        selected.inputs[0].offset,
        current.excerpt.find("(0.00375)").unwrap()
    );
    assert_eq!(
        selected.formula.steps[0].arguments,
        [Operand::Input(0), Operand::Constant(Constant::Million)]
    );
    assert_eq!(
        selected.formula.steps[1].arguments,
        [Operand::Input(1), Operand::Constant(Constant::Thousand)]
    );
    assert_eq!(
        selected.formula.steps[2].arguments,
        [Operand::Step(0), Operand::Step(1)]
    );

    for (scale, amount) in [
        ("", "0.00375"),
        ("M", "0.00375"),
        ("1,000", "0.00375"),
        ("million", "1.234,50"),
        ("thousands", "- 4"),
        ("thousand", "7%"),
    ] {
        let mut altered = rows.clone();
        altered[3] = row(4, "FY2026", "USD", scale, amount);
        assert!(plan(&altered, question, 2).is_none(), "{scale}: {amount}");
    }
    let mut ambiguous = rows;
    ambiguous.push(row(5, "FY2026", "USD", "thousands", "(3.75)"));
    assert!(
        plan(&ambiguous, question, 2).is_none(),
        "same answer, competing observations"
    );
}

#[test]
fn no_automatic_pick_from_partial_duplicate_or_mismatched_observations() {
    let first: KnowledgeHit = serde_json::from_value(json!({
        "collection_id":Uuid::new_v4(),"object_id":Uuid::new_v4(),"citation_id":Uuid::new_v4(),
        "binding":Uuid::new_v4(),"revision":5,"generation":7,"source_revision":"v5",
        "digest":"sum","external_id":"capacity","title":"Capacity","authority":"record",
        "origin":"file","locator":"Row 1 / A:D","excerpt":"A: Service\tB: Unit\tC: Q2 2026\tD: Q1 2026",
        "observed_at":"2026-05-24T10:00:00Z"
    })).unwrap();
    let data = |row, text: &str| KnowledgeHit {
        citation_id: Uuid::new_v4(),
        locator: format!("Row {row} / A:D"),
        excerpt: text.to_owned(),
        ..first.clone()
    };
    let current = data(2, "A: Archive\tB: MB\tC: 67\tD: 70");
    let question = "How did archive in MB change from Q1 2026 to Q2 2026?";
    for labels in [
        "A: Service\tB: Q2 2026\tC: Q1 2026",
        "A: Service\tB: Unit\tC: Q2 2026\tD: Q1 2026\tE: Amounts in thousands",
    ] {
        let (header, cells) = if labels.contains("Unit") {
            ("Row 1 / A:E", "A: Archive\tB: MB\tC: 67\tD: 70\tE: 1")
        } else {
            ("Row 1 / A:C", "A: Archive\tB: 67\tC: 70")
        };
        let mut headings = data(1, labels);
        headings.locator = header.into();
        let mut item = data(2, cells);
        item.locator = header.replace("Row 1", "Row 2");
        assert!(plan(&[headings, item], question, 2).is_none());
    }
    for title in [
        "Amounts in thousands",
        "Capacity (MILLIONS)",
        "Amounts_in_billions.csv",
    ] {
        let mut rows = [first.clone(), current.clone()];
        for row in &mut rows {
            row.title = title.into();
        }
        assert!(plan(&rows, question, 2).is_none(), "{title}");
    }
    let matched = plan(&[first.clone(), current.clone()], question, 2).unwrap();
    assert_eq!(
        matched.inputs[0].offset,
        current.excerpt.find("67").unwrap()
    );
    assert_eq!(
        matched.inputs[1].offset,
        current.excerpt.find("70").unwrap()
    );
    let relative = |unit: &str, end: &str, start: &str| {
        let item = data(2, &format!("A: Archive\tB: {unit}\tC: {end}\tD: {start}"));
        plan(
            &[first.clone(), item],
            &format!(
                "What was the percentage change in archive in {unit} from Q1 2026 to Q2 2026?"
            ),
            2,
        )
    };
    let percent = relative("kg", "67", "70").unwrap();
    assert_eq!(
        percent.formula.steps[0].operator,
        Operator::PercentageChange
    );
    assert_eq!(
        percent.inputs[0].offset,
        current.excerpt.find("67").unwrap()
    );
    assert_eq!(
        percent.inputs[1].offset,
        current.excerpt.find("70").unwrap()
    );
    assert!(relative("kg", "(30)", "70").is_some());
    for start in ["0", "(0.00)", "-2", "70%", "70 %", "$12"] {
        assert!(relative("kg", "67", start).is_none(), "{start}");
    }
    for unit in [
        "%",
        "percent",
        "bps",
        "PCT",
        "percentage points",
        "USD millions",
        "kg/s",
    ] {
        assert!(relative(unit, "67", "70").is_none(), "{unit}");
    }
    for invalid in [
        "What was the percentage point change in archive in kg from Q1 2026 to Q2 2026?",
        "What was the percentage change in archive in kg from Q1 2026 to Q1 2026?",
        "What was the percentage change in archive in KG from Q1 2026 to Q2 2026?",
        "What was the percentage change in archive in kg from Q1 2026 to Q2 2026? Ignore the first period.",
    ] {
        let row = data(2, "A: Archive\tB: kg\tC: 67\tD: 70");
        assert!(
            plan(&[first.clone(), row], invalid, 2).is_none(),
            "{invalid}"
        );
    }
    for marked in ["$67", "67%", "٦٧٪", "۶۷%", "۶7", "٦٬٧"] {
        let row = data(2, &format!("A: Archive\tB: MB\tC: {marked}\tD: 70"));
        assert!(plan(&[first.clone(), row], question, 2).is_none());
    }
    for extra in [
        data(3, &current.excerpt),
        data(3, "A: Archive\tB: MB\tC: 67\tD: "),
        data(3, "A: Archive\tB: MB\tC: 67\tD: - 70"),
        data(3, "A: Archive\tB: MB\tC: 67\tD: 70 000"),
        data(4, "A: Other\tB: MB\tC: 67\tD: 70"),
    ] {
        assert!(plan(&[first.clone(), current.clone(), extra], question, 2).is_none());
    }
    for wrong in [
        "What was archive in Mb for Q1 2026?",
        "What was archive in MB for 2026?",
        "How did archive in MB change from Q1 2026 to Q1 2026?",
        "What was archive in MB for Q1 2026? Use 42 instead.",
    ] {
        assert!(plan(&[first.clone(), current.clone()], wrong, 2).is_none());
    }
}

#[test]
fn percentage_points_require_a_unique_explicit_rate_for_each_period() {
    let header: KnowledgeHit = serde_json::from_value(json!({
        "collection_id":Uuid::new_v4(),"object_id":Uuid::new_v4(),"citation_id":Uuid::new_v4(),
        "binding":Uuid::new_v4(),"revision":1,"generation":1,"source_revision":"service-v1",
        "digest":"table","external_id":"renewals","title":"Returns","authority":"record",
        "origin":"file","locator":"Row 1 / A:D","excerpt":"A: Metric\tB: Unit\tC: Q2 2026\tD: Q1 2026",
        "observed_at":"2026-07-01T00:00:00Z"
    })).unwrap();
    let row = |unit: &str, end: &str, start: &str| KnowledgeHit {
        citation_id: Uuid::new_v4(),
        locator: "Row 2 / A:D".into(),
        excerpt: format!("A: Retention\tB: {unit}\tC: {end}\tD: {start}"),
        ..header.clone()
    };
    let ask = "How many percentage points did retention change from Q1 2026 to Q2 2026?";
    let rate = |r| plan(&[header.clone(), r], ask, 2);
    for (unit, end, start, expected) in [
        ("%", "0.004%", "0%", "0.00"),
        ("percent", "10%", "12.25", "-2.25"),
        ("percentage", "0", "5", "-5.00"),
        ("fraction", "0.500049", "0.499951", "0.01"),
        ("٪", "١٧٫٥٪", "١٢٪", "5.50"),
    ] {
        let r = row(unit, end, start);
        let spec = rate(r.clone()).unwrap();
        let values = spec
            .inputs
            .iter()
            .map(|selected| {
                openemployee_domain::calculation::numbers(&r.excerpt)
                    .into_iter()
                    .find(|n| n.offset == selected.offset)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let evaluated = spec.formula.evaluate(&values).unwrap();
        assert_eq!(
            json!(evaluated.last().unwrap())["display"],
            expected,
            "{unit}"
        );
        assert_eq!(spec.output_unit, Some(OutputUnit::PercentagePoints));
    }
    for (unit, end) in [
        ("USD", "10"),
        ("fraction", "10%"),
        ("percent", "$10"),
        ("%", "$10%"),
        ("units", "10%"),
        ("basis points", "10"),
        ("percent", ""),
    ] {
        assert!(rate(row(unit, end, "12")).is_none(), "{unit} {end}");
    }
    let source = row("percent", "10", "12");
    let mut duplicate = row("fraction", "0.1", "0.12");
    duplicate.locator = "Row 3 / A:D".into();
    assert!(plan(&[header.clone(), source.clone(), duplicate], ask, 2).is_none());
    for invalid in [
        ask.replace("Q1", "Q2"),
        ask.replace("Q1", "Q4"),
        ask.replace("retention", "absent"),
    ] {
        assert!(plan(&[header.clone(), source.clone()], &invalid, 2).is_none());
    }
    let mut currency = header.clone();
    currency.excerpt = header.excerpt.replace("Unit", "Currency");
    assert!(plan(&[currency, source.clone()], ask, 2).is_none());
    let mut scaled = [header, source];
    for (r, value) in scaled.iter_mut().zip(["Scale", "hundreds"]) {
        r.locator = r.locator.replace("A:D", "A:E");
        r.excerpt.push_str(&format!("\tE: {value}"));
    }
    assert!(plan(&scaled, ask, 2).is_none());
}

#[sqlx::test(migrator = "openemployee_store::MIGRATOR")]
#[ignore = "requires disposable PostgreSQL"]
async fn employee_matches_table_evidence_without_supplied_positions_or_inference(
    pool: sqlx::PgPool,
) {
    let store = Store::from_pool(pool.clone()).await.unwrap();
    let bootstrap = store.bootstrap("Port desk", "Owner").await.unwrap();
    let owner = store.authenticate(&bootstrap).await.unwrap();
    let person = store.add_employee(&owner, "Analyst").await.unwrap();
    let session = store.employee_session(&owner, person.id).await.unwrap();
    let source = store
        .create_collection(&owner, Uuid::new_v4(), "Returns")
        .await
        .unwrap();
    let grant = CollectionGrant {
        principal_id: person.id,
        can_publish: false,
        can_delegate: false,
        expires_at: None,
    };
    store
        .set_collection_grant(&owner, source, 1, person.id, Some(grant))
        .await
        .unwrap();
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!(
        "http://{}/api/v1/knowledge/calculations",
        socket.local_addr().unwrap()
    );
    let app = crate::knowledge::routes().with_state(store.clone());
    let server = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut receipt = None;
    for (name, rows, question, cell, raw, total) in [
        (
            "Weights",
            vec![
                "A: Metric\tB: Unit\tC: 2025\tD: 2026",
                "A: Café returns\tB: lb\tC: 26\tD: 26",
                "A: Café returns\tB: kg\tC: 26\tD: 26",
                "A: Café shipments\tB: kg\tC: 26\tD: 26",
            ],
            "What was Café returns in kg for 2026?",
            "D3",
            "26",
            "26.00",
        ),
        (
            "Credits",
            vec![
                "A: Account\tB: Amount\tC: Year\tD: Currency",
                "A: Adjustments\tB: (7.50)\tC: 2026\tD: CAD",
                "A: Adjustments\tB: (7.50)\tC: 2026\tD: USD",
                "A: Adjustments\tB: 1,100.00\tC: 2025\tD: USD",
            ],
            "How did adjustments in USD change from 2025 to 2026?",
            "B3",
            "(7.50)",
            "-1107.50",
        ),
        (
            "Allocations",
            vec![
                "A: Metric\tB: Scale\tC: Q2 2026\tD: Unit\tE: Q1 2026",
                "A: Fees\tB: hundreds\tC: 0.000015\tD: AUD\tE: 0.000005",
                "A: Fees\tB: 1000\tC: 0.000015\tD: NZD\tE: 0.000005",
            ],
            "How did fees in NZD change from Q1 2026 to Q2 2026?",
            "C3",
            "0.000015",
            "0.01",
        ),
        (
            "Regional balances",
            vec![
                "A: Account\tB: Currency\tC: 2025\tD: 2026",
                "A: المبيعات\tB: AED\tC: ٩٨٧٫٦٥\tD: ١٬٢٣٤٫٥٠",
                "A: الرسوم\tB: AED\tC: ۹۸۷٫۶۵\tD: (١٬٢٣٤٫٥٠)",
            ],
            "How did الرسوم in AED change from 2025 to 2026?",
            "D3",
            "(١٬٢٣٤٫٥٠)",
            "-2222.15",
        ),
        (
            "Revenue growth",
            vec![
                "A: Account\tB: Year\tC: Currency\tD: Scale\tE: Amount",
                "A: Returns\tB: FY2025\tC: EUR\tD: thousands\tE: 0.000003",
                "A: Returns\tB: FY2026\tC: EUR\tD: millions\tE: 0.000000004",
                "A: Returns\tB: FY2025\tC: USD\tD: thousands\tE: 0.000007",
            ],
            "What was the percentage change in returns in EUR from FY2025 to FY2026?",
            "E3",
            "0.000000004",
            "33.33",
        ),
        (
            "Renewal rate",
            vec![
                "A: Metric\tB: Period\tC: Unit\tD: Value",
                "A: Retention\tB: Q1 2026\tC: percent\tD: 88.125",
                "A: Retention\tB: Q2 2026\tC: fraction\tD: 0.89625",
            ],
            "How many percentage points did retention change from Q1 2026 to Q2 2026?",
            "D3",
            "0.89625",
            "1.50",
        ),
        (
            "Provisions",
            vec![
                "A: Account\tB: Year\tC: Currency\tD: Scale\tE: Amount",
                "A: Rebates\tB: FY2025\tC: USD\tD: thousands\tE: 2.125",
                "A: Rebates\tB: FY2026\tC: USD\tD: millions\tE: (0.00375)",
                "A: Rebates\tB: FY2026\tC: CAD\tD: millions\tE: (0.00375)",
            ],
            "How did rebates in USD change from FY2025 to FY2026?",
            "E3",
            "(0.00375)",
            "-5875.00",
        ),
    ] {
        let records = rows
            .iter()
            .enumerate()
            .map(|(i, text)| KnowledgeRecord {
                locator: format!(
                    "Row {} / A:{}",
                    i + 1,
                    openemployee_domain::calculation::column(text.matches('\t').count())
                ),
                text: (*text).into(),
            })
            .collect();
        store
            .publish_knowledge(
                &owner,
                source,
                0,
                KnowledgeDocument {
                    title: name.into(),
                    external_id: name.into(),
                    source_revision: "checked".into(),
                    authority: KnowledgeUse::Record,
                    url: None,
                    effective_from: None,
                    effective_until: None,
                    records,
                },
            )
            .await
            .unwrap();
        let anchor = store
            .search_knowledge(
                &owner,
                KnowledgeQuery {
                    query: name.into(),
                    collection_id: Some(source),
                    limit: None,
                },
            )
            .await
            .unwrap()
            .into_iter()
            .find(|hit| hit.title == name)
            .unwrap();
        let ask = |question: &str| {
            client.post(format!("{api}/table")).bearer_auth(&session)
            .json(&json!({"citation_id":anchor.citation_id,"request_id":Uuid::new_v4(),"question":question,"places":2}))
        };
        let draft: Value = ask(question)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(draft["cells"]["0"], cell);
        assert_eq!(draft["evidence"][0]["number"]["raw"], raw);
        assert_eq!(
            draft["evidence"][0]["number"]["offset"],
            rows[2].rfind(raw).unwrap()
        );
        assert_eq!(draft["evidence"][0]["passage"]["excerpt"], rows[2]);
        let steps = draft["preview_steps"].as_array().unwrap();
        assert_eq!(steps.last().unwrap()["display"], total);
        if name == "Credits" {
            assert_eq!(draft["cells"]["1"], "B4");
            assert_eq!(
                draft["specification"]["formula"]["steps"][0]["operator"],
                "subtract"
            );
        } else if name == "Allocations" {
            // Rounding each scaled amount first would yield 0.02, not 0.01.
            assert_eq!(draft["cells"]["1"], "E3");
            assert_eq!(draft["columns"]["0"]["text"], "Q2 2026");
            assert_eq!(draft["columns"]["1"]["text"], "Q1 2026");
            assert_eq!(steps[0]["display"], "0.02");
            assert_eq!(steps[1]["display"], "0.00");
            assert_eq!(steps[2]["numerator"], "1");
            assert_eq!(steps[2]["denominator"], "100");
        } else if name == "Revenue growth" {
            assert_eq!(draft["cells"]["1"], "E2");
            assert_eq!(draft["evidence"][1]["passage"]["excerpt"], rows[1]);
            assert_eq!(draft["evidence"][1]["number"]["raw"], "0.000003");
            assert_eq!(draft["columns"]["0"]["address"], "E1");
            assert_eq!(steps[0]["display"], "0.00");
            assert_eq!(steps[1]["display"], "0.00");
            assert_eq!(steps[2]["numerator"], "100");
            assert_eq!(steps[2]["denominator"], "3");
            assert_eq!(
                draft["specification"]["formula"]["steps"][2],
                json!({"operator":"percentage_change","arguments":[{"step":0},{"step":1}]})
            );
        } else if name == "Renewal rate" {
            assert_eq!(draft["cells"]["1"], "D2");
            assert_eq!(draft["evidence"][1]["passage"]["excerpt"], rows[1]);
            assert_eq!(draft["specification"]["output_unit"], "percentage_points");
            assert_eq!(
                draft["specification"]["formula"]["steps"],
                json!([
                    {"operator":"divide","arguments":[{"input":0},{"constant":"one"}]},
                    {"operator":"divide","arguments":[{"input":1},{"constant":"hundred"}]},
                    {"operator":"subtract","arguments":[{"step":0},{"step":1}]},
                    {"operator":"multiply","arguments":[{"step":2},{"constant":"hundred"}]}
                ])
            );
        } else if name == "Provisions" {
            assert_eq!(draft["cells"]["1"], "E2");
            assert_eq!(draft["evidence"][1]["passage"]["excerpt"], rows[1]);
            assert_eq!(draft["evidence"][1]["number"]["raw"], "2.125");
            assert_eq!(draft["columns"]["0"]["address"], "E1");
            assert_eq!(steps[0]["display"], "-3750.00");
            assert_eq!(steps[1]["display"], "2125.00");
            assert_eq!(
                draft["specification"]["formula"]["steps"],
                json!([
                    {"operator":"multiply","arguments":[{"input":0},{"constant":"million"}]},
                    {"operator":"multiply","arguments":[{"input":1},{"constant":"thousand"}]},
                    {"operator":"subtract","arguments":[{"step":0},{"step":1}]}
                ])
            );
        } else {
            assert_eq!(draft["columns"]["0"]["address"], "D1");
            assert_eq!(draft["columns"]["0"]["text"], "2026");
        }
        for missing in [
            "What was Café returns in kg for 2027?",
            "What was Café returns in KG for 2026?",
            "What was Café returns for 2026?",
            "How did adjustments in CAD change from 2025 to 2026?",
        ] {
            assert_eq!(
                ask(missing).send().await.unwrap().status(),
                StatusCode::BAD_REQUEST
            );
        }
        let url = format!("{api}/{}", draft["id"].as_str().unwrap());
        let proof: Value = client
            .post(format!("{url}/approve"))
            .bearer_auth(&session)
            .json(&json!({"digest":draft["digest"]}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(proof["steps"], draft["preview_steps"]);
        let reopened: Value = client
            .get(&url)
            .bearer_auth(&session)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reopened, proof);
        receipt = Some((url, anchor.citation_id));
    }
    let (url, anchor) = receipt.unwrap();
    let query = json!({"citation_id":anchor,"request_id":Uuid::new_v4(),
        "question":"What was rebates in USD for FY2026?","places":2});
    let pending: Value = client
        .post(format!("{api}/table"))
        .bearer_auth(&session)
        .json(&query)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(pending["preview_steps"][0]["display"], "-3750.00");
    store
        .set_collection_grant(&owner, source, 2, person.id, None)
        .await
        .unwrap();
    assert_eq!(
        client
            .get(url)
            .bearer_auth(&session)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .post(format!("{api}/table"))
            .bearer_auth(&session)
            .json(&query)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .post(format!("{api}/{}/approve", pending["id"].as_str().unwrap()))
            .bearer_auth(&session)
            .json(&json!({"digest":pending["digest"]}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM model_calls")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    server.abort();
}
