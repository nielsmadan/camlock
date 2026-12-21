mod support;

use std::collections::BTreeSet;

use camlock::{CompleteOptions, Schema};

use support::openrouter::{chat_body, standard_tasks, synthetic_messages};
use support::{
    ENV_SETTINGS, FixtureJson, MockTransport, env_client, repo_root, synthetic_response,
};

struct DifferentialCase {
    name: String,
    schema_json: String,
    text: String,
    expected: String,
}

fn load_cases() -> Result<Vec<DifferentialCase>, String> {
    let path = repo_root().join("swift/scripts/schema_differential_cases.json");
    let raw = std::fs::read_to_string(&path).map_err(|err| format!("read cases: {err}"))?;
    let parsed = FixtureJson::parse(&raw).map_err(|err| format!("parse cases JSON: {err}"))?;
    let array = parsed
        .get("cases")
        .and_then(FixtureJson::as_array)
        .ok_or_else(|| "missing cases array".to_owned())?;
    let mut cases = Vec::with_capacity(array.len());
    for entry in array {
        let name = entry
            .get("name")
            .and_then(FixtureJson::as_str)
            .ok_or_else(|| "missing case name".to_owned())?
            .to_owned();
        let schema_json = entry
            .get("schema")
            .ok_or_else(|| format!("missing schema for {name}"))?
            .to_json_string();
        let text = entry
            .get("text")
            .and_then(FixtureJson::as_str)
            .ok_or_else(|| format!("missing text for {name}"))?
            .to_owned();
        let expected = entry
            .get("expected")
            .and_then(FixtureJson::as_str)
            .ok_or_else(|| format!("missing expected for {name}"))?
            .to_owned();
        cases.push(DifferentialCase {
            name,
            schema_json,
            text,
            expected,
        });
    }
    Ok(cases)
}

#[test]
fn schema_differential_end_to_end_through_client_complete() -> Result<(), String> {
    let cases = load_cases()?;
    if cases.len() != 89 {
        return Err(format!("expected 89 cases, got {}", cases.len()));
    }
    let mut seen = BTreeSet::new();
    let mut mismatches = Vec::new();
    let tasks = standard_tasks()?;

    for case in &cases {
        if case.name.trim().is_empty() || !seen.insert(case.name.as_str()) {
            return Err(format!("invalid or duplicate case name: {}", case.name));
        }
        let body = serde_json::to_vec(&chat_body(&case.text))
            .map_err(|err| format!("encode body: {err}"))?;
        let client = env_client(
            MockTransport::respond_with(synthetic_response(200, body)),
            tasks.clone(),
        )?;
        let actual = match client.complete(
            &ENV_SETTINGS,
            "labels",
            &synthetic_messages(),
            CompleteOptions {
                schema: Some(Schema::from_json_str(&case.schema_json)),
                ..CompleteOptions::default()
            },
        ) {
            Ok(_) => "valid".to_owned(),
            Err(err) => err.code().as_str().to_owned(),
        };
        // 10^310 passes schema validation (covered by unit differential_tests) but cannot fit finite serde_json::Number.
        let expected_client = if case.name == "oversized_quotient" && case.expected == "valid" {
            "invalid_structured_output"
        } else {
            case.expected.as_str()
        };
        if actual != expected_client {
            mismatches.push(format!(
                "{}: client={actual} expected={expected_client}",
                case.name
            ));
        }
    }

    if !mismatches.is_empty() {
        return Err(mismatches.join("\n"));
    }
    Ok(())
}
