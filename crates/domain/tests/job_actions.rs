use openemployee_domain::{
    Effect, Target,
    presets::{Preset, jobs},
};
use serde_json::{Value, json};
use uuid::Uuid;

fn allowed(preset: Preset, capability: &str, target: &str, arguments: Value) -> bool {
    let op = preset
        .operations()
        .into_iter()
        .find(|op| op.capability == capability)
        .unwrap();
    let effect = Effect {
        capability: capability.into(),
        target: Target {
            connection: Uuid::new_v4(),
            resource: target.into(),
        },
        arguments: serde_json::from_value(arguments).unwrap(),
    };
    op.validate_effect(&effect).is_ok() && jobs::validate(preset.provider(), &op, &effect).is_ok()
}

#[test]
fn mediawiki_amendment_is_one_unambiguous_reviewed_plain_text_change() {
    use jobs::mediawiki as wiki;
    let preset = Preset::Mediawiki;
    for op in preset.operations() {
        op.validate().unwrap();
    }
    let w = json!({"wiki_id":"companywiki","actor_id":9,"actor_name":"Docs bot",
        "conditional_updates_verified":true});
    let read = json!({"workflow":w});
    assert!(allowed(preset, wiki::READ, "0/34", read.clone()));
    for resource in ["0/034", "0/0", "0/34/7", "0/34|67", "1/34", "0/4294967296"] {
        assert!(
            !allowed(preset, wiki::READ, resource, read.clone()),
            "{resource}"
        );
    }
    let args = json!({"workflow":w,"page_title":"Handover","revision":108,
        "original":"Review on Monday.\nOwner: Jos\u{e9}.","before":"Monday","after":"Tuesday"});
    let accepted = |a| allowed(preset, wiki::AMEND, "0/34", a);
    assert!(accepted(args.clone()));
    for (path, value) in [
        ("/before", json!("Friday")),
        ("/before", json!(" ")),
        ("/after", json!("Monday")),
        ("/after", json!("x".repeat(513))),
        ("/after", json!("as\u{202e}df")),
        ("/original", json!("Monday through Monday")),
        ("/revision", json!(0)),
        ("/revision", json!(-1)),
        ("/revision", json!(4294967296_u64)),
        ("/page_title", json!(" ")),
        ("/workflow/actor_id", json!(0)),
        ("/workflow/actor_name", json!("User\nOther")),
        ("/workflow/conditional_updates_verified", json!(false)),
    ] {
        let mut altered = args.clone();
        *altered.pointer_mut(path).unwrap() = value;
        assert!(!accepted(altered), "{path}");
    }
    let mut altered = args.clone();
    altered["original"] = json!("aaa");
    altered["before"] = json!("aa");
    assert!(!accepted(altered));
    let mut altered = args.clone();
    altered["text"] = json!("unreviewed body");
    assert!(!accepted(altered));
    let mut grant: openemployee_domain::Grant = serde_json::from_value(json!({
        "capability":wiki::AMEND,"connection":Uuid::new_v4(),"resource":"0/34",
        "require_review":true,"arguments":{"workflow":[w]}
    }))
    .unwrap();
    assert!(wiki::valid_grant(&grant));
    grant.require_review = false;
    assert!(!wiki::valid_grant(&grant));
    grant.require_review = true;
    grant.include_children = true;
    assert!(!wiki::valid_grant(&grant));
    grant.include_children = false;
    grant.arguments.get_mut("workflow").unwrap().push(w);
    assert!(!wiki::valid_grant(&grant));
    let e: Effect = serde_json::from_value(json!({"capability":wiki::AMEND,
        "target":{"resource":"0/34","connection":grant.connection},"arguments":args}))
    .unwrap();
    assert!(jobs::validate("custom", &preset.operations()[1], &e).is_err());
    let attempt = Uuid::new_v4();
    assert!(wiki::receipt(&e, attempt, 108).is_none());
    let receipt = wiki::receipt(&e, attempt, 113).unwrap();
    assert_eq!(
        receipt["sha256"],
        openemployee_domain::sha256("Review on Tuesday.\nOwner: Jos\u{e9}.".as_bytes())
    );
    assert!(wiki::valid_receipt(&e, attempt, &receipt));
    assert!(!wiki::valid_receipt(&e, Uuid::new_v4(), &receipt));
}

#[test]
fn testrail_retest_is_read_only_for_one_distinct_pair_of_runs() {
    let preset = Preset::Testrail;
    let operations = preset.operations();
    let [op] = operations.as_slice() else {
        panic!("one scoped read")
    };
    op.validate().unwrap();
    assert_eq!(op.effect_kind(), openemployee_domain::EffectKind::Read);
    let args = json!({"comparison":{
        "reader":8,"original_tester":10,"retest_tester":12,
        "original_build":"run-1512","fixed_build":"run-1515","defect":"P-321",
        "cases":[9,12],"config_ids":[36]}});
    let accepted = |target, v| allowed(preset, "qa.retest.record", target, v);
    assert!(accepted("1/4/8/16", args.clone()));
    for target in [
        "1/4/8/8",
        "1/4/8",
        "1/04/8/16",
        "1/4/0/16",
        "1/4/8/16&offset=1",
    ] {
        assert!(!accepted(target, args.clone()), "{target}");
    }
    for (name, wrong) in [
        ("cases", json!([])),
        ("cases", json!([9, 9])),
        ("cases", json!([9, 0])),
        ("cases", json!((1..52).collect::<Vec<_>>())),
        ("config_ids", json!([7, 7])),
        ("fixed_build", json!("RUN-1512")),
        ("retest_tester", json!(10)),
        ("reader", json!(12)),
        ("defect", json!("P-321,P-1")),
        ("status_id", json!(1)),
    ] {
        let mut v = args.clone();
        v["comparison"][name] = wrong;
        assert!(!accepted("1/4/8/16", v), "{name}");
    }
}

#[test]
fn airtable_risk_changes_need_one_field_pair_and_the_read_marker() {
    let preset = Preset::Airtable;
    for op in preset.operations() {
        op.validate().unwrap();
    }
    let target = "app00000000000001/tbl00000000000002/rec00000000000003";
    let transition = json!({"actor":"usr00000000000001","table":"Delivery",
        "title":{"id":"fld00000000000001","name":"Title"},
        "risk":{"id":"fld00000000000002","name":"Risk"},
        "marker":{"id":"fld00000000000003","name":"Marker"},
        "edited":{"id":"fld00000000000004","name":"Last changed"},
        "editor":{"id":"fld00000000000005","name":"Changed by"},
        "from":{"id":"sel00000000000001","name":"On track"},
        "to":{"id":"sel00000000000002","name":"At risk"}});
    let read = json!({"transition":transition});
    assert!(allowed(preset, "project.task.read", target, read.clone()));
    for bad in [
        "app1/tbl2/rec3",
        "app00000000000001/Tasks/rec00000000000003",
        "app00000000000001/tbl00000000000002/rec0000000000000'",
    ] {
        assert!(!allowed(preset, "project.task.read", bad, read.clone()));
    }
    let proof = Uuid::new_v4();
    let mut args = json!({"transition":transition,"proof":proof,"title":"Project A",
        "previous_time":"2026-02-02T10:15:00Z","previous_actor":"usr00000000000002",
        "created_time":"2026-02-02T09:15:00Z","schema_sha256":"a".repeat(64),
        "fields":{"fld00000000000002":"At risk","fld00000000000003":format!("oe-risk-{proof}")}});
    let accepted = |a| allowed(preset, "project.risk.update", target, a);
    assert!(accepted(args.clone()));
    for (path, v) in [
        ("/proof", json!(Uuid::new_v4())),
        ("/fields/fld00000000000002", json!("Delayed")),
        ("/fields/fld00000000000003", json!("unbound")),
        ("/transition/to/id", transition["from"]["id"].clone()),
        ("/transition/risk/id", transition["title"]["id"].clone()),
        ("/transition/marker/name", json!("rIsK")),
        ("/previous_actor", json!("Other")),
    ] {
        let mut changed = args.clone();
        *changed.pointer_mut(path).unwrap() = v;
        assert!(!accepted(changed), "{path}");
    }
    args["fields"]["Notes"] = json!("unapproved");
    assert!(!accepted(args));
}

#[test]
fn notion_review_can_only_set_an_existing_bound_status_by_id() {
    let preset = Preset::Notion;
    for op in preset.operations() {
        op.validate().unwrap();
    }
    let workflow = json!({"workspace_id":"00000000-0000-4000-8000-000000000001",
        "bot_id":"00000000-0000-4000-8000-000000000002","database_id":"00000000-0000-4000-8000-000000000003",
        "property_id":"f%5C%5C%3Ap","property_name":"Review",
        "from":{"id":"00000000-0000-4000-8000-000000000004","name":"Draft",
            "group_id":"00000000-0000-4000-8000-000000000005","group_name":"To-do"},
        "to":{"id":"00000000-0000-4000-8000-000000000006","name":"Ready for review",
            "group_id":"00000000-0000-4000-8000-000000000007","group_name":"In progress"}});
    let target = "00000000-0000-4000-8000-000000000008/00000000-0000-4000-8000-000000000009";
    let read = json!({"workflow":workflow});
    assert!(allowed(preset, "knowledge.page.read", target, read.clone()));
    for wrong in [
        "source/page",
        "00000000-0000-4000-8000-000000000008",
        &format!("{target}/drafts"),
    ] {
        assert!(!allowed(preset, "knowledge.page.read", wrong, read.clone()));
    }
    let mut args = json!({"workflow":workflow,"properties":{"f%5C%5C%3Ap":{"status":{"id":workflow["to"]["id"]}}},
        "page_title":"Review access","schema_sha256":"a".repeat(64),"previous_editor":workflow["bot_id"],
        "previous_time":"2026-03-15T10:00:00Z"});
    let accepted = |v| allowed(preset, "knowledge.page.review", target, v);
    assert!(accepted(args.clone()));
    for (path, value) in [
        (
            "/properties/f%5C%5C%3Ap/status/id",
            workflow["from"]["id"].clone(),
        ),
        ("/workflow/to", workflow["from"].clone()),
        ("/workflow/property_id", json!("other")),
        ("/workflow/workspace_id", Value::Null),
        ("/previous_editor", json!("guest")),
        ("/previous_time", json!("recently")),
        ("/schema_sha256", json!("unknown")),
    ] {
        let mut v = args.clone();
        *v.pointer_mut(path).unwrap() = value;
        assert!(!accepted(v), "{path}");
    }
    args["properties"]["Title"] = json!({"title":[]});
    assert!(!accepted(args));
}

#[test]
fn confluence_review_is_one_exact_comparison_not_page_or_arbitrary_metadata_access() {
    let preset = Preset::Confluence;
    for op in preset.operations() {
        op.validate().unwrap();
    }
    for bad in [
        "0/34",
        "11/0034",
        "11/trash",
        "11/34/archive",
        "34",
        "11/9999999999999999999",
    ] {
        assert!(!allowed(preset, "knowledge.page.read", bad, json!({})));
    }
    let input = json!({"page_title":"Account export","property_id":"87","previous_version":7,"new_version":8,
        "previous_review":{"result":"unreviewed"},"review":{"result":"needs_revision","reference":"REV-14",
        "page_version":11,"storage_sha256":"a".repeat(64)}});
    let accepted = |value| allowed(preset, "knowledge.page.review", "12/34", value);
    assert!(accepted(input.clone()));
    for (path, wrong) in [
        ("/property_id", json!("../other")),
        ("/new_version", json!(7)),
        ("/new_version", json!(9)),
        ("/previous_version", json!(-1)),
        ("/page_title", json!("")),
        ("/review/result", json!("approved")),
        ("/review/reference", json!("https://example.com")),
        ("/review/storage_sha256", json!("unverified")),
        ("/review/page_version", json!(0)),
    ] {
        let mut edit = input.clone();
        *edit.pointer_mut(path).unwrap() = wrong;
        assert!(!accepted(edit), "{path}");
    }
    for path in ["", "/review", "/previous_review"] {
        let mut edit = input.clone();
        edit.pointer_mut(path).unwrap()["body"] = json!("unrelated");
        assert!(!accepted(edit));
    }
    let mut unchanged = input.clone();
    unchanged["previous_review"] = input["review"].clone();
    assert!(!accepted(unchanged));
}

#[test]
fn clickup_requires_native_task_scope_and_bounded_effort() {
    let target = "321/765/9hx";
    let preset = Preset::Clickup;
    for op in preset.operations() {
        op.validate().unwrap();
    }
    for invalid in [
        "321/765",
        "321/0/9hx",
        "001/765/9hx",
        "321/765/PRJ-1",
        "321/765/9hx/member",
        "321/765/bulk",
    ] {
        assert!(!allowed(preset, "project.task.read", invalid, json!({})));
    }
    let assignment = json!({"assignee":38,"estimate_ms":3_600_000,"updated_ms":1_730_000_000_123_i64,"status_id":"p321_Status"});
    assert!(allowed(
        preset,
        "project.task.assign",
        target,
        assignment.clone()
    ));
    for (field, bad) in [
        ("assignee", json!(0)),
        ("assignee", json!("38")),
        ("assignee", json!(2_147_483_648_i64)),
        ("estimate_ms", json!(0)),
        ("estimate_ms", json!(910_000)),
        ("estimate_ms", json!(29_700_000)),
        ("updated_ms", json!(-1)),
        ("status_id", json!("")),
        ("status", json!("done")),
        ("assignees", json!({"rem":[38]})),
        ("due_date", json!(1_800_000_000_000_i64)),
    ] {
        let mut args = assignment.clone();
        args[field] = bad;
        assert!(
            !allowed(preset, "project.task.assign", target, args),
            "{field}"
        );
    }
    let mut update = assignment;
    update["previous_estimate_ms"] = json!(3_600_000);
    assert!(!allowed(
        preset,
        "project.task.estimate",
        target,
        update.clone()
    ));
    update["estimate_ms"] = json!(28_800_000);
    assert!(allowed(
        preset,
        "project.task.estimate",
        target,
        update.clone()
    ));
    update["previous_estimate_ms"] = json!(0);
    assert!(allowed(preset, "project.task.estimate", target, update));
}

#[test]
fn freshdesk_requires_an_exact_group_ticket_and_one_reviewable_transition() {
    let preset = Preset::Freshdesk;
    for op in preset.operations() {
        op.validate().unwrap();
    }
    for id in [
        "42",
        "0/52",
        "04/52",
        "4/0",
        "4/52/notes",
        "4/bulk_update",
        "4/52:send",
    ] {
        assert!(!allowed(preset, "support.case.read", id, json!({})));
    }
    let mut args = json!({"responder_id":38,"updated_at":"2026-12-10T14:00:00Z"});
    assert!(allowed(preset, "support.case.assign", "4/52", args.clone()));
    for (name, value) in [
        ("responder_id", json!(0)),
        ("responder_id", json!("38")),
        ("updated_at", json!("latest")),
        ("group_id", json!(5)),
        ("status", json!(3)),
        ("description", json!("replacement")),
    ] {
        let mut extra = args.clone();
        extra[name] = value;
        assert!(!allowed(preset, "support.case.assign", "4/52", extra));
    }
    for status in [1, 2, 3, 4, 5, 6] {
        args["status"] = json!(status);
        assert_eq!(
            allowed(preset, "support.case.pending", "4/52", args.clone()),
            status == 3
        );
    }
}

#[test]
fn crm_effects_bind_exact_record_types_versions_recipients_and_single_fields() {
    let opportunity = "006Ab000001XYzaIAG";
    let user = "005Ab000001PqaRIAS";
    for id in [
        user,
        "006Ab000001XYza",
        "006Ab000001XYzaIAS",
        "006Ab000001XYzaIAG/Name",
    ] {
        assert!(!allowed(
            Preset::Salesforce,
            "crm.opportunity.read",
            id,
            json!({})
        ));
    }
    for id in ["0", "00071", "-1", "batch", "12/merge", "me"] {
        assert!(!allowed(
            Preset::Hubspot,
            "crm.opportunity.read",
            id,
            json!({})
        ));
    }
    for (preset, id, prior, owner, stamp) in [
        (
            Preset::Salesforce,
            opportunity,
            "005Ab000001PqaSIAS",
            user,
            "2026-03-15T10:00:00.000+0000",
        ),
        (
            Preset::Hubspot,
            "701",
            "unassigned",
            "901",
            "2026-03-15T10:00:00Z",
        ),
    ] {
        for operation in preset.operations() {
            operation.validate().unwrap();
        }
        let assign = json!({"previous_owner":prior,"owner":owner,"updated_at":stamp});
        assert!(allowed(
            preset,
            "crm.opportunity.assign",
            id,
            assign.clone()
        ));
        for (key, value) in [
            ("owner", json!(prior)),
            ("owner", json!(opportunity)),
            ("updated_at", json!("yesterday")),
            ("previous_owner", json!("sales-team")),
            ("discount", json!(12)),
            ("amount", json!(0)),
        ] {
            let mut changed = assign.clone();
            changed[key] = value;
            assert!(!allowed(preset, "crm.opportunity.assign", id, changed));
        }
        let date = |d| {
            allowed(
                preset,
                "crm.forecast.update",
                id,
                json!({
            "previous_close_date":"2027-01-30","close_date":d,"updated_at":stamp}),
            )
        };
        assert!(date("2028-02-29"));
        for bad in [
            "2027-02-29",
            "2027-2-03",
            "2027-01-30",
            "0000-01-01",
            "2027-05-31T12:00Z",
        ] {
            assert!(!date(bad));
        }
        assert!(allowed(
            preset,
            "crm.order.handoff",
            id,
            json!({
            "order":"SO-77","handoff":"F-81","updated_at":stamp})
        ));
        assert!(!allowed(
            preset,
            "crm.order.handoff",
            id,
            json!({
            "order":"SO-77","handoff":"https://example.org","updated_at":stamp})
        ));
        assert!(!allowed(
            preset,
            "crm.order.handoff",
            id,
            json!({
            "order":"SO-77","handoff":"F-81","updated_at":stamp,"stage":"won"})
        ));
    }
}

#[test]
fn public_response_binds_one_agent_requester_and_comment_without_substitutions() {
    use jobs::zendesk_reply as reply;
    let preset = Preset::Zendesk;
    let op = preset
        .operations()
        .into_iter()
        .find(|o| o.capability == reply::REPLY)
        .unwrap();
    op.validate().unwrap();
    let workflow = json!({"agent_id":481,"requester_id":291,"public_audience_verified":true});
    let args = json!({"workflow":workflow,"updated_stamp":"2026-03-15T10:00:00Z","body":"Thank you for the update."});
    assert!(allowed(preset, reply::REPLY, "31/317", args.clone()));
    for resource in ["317", "031/317", "31/317/5", "31/9007199254740992"] {
        assert!(!allowed(preset, reply::REPLY, resource, args.clone()));
    }
    for body in [
        " ",
        "Hello {{ticket.requester.name}}",
        "<a>text</a>",
        "@agent",
        "one\nanother",
        "abc\u{202e}def",
    ] {
        let mut changed = args.clone();
        changed["body"] = json!(body);
        assert!(!allowed(preset, reply::REPLY, "31/317", changed));
    }
    for (field, value) in [
        ("requester_id", json!(481)),
        ("agent_id", json!(0)),
        ("public_audience_verified", json!(false)),
        ("cc", json!([])),
    ] {
        let mut changed = args.clone();
        changed["workflow"][field] = value;
        assert!(!allowed(preset, reply::REPLY, "31/317", changed));
    }
    let effect = Effect {
        capability: reply::REPLY.into(),
        target: Target {
            connection: Uuid::new_v4(),
            resource: "31/317".into(),
        },
        arguments: serde_json::from_value(args).unwrap(),
    };
    let attempt = Uuid::new_v4();
    let mut receipt = reply::receipt(&effect, attempt, 80, 81, "2026-03-15T10:00:01Z").unwrap();
    assert!(reply::valid_receipt(&effect, attempt, &receipt));
    assert!(!reply::valid_receipt(&effect, Uuid::new_v4(), &receipt));
    assert!(reply::receipt(&effect, attempt, 80, 81, "2026-03-15T10:00:00Z").is_none());
    receipt["body"] = json!("unexpected");
    assert!(!reply::valid_receipt(&effect, attempt, &receipt));
}

#[test]
fn zendesk_status_binds_one_organization_and_ticket_without_mutation_arguments() {
    let preset = Preset::Zendesk;
    let op = preset
        .operations()
        .into_iter()
        .find(|op| op.capability == jobs::ZENDESK_STATUS)
        .unwrap();
    op.validate().unwrap();
    assert_eq!(op.effect_kind(), openemployee_domain::EffectKind::Read);
    assert!(allowed(preset, &op.capability, "31/317", json!({})));
    for id in [
        "317",
        "31",
        "0/317",
        "31/0317",
        "31/317/9",
        "31/0",
        "31/show_many",
        "31/+317",
        "31/317?include=comments",
    ] {
        assert!(!allowed(preset, &op.capability, id, json!({})), "{id}");
    }
    for args in [
        json!({"status":"closed"}),
        json!({"comment":{"public":true}}),
    ] {
        assert!(!allowed(preset, &op.capability, "31/317", args));
    }
}

#[test]
fn reject_collection_routes_and_unrelated_effects_on_otherwise_valid_records() {
    assert!(!allowed(
        Preset::Zendesk,
        "support.case.read",
        "show_many",
        json!({})
    ));
    assert!(!allowed(
        Preset::Zendesk,
        "support.case.classify",
        "42",
        json!({
            "priority":"high","updated_stamp":"2026-01-01T00:00:00Z","comment":{"body":"unauthorized"}
        })
    ));
    assert!(!allowed(
        Preset::Quickbooks,
        "accounting.invoice.annotate",
        "127",
        json!({
            "sync_token":"0","reference":"OE-REMIT-72","Balance":0
        })
    ));
    assert!(!allowed(
        Preset::Stripe,
        "payment.intent.link",
        "pi_P123",
        json!({
            "currency":"usd","amount_received":2000,"invoice":"INV-72","livemode":false,"capture":true
        })
    ));
    assert!(!allowed(
        Preset::Personio,
        "hr.profile.preferred_name",
        "5005",
        json!({
            "preferred_name":"Rae","updated_at":"2026-01-01T00:00:00Z","email":"other@example.invalid"
        })
    ));
    assert!(!allowed(
        Preset::Kubernetes,
        "reliability.deployment.link",
        "checkout/api",
        json!({
            "uid":"d97fd341-b8f9-4e9d-94f8-fb067ece6a22","version":"178","incident":"INC-29",
            "spec":{"replicas":0}
        })
    ));
}

#[test]
fn reject_ambiguous_identities_and_malformed_financial_inputs() {
    for id in ["pi_A_secret_9", "pi_", "pi_9/cancel", "ch_A", "pi_A:cancel"] {
        assert!(
            !allowed(Preset::Stripe, "payment.intent.read", id, json!({})),
            "{id}"
        );
    }
    for (field, value) in [
        ("amount_received", json!(0)),
        ("amount_received", json!(1.01)),
        ("currency", json!("USD")),
        ("invoice", json!("")),
        ("livemode", json!("false")),
    ] {
        let mut proposed =
            json!({"currency":"usd","amount_received":2000,"invoice":"INV-72","livemode":false});
        proposed[field] = value;
        assert!(
            !allowed(Preset::Stripe, "payment.intent.link", "pi_P123", proposed),
            "{field}"
        );
    }
    assert!(!allowed(
        Preset::Gitlab,
        "development.issue.assign",
        "42/9",
        json!({
            "issue_id":3358,"assignee":0,"updated_at":"2026-01-01T00:00:00Z"
        })
    ));
    assert!(!allowed(
        Preset::Asana,
        "project.task.assign",
        "301",
        json!({
            "assignee":"me","modified_at":"2026-01-01T00:00:00Z"
        })
    ));
    assert!(!allowed(
        Preset::Personio,
        "hr.employment.read",
        "me/1",
        json!({})
    ));
    assert!(!allowed(
        Preset::Kubernetes,
        "reliability.deployment.read",
        "checkout/other/pods",
        json!({})
    ));
}
