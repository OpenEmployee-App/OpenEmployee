use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Effect, Error,
    integrations::{ArgType, Argument, Method, Operation, Segment, Verification},
    valid_id,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub path: String,
    pub method: Method,
    pub capability: String,
    #[serde(default)]
    pub resource_parameter: Option<String>,
    #[serde(default)]
    pub query_arguments: BTreeSet<String>,
    #[serde(default)]
    pub body_arguments: BTreeSet<String>,
    pub verification: Verification,
}

fn inline(value: &Value) -> bool {
    match value {
        Value::Object(fields) => !fields.contains_key("$ref") && fields.values().all(inline),
        Value::Array(items) => items.iter().all(inline),
        _ => true,
    }
}

// A compiled operation no longer carries the source document. Do not turn
// restrictions the broker cannot enforce into unrestricted model inputs.
fn input_schema(schema: &Value, supported: &[&str]) -> Result<(), Error> {
    let fields = schema
        .as_object()
        .ok_or(Error::Invalid("OpenAPI input schema"))?;
    for name in fields.keys() {
        if !supported.contains(&name.as_str())
            && !name.starts_with("x-")
            && !matches!(
                name.as_str(),
                "title"
                    | "description"
                    | "example"
                    | "examples"
                    | "default"
                    | "deprecated"
                    | "externalDocs"
                    | "xml"
                    | "$comment"
                    | "nullable"
                    | "writeOnly"
                    | "readOnly"
            )
        {
            return Err(Error::Invalid("unsupported OpenAPI input constraint"));
        }
    }
    if fields.get("readOnly").is_some_and(|v| v != false) {
        return Err(Error::Invalid("read-only OpenAPI input"));
    }
    Ok(())
}

fn argument(schema: &Value) -> Result<Argument, Error> {
    input_schema(schema, &["type", "enum", "const"])?;
    let kind = match schema["type"].as_str() {
        Some("string") => ArgType::Text,
        Some("integer") => ArgType::Integer,
        Some("boolean") => ArgType::Boolean,
        _ => return Err(Error::Invalid("OpenAPI scalar argument schema")),
    };
    let allowed = match schema.get("enum") {
        None => Vec::new(),
        Some(Value::Array(values)) if !values.is_empty() && values.len() <= 128 => values.clone(),
        Some(_) => return Err(Error::Invalid("OpenAPI enum")),
    };
    let mut rule = Argument {
        kind,
        required: true,
        allowed,
    };
    if !rule.allowed.iter().all(|value| rule.accepts(value)) {
        return Err(Error::Invalid("OpenAPI enum"));
    }
    if let Some(value) = schema.get("const") {
        if !rule.accepts(value) {
            return Err(Error::Invalid("OpenAPI constant"));
        }
        rule.allowed = vec![value.clone()];
    }
    Ok(rule)
}

fn parameter<'a>(values: &'a [&Value], name: &str, position: &str) -> Option<&'a Value> {
    values
        .iter()
        .find(|v| v["name"] == name && v["in"] == position)
        .copied()
}

fn insert(
    arguments: &mut BTreeMap<String, Argument>,
    name: &str,
    rule: Argument,
) -> Result<(), Error> {
    if !valid_id(name) || arguments.insert(name.into(), rule).is_some() {
        return Err(Error::Invalid("ambiguous OpenAPI argument name"));
    }
    Ok(())
}

pub fn compile(spec: &Value, selection: Selection) -> Result<Operation, Error> {
    if !spec["openapi"]
        .as_str()
        .is_some_and(|v| v.starts_with("3."))
        || !selection.path.starts_with('/')
        || selection.path.len() > 1024
        || selection.query_arguments.len() > 32
        || selection.body_arguments.len() > 32
    {
        return Err(Error::Invalid("OpenAPI operation selection"));
    }
    let paths = spec["paths"]
        .get(&selection.path)
        .ok_or(Error::Invalid("OpenAPI path missing"))?;
    let method = selection.method.as_str().to_ascii_lowercase();
    let operation = paths
        .get(&method)
        .filter(|v| v.is_object())
        .ok_or(Error::Invalid("OpenAPI operation missing"))?;
    if paths.get("$ref").is_some()
        || paths.get("parameters").is_some_and(|v| !inline(v))
        || !inline(operation)
    {
        return Err(Error::Invalid(
            "use inline schemas for selected OpenAPI operations",
        ));
    }
    let mut parameters = Vec::new();
    for source in [paths.get("parameters"), operation.get("parameters")]
        .into_iter()
        .flatten()
    {
        let items = source
            .as_array()
            .ok_or(Error::Invalid("OpenAPI parameters array"))?;
        if parameters.len() + items.len() > 64 {
            return Err(Error::Invalid("too many OpenAPI parameters"));
        }
        for entry in items {
            let name = entry["name"]
                .as_str()
                .ok_or(Error::Invalid("OpenAPI parameter name"))?;
            let position = entry["in"]
                .as_str()
                .ok_or(Error::Invalid("OpenAPI parameter location"))?;
            if !valid_id(name)
                || !matches!(position, "query" | "path")
                || entry
                    .get("required")
                    .is_some_and(|value| !value.is_boolean())
                || parameter(&parameters, name, position).is_some()
            {
                return Err(Error::Invalid("ambiguous OpenAPI parameter"));
            }
            parameters.push(entry);
        }
    }
    let mut arguments = BTreeMap::new();
    let mut path = Vec::new();
    let mut bound = false;
    let mut path_args = BTreeSet::new();
    for value in selection.path[1..].split('/') {
        if let Some(name) = value.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let spec = parameter(&parameters, name, "path")
                .ok_or(Error::Invalid("OpenAPI path parameter"))?;
            if spec["required"] != true || !path_args.insert(name) {
                return Err(Error::Invalid("required OpenAPI path parameter"));
            }
            let arg = argument(&spec["schema"])?;
            if arg.kind != ArgType::Text {
                return Err(Error::Invalid("path parameters must be strings"));
            }
            if selection.resource_parameter.as_deref() == Some(name) {
                if !arg.allowed.is_empty() {
                    return Err(Error::Invalid(
                        "resource enum needs explicit allowlisted bindings",
                    ));
                }
                bound = true;
                path.push(Segment::Resource);
            } else {
                if arg.allowed.is_empty() {
                    return Err(Error::Invalid(
                        "a non-resource path parameter needs a fixed enum",
                    ));
                }
                insert(&mut arguments, name, arg)?;
                path.push(Segment::Argument { name: name.into() });
            }
        } else {
            path.push(Segment::Literal { text: value.into() });
        }
    }
    if bound != selection.resource_parameter.is_some()
        || parameters.iter().any(|p| {
            p["required"] == true
                && match p["in"].as_str() {
                    Some("path") => !p["name"]
                        .as_str()
                        .is_some_and(|name| path_args.contains(name)),
                    Some("query") => !p["name"]
                        .as_str()
                        .is_some_and(|name| selection.query_arguments.contains(name)),
                    _ => true,
                }
        })
    {
        return Err(Error::Invalid(
            "selected OpenAPI operation leaves a required parameter unbound",
        ));
    }
    let mut query = BTreeMap::new();
    for name in selection.query_arguments {
        let spec = parameter(&parameters, &name, "query")
            .ok_or(Error::Invalid("selected OpenAPI query missing"))?;
        let rule = argument(&spec["schema"])?;
        if rule.kind != ArgType::Text {
            return Err(Error::Invalid("selected query parameters must be strings"));
        }
        insert(&mut arguments, &name, rule)?;
        query.insert(name.clone(), name);
    }
    let mut body = BTreeMap::new();
    if operation.get("requestBody").is_some() || !selection.body_arguments.is_empty() {
        if operation["requestBody"]
            .get("required")
            .is_some_and(|required| {
                !required.is_boolean() || (required == true && selection.body_arguments.is_empty())
            })
        {
            return Err(Error::Invalid(
                "selected OpenAPI operation needs a request body",
            ));
        }
        let shape = &operation["requestBody"]["content"]["application/json"]["schema"];
        if shape["type"] != "object" {
            return Err(Error::Invalid(
                "selected OpenAPI request body must be an inline JSON object",
            ));
        }
        input_schema(
            shape,
            &["type", "properties", "required", "additionalProperties"],
        )?;
        if shape.get("required").is_some_and(|v| !v.is_array())
            || shape["required"].as_array().is_some_and(|array| {
                array.iter().any(|v| {
                    !v.as_str()
                        .is_some_and(|name| selection.body_arguments.contains(name))
                })
            })
        {
            return Err(Error::Invalid(
                "selected OpenAPI body omits a required property",
            ));
        }
        for name in selection.body_arguments {
            let spec = shape["properties"]
                .get(&name)
                .ok_or(Error::Invalid("selected OpenAPI body property missing"))?;
            insert(&mut arguments, &name, argument(spec)?)?;
            body.insert(name.clone(), json!({"$arg":name}));
        }
    }
    if let Verification::Readback {
        path: proof_path, ..
    } = &selection.verification
    {
        // The proof GET is part of this selection, not a second free-form
        // route. Compile it separately so its own parameters must be met.
        let get = compile(
            spec,
            Selection {
                path: selection.path.clone(),
                method: Method::Get,
                capability: selection.capability.clone(),
                resource_parameter: selection.resource_parameter.clone(),
                query_arguments: BTreeSet::new(),
                body_arguments: BTreeSet::new(),
                verification: Verification::Read,
            },
        )?;
        if *proof_path != get.path
            || get.path != path
            || get
                .arguments
                .iter()
                .any(|(name, rule)| arguments.get(name) != Some(rule))
        {
            return Err(Error::Invalid(
                "OpenAPI readback needs the selected record GET",
            ));
        }
    }
    let result = Operation {
        capability: selection.capability,
        method: selection.method,
        path,
        resource_depth: bound.then_some(1),
        arguments,
        body,
        query,
        fixed_query: BTreeMap::new(),
        mcp: None,
        idempotency_header: None,
        independent_patch: false,
        etag_argument: None,
        verification: selection.verification,
    };
    result.validate()?;
    if !valid_readback(&result) {
        return Err(Error::Invalid(
            "OpenAPI readback needs a bound record and a selected field",
        ));
    }
    Ok(result)
}

/// Also check saved operations that predate the compiler's stricter rules.
pub fn valid_readback(op: &Operation) -> bool {
    let Verification::Readback {
        path,
        pointer,
        argument,
    } = &op.verification
    else {
        return true;
    };
    let Some(keys) = pointer.strip_prefix('/') else {
        return false;
    };
    *path == op.path
        && op.resource_depth == Some(1)
        && path
            .iter()
            .filter(|part| matches!(part, Segment::Resource))
            .count()
            == 1
        && op.body.contains_key(argument)
        && keys.split('/').count() <= 8
        && keys.split('/').all(valid_id)
        && keys.split('/').next() != Some("id")
}

/// Return only the exact record ID and the verified value at its original
/// pointer. A different record in the same state does not establish proof.
pub fn readback(op: &Operation, effect: &Effect, body: &Value) -> Option<Value> {
    let Verification::Readback {
        pointer, argument, ..
    } = &op.verification
    else {
        return None;
    };
    let expected = effect.arguments.get(argument)?;
    if !valid_readback(op) || body.get("id")?.as_str()? != effect.target.resource {
        return None;
    }
    let mut result = json!({"id":effect.target.resource});
    let mut selected = &mut result;
    let mut observed = body;
    for key in pointer[1..].split('/') {
        observed = observed.as_object()?.get(key)?;
        selected = &mut selected[key];
    }
    *selected = observed.clone();
    (observed == expected).then_some(result)
}
