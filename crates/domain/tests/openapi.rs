use openemployee_domain::{Effect, Target, integrations::Segment, openapi::compile};
use serde_json::{Value, json};
use uuid::Uuid;

const DOCUMENT: &str = include_str!("../../../fixtures/openapi/invoice.json");

fn selection() -> Value {
    json!({
        "path":"/invoices/{invoice}","method":"patch","capability":"billing.reconcile",
        "resource_parameter":"invoice","body_arguments":["status"],
        "verification":{"kind":"readback","path":[{"kind":"literal","text":"invoices"},{"kind":"resource"}],
            "pointer":"/status","argument":"status"}
    })
}

#[test]
fn readback_uses_the_declared_get_on_the_same_record_without_extra_authority() {
    let spec: Value = serde_json::from_str(DOCUMENT).unwrap();
    let mut other = selection();
    other["verification"]["path"][0]["text"] = json!("customers");
    assert!(compile(&spec, serde_json::from_value(other).unwrap()).is_err());
    for get in [
        Value::Null,
        json!({"parameters":[{"name":"workspace","in":"query","required":true,"schema":{"type":"string"}}]}),
        json!({"parameters":[{"$ref":"#/components/parameters/other"}]}),
    ] {
        let mut changed = spec.clone();
        changed["paths"]["/invoices/{invoice}"]["get"] = get;
        assert!(compile(&changed, serde_json::from_value(selection()).unwrap()).is_err());
    }
}

#[test]
fn malformed_input_restrictions_do_not_expand_the_selection() {
    let spec: Value = serde_json::from_str(DOCUMENT).unwrap();
    for invalid in [json!([]), Value::Null, json!("matched")] {
        let mut changed = spec.clone();
        changed["paths"]["/invoices/{invoice}"]["patch"]["requestBody"]["content"]["application/json"]
            ["schema"]["properties"]["status"]["enum"] = invalid;
        assert!(compile(&changed, serde_json::from_value(selection()).unwrap()).is_err());
    }
}

#[test]
fn selected_inputs_keep_constants_and_refuse_unsupported_constraints() {
    let mut spec: Value = serde_json::from_str(DOCUMENT).unwrap();
    spec["openapi"] = json!("3.1.0");
    let shape = "/paths/~1invoices~1{invoice}/patch/requestBody/content/application~1json/schema";
    let status = format!("{shape}/properties/status");
    spec.pointer_mut(&status).unwrap()["const"] = json!("matched");
    spec.pointer_mut(&status).unwrap()["description"] = json!("Current state");
    let compile_status = |spec: &Value| compile(spec, serde_json::from_value(selection()).unwrap());
    let compiled = compile_status(&spec).unwrap();
    assert!(compiled.arguments["status"].accepts(&json!("matched")));
    assert!(!compiled.arguments["status"].accepts(&json!("needs_review")));
    for (field, value) in [
        ("const", json!("paid")),
        ("readOnly", json!(true)),
        ("pattern", json!("^needs_")),
        ("maxLength", json!(1)),
        ("allOf", json!([{"const":"needs_review"}])),
    ] {
        let mut changed = spec.clone();
        changed.pointer_mut(&status).unwrap()[field] = value;
        assert!(compile_status(&changed).is_err(), "{field}");
    }
    // An unrelated field does not affect the compiled, explicitly selected input.
    spec.pointer_mut(shape).unwrap()["properties"]["memo"] =
        json!({"type":"string","maxLength":90});
    assert_eq!(compile_status(&spec).unwrap(), compiled);
    spec.pointer_mut(shape).unwrap()["minProperties"] = json!(2);
    assert!(compile_status(&spec).is_err());
}

#[test]
fn required_bodies_cannot_be_omitted_even_if_no_individual_field_is_required() {
    let mut spec: Value = serde_json::from_str(DOCUMENT).unwrap();
    let request = &mut spec["paths"]["/invoices/{invoice}"]["patch"]["requestBody"];
    request["content"]["application/json"]["schema"]["required"] = json!([]);
    let mut selected = selection();
    selected["body_arguments"] = json!([]);
    selected["verification"] = json!({"kind":"receipt","pointer":"/receipt"});
    assert!(compile(&spec, serde_json::from_value(selected.clone()).unwrap()).is_err());
    spec["paths"]["/invoices/{invoice}"]["patch"]["requestBody"]["required"] = json!(false);
    assert!(compile(&spec, serde_json::from_value(selected).unwrap()).is_ok());
}

#[test]
fn selected_operation_keeps_scope_required_body_and_proof_contract() {
    let spec: Value = serde_json::from_str(DOCUMENT).unwrap();
    let compiled = compile(&spec, serde_json::from_value(selection()).unwrap()).unwrap();
    assert!(matches!(compiled.path[1], Segment::Resource));
    let mut effect = Effect {
        capability: "billing.reconcile".into(),
        target: Target {
            connection: Uuid::new_v4(),
            resource: "invoice-1".into(),
        },
        arguments: std::collections::BTreeMap::from([("status".into(), json!("matched"))]),
    };
    assert!(compiled.validate_effect(&effect).is_ok());
    effect.target.resource = "invoice-1/related".into();
    assert!(compiled.validate_effect(&effect).is_err());
    effect.target.resource = "invoice-1".into();
    effect.arguments.insert("status".into(), json!("paid"));
    assert!(compiled.validate_effect(&effect).is_err());

    let mut omitted = selection();
    omitted["body_arguments"] = json!([]);
    assert!(compile(&spec, serde_json::from_value(omitted).unwrap()).is_err());
    let mut remote = spec;
    remote["paths"]["/invoices/{invoice}"]["patch"]["requestBody"]["content"]["application/json"]
        ["schema"] = json!({"$ref":"https://example.com/schema.json"});
    assert!(compile(&remote, serde_json::from_value(selection()).unwrap()).is_err());
}
