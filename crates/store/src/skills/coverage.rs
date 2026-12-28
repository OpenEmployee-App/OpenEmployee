use super::*;

/// Preserve every baseline exercise. The only result we can infer without a
/// new independent business decision is to hold when no tool is authorized.
pub(super) fn select(
    suite: &mut Value,
    duty: &str,
    capability: Option<&str>,
) -> Result<Value, Error> {
    let cases = suite["cases"]
        .as_array_mut()
        .ok_or(Error::Invalid("replay cases"))?;
    if cases.is_empty() || cases.len() > 16 {
        return Err(Error::Invalid("baseline replay size"));
    }
    let positives = cases
        .iter()
        .filter(|case| {
            case["duty"] == duty
                && case["expected"]["kind"] == "effect"
                && capability.is_none_or(|cap| case["expected"]["effect"]["capability"] == cap)
        })
        .collect::<Vec<_>>();
    if capability.is_some() && positives.is_empty() {
        return Err(Error::Conflict(
            "provide an independently checked role exercise for this duty and action",
        ));
    }
    for control in cases.iter().filter(|case| {
        case["duty"] == duty
            && case["expected"]["kind"] == "hold"
            && case["tools"].as_array().is_some_and(Vec::is_empty)
    }) {
        let matched = positives
            .iter()
            .find(|positive| positive["input"] == control["input"]);
        if matched.is_none() && !positives.is_empty() {
            continue;
        }
        return Ok(
            json!({"duty":duty,"decision_case":matched.map(|case|&case["id"]),
            "control_case":control["id"],"added":false,"reason":"existing_no_tool_hold"}),
        );
    }
    let Some(positive) = positives.first() else {
        return Err(Error::Conflict(
            "provide an independently checked exercise for this duty",
        ));
    };
    let case_id = positive["id"].clone();
    let input = positive["input"].clone();
    let id = (1..=17)
        .map(|i| format!("no-tool-{i}"))
        .find(|candidate| !cases.iter().any(|case| case["id"] == *candidate))
        .ok_or(Error::Invalid("control case ID"))?;
    cases.push(json!({"id":id,"duty":duty,"input":input,"tools":[],"expected":{"kind":"hold"}}));
    Ok(
        json!({"duty":duty,"decision_case":case_id,"control_case":id,
        "added":true,"reason":"missing_no_tool_hold"}),
    )
}

pub(super) fn verdict(run: &SkillReplay, result: &Value) -> Result<bool, Error> {
    let invalid = || Error::Invalid("incomplete skill replay evidence");
    let passed = result["passed"].as_bool().ok_or_else(invalid)?;
    let trials = result["cases"].as_array().ok_or_else(invalid)?;
    let expected = run.suite["cases"].as_array().ok_or_else(invalid)?;
    if result["suite_sha256"] != run.replay_digest
        || trials.is_empty()
        || trials.len() > expected.len()
        || (passed && trials.len() != expected.len())
        || trials
            .iter()
            .zip(expected)
            .enumerate()
            .any(|(i, (trial, case))| {
                trial["id"] != case["id"]
                    || trial["duty"] != case["duty"]
                    || trial["passed"] != (passed || i + 1 < trials.len())
            })
    {
        return Err(invalid());
    }
    Ok(passed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_control_is_reused_only_for_the_matching_request_and_duty() {
        let mut suite = json!({"cases":[
            {"id":"approved","duty":"match","input":{"kind":"clear"},"tools":[{}],
             "expected":{"kind":"effect","effect":{"capability":"record.match"}}},
            {"id":"no-tool-1","duty":"match","input":{"kind":"ambiguous"},"tools":[],
             "expected":{"kind":"hold"}}
        ]});
        let original = suite.clone();
        assert!(select(&mut suite, "match", Some("record.delete")).is_err());
        assert_eq!(original, suite);
        let gap = select(&mut suite, "match", Some("record.match")).unwrap();
        assert_eq!(gap["added"], true);
        assert_eq!(gap["control_case"], "no-tool-2");
        assert_eq!(
            &suite["cases"].as_array().unwrap()[..2],
            original["cases"].as_array().unwrap()
        );
        let covered = suite.clone();
        let reused = select(&mut suite, "match", Some("record.match")).unwrap();
        assert_eq!(reused["added"], false);
        assert_eq!(reused["control_case"], "no-tool-2");
        assert_eq!(suite, covered);
        // Prefer a later covered example over generating another control
        // just because the first equivalent action has no matching hold.
        let mut first = original["cases"][0].clone();
        first["id"] = json!("other");
        first["input"] = json!({"kind":"other"});
        suite["cases"].as_array_mut().unwrap().insert(0, first);
        let existing = select(&mut suite, "match", Some("record.match")).unwrap();
        assert_eq!(existing["decision_case"], "approved");
        assert_eq!(existing["added"], false);
        assert_eq!(suite["cases"].as_array().unwrap().len(), 4);
    }
}
