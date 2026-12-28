use openemployee_domain::{
    Effect, RolePack,
    browser::{BrowserGuide, Form},
    integrations::Operation,
};
use serde_json::json;

#[test]
fn reserved_issue_publishers_cannot_be_recast_as_portal_forms() {
    use openemployee_domain::browser::{readback, valid_operation};
    for (action, allowed) in [
        ("invoice.reconcile", true),
        ("tracker.issue.create", false),
        ("tracker.linear.issue.create", false),
        ("tracker.linear.issue.comment", false),
        ("tracker.jira.cloud.issue.comment", false),
        ("tracker.jira.data_center.issue.comment", false),
        ("tracker.jira.cloud.issue.create", false),
        ("tracker.jira.data_center.issue.create", false),
        ("workspace.browser", false),
    ] {
        let mut role: RolePack =
            serde_json::from_str(include_str!("../../../fixtures/portal/role.json")).unwrap();
        if !role.capabilities.iter().any(|item| item == action) {
            role.capabilities.push(action.into());
        }
        role.browser_guides.push(BrowserGuide {
            duty: "match".into(),
            capability: action.into(),
            field: "status".into(),
            control: Default::default(),
            submit_labels: vec!["Record match".into()],
        });
        let mut operation: Operation =
            serde_json::from_str(include_str!("../../../fixtures/portal/operation.json")).unwrap();
        operation.capability = action.into();
        let effect: Effect = serde_json::from_value(json!({
            "capability":action,"arguments":{"status":"matched"},
            "target":{"connection":"00000000-0000-4000-8000-000000000001","resource":"1042"}
        }))
        .unwrap();
        assert_eq!(role.validate().is_ok(), allowed);
        assert_eq!(valid_operation(&operation), allowed);
        assert_eq!(
            role.browser_guides[0].matches_operation(&operation),
            allowed
        );
        assert_eq!(
            readback(&effect, &json!({"id":"1042","status":"matched"})).is_some(),
            allowed
        );
    }
}

#[test]
fn guide_cannot_change_the_approved_target_or_relax_verification() {
    let mut role: RolePack =
        serde_json::from_str(include_str!("../../../fixtures/roles/billing.json")).unwrap();
    let before = role.digest();
    let guide = BrowserGuide {
        duty: "match".into(),
        capability: "invoice.reconcile".into(),
        field: "status".into(),
        control: Default::default(),
        submit_labels: vec!["Save".into(), "Confirm match".into()],
    };
    role.browser_guides.push(guide.clone());
    assert!(role.validate().is_err());
    role.capabilities
        .extend(["workspace.browser".into(), guide.capability.clone()]);
    role.validate().unwrap();
    assert_ne!(role.digest(), before);
    let mut operation: Operation = serde_json::from_value(json!({
        "capability":"invoice.reconcile", "method":"post", "resource_depth":1,
        "path":[{"kind":"literal","text":"invoices"},{"kind":"resource"}],
        "body":{"status":{"$arg":"status"}}, "arguments":{"status":{"kind":"text","required":true}},
        "verification":{"kind":"readback","path":[{"kind":"literal","text":"records"},{"kind":"resource"}],"pointer":"/status","argument":"status"}
    })).unwrap();
    operation.validate().unwrap();
    assert!(guide.matches_operation(&operation));
    operation.body.insert("amount".into(), json!(10));
    assert!(!guide.matches_operation(&operation));
    let path = "/invoices/1";
    let form = Form {
        action: path.into(),
        field: "status".into(),
        submit_label: "Confirm match".into(),
        choices: None,
        date: None,
        count: None,
    };
    assert!(guide.select(path, std::slice::from_ref(&form)).is_some());
    assert!(
        guide
            .select("/invoices/2", std::slice::from_ref(&form))
            .is_none()
    );
    assert!(guide.select(path, &[form.clone(), form]).is_none());
}

#[test]
fn a_choice_needs_a_bound_code_and_one_current_control() {
    let legacy = json!({
        "duty":"match","capability":"invoice.reconcile","field":"status",
        "submit_labels":["Confirm match","Record match"]
    });
    let text: BrowserGuide = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(&text).unwrap(), legacy);
    let mut choice = legacy;
    choice["control"] = json!("single_choice");
    let guide: BrowserGuide = serde_json::from_value(choice.clone()).unwrap();
    choice["choices"] = json!(["pending", "matched"]);
    assert!(serde_json::from_value::<BrowserGuide>(choice).is_err());
    let mut op: Operation =
        serde_json::from_str(include_str!("../../../fixtures/portal/operation.json")).unwrap();
    assert!(guide.matches_operation(&op));
    op.arguments.get_mut("status").unwrap().allowed.clear();
    assert!(!guide.matches_operation(&op));
    assert!(text.matches_operation(&op));
    let effect: Effect = serde_json::from_value(json!({
        "capability":"invoice.reconcile","arguments":{"status":"matched"},
        "target":{"connection":"00000000-0000-4000-8000-000000000001","resource":"1042"}
    }))
    .unwrap();
    let path = "/invoices/1042";
    let form = Form {
        action: path.into(),
        field: "status".into(),
        submit_label: "Record match".into(),
        choices: Some(vec!["pending".into(), "matched".into()]),
        date: None,
        count: None,
    };
    assert!(guide.matches_effect(path, std::slice::from_ref(&form), &effect));
    assert!(!text.matches_effect(path, std::slice::from_ref(&form), &effect));
    for alternatives in [
        None,
        Some(vec!["matched"]),
        Some(vec!["rejected", "pending"]),
        Some(vec!["matched", "matched"]),
        Some(vec!["matched", "bad code"]),
    ] {
        let mut other = form.clone();
        other.choices = alternatives.map(|v| v.into_iter().map(String::from).collect());
        assert!(!guide.matches_effect(path, std::slice::from_ref(&other), &effect));
        assert!(!guide.matches_effect(path, &[other, form.clone()], &effect));
    }
}

#[test]
fn delivery_date_requires_the_right_record_a_real_day_and_the_current_window() {
    use openemployee_domain::browser::{Control, DateRange};
    let guide = BrowserGuide {
        duty: "schedule".into(),
        capability: "order.delivery.set".into(),
        field: "delivery_date".into(),
        control: Control::Date,
        submit_labels: vec!["Save delivery date".into(), "Confirm arrival".into()],
    };
    let mut op: Operation = serde_json::from_str(include_str!(
        "../../../fixtures/portal/delivery-operation.json"
    ))
    .unwrap();
    op.validate().unwrap();
    assert!(guide.matches_operation(&op));
    let effect: Effect = serde_json::from_value(json!({
        "capability":"order.delivery.set", "arguments":{"delivery_date":"2028-02-29"},
        "target":{"connection":"00000000-0000-4000-8000-000000000001","resource":"1042"}
    }))
    .unwrap();
    let path = "/orders/1042";
    let page = |min: &str, max: &str| Form {
        action: path.into(),
        field: guide.field.clone(),
        submit_label: "Confirm arrival".into(),
        choices: None,
        count: None,
        date: Some(DateRange {
            min: min.into(),
            max: max.into(),
        }),
    };
    let day = page("2028-02-29", "2028-02-29");
    let forms = std::slice::from_ref(&day);
    assert!(guide.matches_effect(path, forms, &effect));
    assert!(!guide.matches_effect("/orders/1043", forms, &effect));
    for invalid in [
        "2027-02-29",
        "2028-2-29",
        "0000-01-01",
        "2028-02-29T12:00:00Z",
    ] {
        op.arguments.get_mut("delivery_date").unwrap().allowed = vec![json!(invalid)];
        assert!(!guide.matches_operation(&op));
        let mut changed = effect.clone();
        changed
            .arguments
            .insert("delivery_date".into(), json!(invalid));
        assert!(!guide.matches_effect(path, &[page("0001-01-01", "9999-12-31")], &changed));
    }
    op.arguments
        .get_mut("delivery_date")
        .unwrap()
        .allowed
        .clear();
    assert!(!guide.matches_operation(&op));
    for wrong in [
        page("2028-02-01", "2028-02-28"),
        page("2028-03-01", "2028-03-05"),
        page("2028-02-29", "2028-02-30"),
        page("2028-03-01", "2028-01-01"),
        Form {
            date: None,
            ..day.clone()
        },
        Form {
            choices: Some(vec!["2028-02-29".into(), "2028-03-01".into()]),
            ..day.clone()
        },
    ] {
        assert!(!guide.matches_effect(path, std::slice::from_ref(&wrong), &effect));
        assert!(!guide.matches_effect(path, &[day.clone(), wrong], &effect));
    }
    for control in [Control::Text, Control::SingleChoice] {
        let old = BrowserGuide {
            control,
            ..guide.clone()
        };
        assert!(!old.matches_effect(path, forms, &effect));
    }
}

#[test]
fn a_count_is_one_allowed_integer_inside_the_current_inclusive_bounds() {
    use openemployee_domain::browser::{Control, CountRange, readback};
    let guide = BrowserGuide {
        duty: "count".into(),
        capability: "stock.count.set".into(),
        field: "quantity".into(),
        control: Control::Count,
        submit_labels: vec!["Save count".into(), "Record count".into()],
    };
    let mut op:Operation=serde_json::from_value(json!({
        "capability":guide.capability,"method":"post","resource_depth":1,
        "path":[{"kind":"literal","text":"stock"},{"kind":"resource"}],
        "body":{"quantity":{"$arg":"quantity"}},
        "arguments":{"quantity":{"kind":"integer","required":true,"allowed":[0,42,1000000]}},
        "verification":{"kind":"readback","path":[{"kind":"literal","text":"counts"},{"kind":"resource"}],
                        "argument":"quantity","pointer":"/quantity"}
    })).unwrap();
    op.validate().unwrap();
    let mut effect: Effect = serde_json::from_value(json!({"capability":guide.capability,
       "target":{"connection":"00000000-0000-4000-8000-000000000001","resource":"1042"},
       "arguments":{"quantity":42}}))
    .unwrap();
    let path = "/stock/1042";
    let form = |min, max| Form {
        action: path.into(),
        field: guide.field.clone(),
        submit_label: "Record count".into(),
        date: None,
        choices: None,
        count: Some(CountRange { min, max }),
    };
    assert!(guide.matches_operation(&op));
    for value in [0_u32, 42, 1_000_000] {
        effect.arguments.insert("quantity".into(), json!(value));
        op.validate_effect(&effect).unwrap();
        assert!(guide.matches_effect(path, &[form(value, value)], &effect));
        assert_eq!(
            readback(
                &effect,
                &json!({"id":"1042","quantity":value,"private":"not proof"})
            ),
            Some(json!({"id":"1042","quantity":value}))
        );
    }
    for value in [json!(-1), json!("42"), json!(1.25), json!(1_000_001)] {
        effect.arguments.insert("quantity".into(), value);
        assert!(!guide.matches_effect(path, &[form(0, 1_000_000)], &effect));
    }
    effect.arguments.insert("quantity".into(), json!(42));
    for changed in [
        form(0, 41),
        form(43, 99),
        form(100, 0),
        form(0, 1_000_001),
        Form {
            choices: Some(vec!["42".into(), "17".into()]),
            ..form(0, 60)
        },
    ] {
        assert!(!guide.matches_effect(path, std::slice::from_ref(&changed), &effect));
        assert!(!guide.matches_effect(path, &[changed, form(0, 60)], &effect));
    }
    for control in [Control::Date, Control::SingleChoice, Control::Text] {
        let other = BrowserGuide {
            control,
            ..guide.clone()
        };
        assert!(!other.matches_operation(&op));
        assert!(!other.matches_effect(path, &[form(0, 60)], &effect));
    }
    for values in [
        vec![],
        vec![json!(42); 17],
        vec![json!("42")],
        vec![json!(-1)],
        vec![json!(1.5)],
        vec![json!(1_000_001)],
    ] {
        op.arguments.get_mut("quantity").unwrap().allowed = values;
        assert!(!guide.matches_operation(&op));
    }
}
