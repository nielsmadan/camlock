mod support;

use std::collections::BTreeSet;

use support::contracts::contract_drivers;
use support::openrouter::{
    UNREPRESENTABLE_REQUEST_OPTIONS, is_unrepresentable_request_option, openrouter_drivers,
};
use support::requesty::{REQUESTY_UNREPRESENTABLE_REQUEST_OPTIONS, requesty_drivers};
use support::vercel::{VERCEL_UNREPRESENTABLE_REQUEST_OPTIONS, vercel_drivers};
use support::{case_identifier, fixture_groups, load_fixture, req_arr, req_str};

const EXPECTED_CONTRACT_GROUPS: &[&str] = &[
    "settings.valid",
    "settings.invalid",
    "task_privacy.valid",
    "task_privacy.invalid",
    "level_models",
    "pinned_models",
];

const EXPECTED_OPENROUTER_GROUPS: &[&str] = &[
    "key_checks",
    "key_status_responses",
    "model_info_responses",
    "model_list_responses",
    "http_errors",
    "embedded_errors",
    "completion_choices",
    "completion_responses",
    "request_options",
    "usage",
    "decision_responses",
    "choice_responses",
    "embedding_responses",
    "rerank_responses",
    "structured",
    "structured.invalid_text",
    "batch_submit_responses",
    "batch_status_responses",
    "batch_results_responses",
    "batch_cancel_responses",
    "batch_delete_responses",
];

const EXPECTED_VERCEL_GROUPS: &[&str] = &[
    "key_checks",
    "key_status_responses",
    "model_info_responses",
    "model_list_responses",
    "http_errors",
    "completion_choices",
    "completion_responses",
    "request_options",
    "usage",
    "structured",
    "structured.invalid_text",
    "embedding_responses",
    "rerank_responses",
    "unsupported_operations",
];

const EXPECTED_REQUESTY_GROUPS: &[&str] = &[
    "key_checks",
    "model_info_responses",
    "model_list_responses",
    "http_errors",
    "completion_choices",
    "completion_responses",
    "request_options",
    "usage",
    "structured",
    "structured.invalid_text",
    "embedding_responses",
    "unsupported_operations",
];

fn verify_fixture_file(
    name: &str,
    expected_groups: &[&str],
    driver_keys: &BTreeSet<&str>,
) -> Result<(), String> {
    let fixture = load_fixture(name)?;
    let groups = fixture_groups(&fixture)?;
    let actual_groups: BTreeSet<&str> = groups.keys().map(String::as_str).collect();
    let expected_set: BTreeSet<&str> = expected_groups.iter().copied().collect();
    if actual_groups != expected_set {
        return Err(format!(
            "{name}: groups mismatch: actual={actual_groups:?} expected={expected_set:?}"
        ));
    }
    if driver_keys != &actual_groups {
        return Err(format!(
            "{name}: driver keys mismatch: drivers={driver_keys:?} groups={actual_groups:?}"
        ));
    }
    for (group_name, value) in groups {
        if let Some(object) = value.as_object() {
            if object.is_empty() {
                return Err(format!("{name} {group_name}: empty object group"));
            }
            continue;
        }
        let items = req_arr(value, &format!("{name} {group_name}"))?;
        if items.is_empty() {
            return Err(format!("{name} {group_name}: empty array group"));
        }
        let mut seen = BTreeSet::new();
        for item in items {
            let id = case_identifier(item)
                .ok_or_else(|| format!("{name} {group_name}: unidentified case"))?;
            if !seen.insert(id.clone()) {
                return Err(format!("{name} {group_name}: duplicate case id {id}"));
            }
        }
    }
    Ok(())
}

#[test]
fn all_fixture_groups_have_drivers_and_unique_case_ids() -> Result<(), String> {
    let contract_keys = contract_drivers().into_keys().collect();
    let openrouter_keys = openrouter_drivers().into_keys().collect();
    let vercel_keys = vercel_drivers().into_keys().collect();
    let requesty_keys = requesty_drivers().into_keys().collect();
    verify_fixture_file("contracts", EXPECTED_CONTRACT_GROUPS, &contract_keys)?;
    verify_fixture_file("openrouter", EXPECTED_OPENROUTER_GROUPS, &openrouter_keys)?;
    verify_fixture_file("vercel", EXPECTED_VERCEL_GROUPS, &vercel_keys)?;
    verify_fixture_file("requesty", EXPECTED_REQUESTY_GROUPS, &requesty_keys)?;
    Ok(())
}

#[test]
fn unrepresentable_request_options_allowlist_is_exact() -> Result<(), String> {
    let expected_allowlist = vec![
        "unknown_reasoning_effort",
        "uppercase_reasoning_effort",
        "non_string_reasoning_effort",
        "negative_max_output_tokens",
        "fractional_max_output_tokens",
        "integral_float_max_output_tokens",
        "boolean_max_output_tokens",
        "string_max_output_tokens",
    ];
    for (name, allowlist) in [
        ("openrouter", UNREPRESENTABLE_REQUEST_OPTIONS),
        ("vercel", VERCEL_UNREPRESENTABLE_REQUEST_OPTIONS),
        ("requesty", REQUESTY_UNREPRESENTABLE_REQUEST_OPTIONS),
    ] {
        if allowlist != expected_allowlist.as_slice() {
            return Err(format!("{name}: allowlist changed: {allowlist:?}"));
        }

        let fixture = load_fixture(name)?;
        let groups = fixture_groups(&fixture)?;
        let options = req_arr(
            groups
                .get("request_options")
                .ok_or_else(|| format!("{name}: missing request_options"))?,
            "request_options",
        )?;
        let mut unrepresentable = Vec::new();
        for item in options {
            let id = req_str(item, "name", "request_options")?;
            if is_unrepresentable_request_option(item) {
                if req_str(item, "error", id)? != "invalid_request" {
                    return Err(format!("{name}:{id}: expected error invalid_request"));
                }
                unrepresentable.push(id);
            }
        }
        if unrepresentable != expected_allowlist {
            return Err(format!(
                "{name}: unrepresentable mismatch: actual={unrepresentable:?} expected={expected_allowlist:?}"
            ));
        }
    }
    Ok(())
}
