use openemployee_domain::{
    Effect,
    presets::jobs::{canonical_uid, incident},
    valid_id,
};
use serde_json::{Value, json};

const LINK: &str = "openemployee.app/incident";

fn metadata<'a>(body: &'a Value, target: &str) -> Option<&'a Value> {
    let (namespace, name) = target.split_once('/')?;
    let m = body.get("metadata")?;
    if body["apiVersion"] != "apps/v1"
        || body["kind"] != "Deployment"
        || m["namespace"] != namespace
        || m["name"] != name
        || !m["uid"].as_str().is_some_and(canonical_uid)
        || !m["resourceVersion"].as_str().is_some_and(valid_id)
        || !m["deletionTimestamp"].is_null()
        || m.get("annotations").is_some_and(|v| !v.is_object())
    {
        return None;
    }
    Some(m)
}

pub(super) fn can_link(body: &Value, effect: &Effect) -> bool {
    metadata(body, &effect.target.resource).is_some_and(|m| {
        m.get("uid") == effect.arguments.get("uid")
            && m.get("resourceVersion") == effect.arguments.get("version")
            && m["annotations"].get(LINK).is_none()
    })
}

pub(super) fn proof(body: &Value, effect: &Effect) -> Option<Value> {
    let m = metadata(body, &effect.target.resource)?;
    let mut receipt = json!({"metadata":{"namespace":m["namespace"],"name":m["name"],
        "uid":m["uid"],"resourceVersion":m["resourceVersion"]}});
    if let Some(reference) = m["annotations"].get(LINK) {
        if !reference.as_str().is_some_and(incident) {
            return None;
        }
        receipt["metadata"]["annotations"] = json!({(LINK):reference});
    }
    if effect.capability == "reliability.deployment.read" {
        receipt["metadata"]["generation"] = json!(m["generation"].as_u64()?);
        receipt["desiredReplicas"] = json!(body["spec"]["replicas"].as_u64()?);
        receipt["status"] = json!({});
        let status = body.get("status")?.as_object()?;
        for field in [
            "observedGeneration",
            "replicas",
            "availableReplicas",
            "readyReplicas",
            "updatedReplicas",
            "unavailableReplicas",
        ] {
            if let Some(value) = status.get(field) {
                receipt["status"][field] = json!(value.as_u64()?);
            }
        }
    } else if m.get("uid") != effect.arguments.get("uid")
        || m.get("resourceVersion") == effect.arguments.get("version")
    {
        return None;
    }
    Some(receipt)
}
