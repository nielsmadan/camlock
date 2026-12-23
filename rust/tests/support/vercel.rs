use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use camlock::{
    AccountCreditsStatus, ChoiceOption, ChooseOptions, Client, ClientOptions, CompleteOptions,
    DecideOptions, EmbedOptions, ErrorCode, HttpMethod, KeyStatus, ListModelsOptions, ModelLevel,
    ModelPolicy, Privacy, Provider, ReasoningEffort, RequestKind, RerankOptions, Schema, Task,
};
use serde_json::{Value, json};

use super::contracts::FixtureDriver;
use super::openrouter::{
    CATALOG_MODEL, PINNED_MODEL, SERVING_MODEL, batch_items, chat_body, expect_single_request,
    expected_model_info, is_unrepresentable_request_option, synthetic_messages,
};
use super::{
    ExpectedError, FixtureJson, MockTransport, RecordingStore, SYNTHETIC_KEY, VERCEL_API,
    VERCEL_APP_SETTINGS, VERCEL_ENV_NAME, VERCEL_ENV_SETTINGS, assert_failure, assert_usage_eq,
    case_label, env_map, expected_error, fixture_response, header_value, load_fixture, opt_f64,
    opt_str, opt_u64, opt_usize, parse_error_code, parse_expected_usage, req_arr, req_str,
    sent_payload, synthetic_response, vercel_env_client,
};

const RERANK_QUERY: &str = "Synthetic prompt query";

pub const VERCEL_UNREPRESENTABLE_REQUEST_OPTIONS: &[&str] = &[
    "unknown_reasoning_effort",
    "uppercase_reasoning_effort",
    "non_string_reasoning_effort",
    "negative_max_output_tokens",
    "fractional_max_output_tokens",
    "integral_float_max_output_tokens",
    "boolean_max_output_tokens",
    "string_max_output_tokens",
];

pub fn vercel_drivers() -> BTreeMap<&'static str, FixtureDriver> {
    BTreeMap::from([
        ("key_checks", key_checks as FixtureDriver),
        (
            "key_status_responses",
            key_status_responses as FixtureDriver,
        ),
        (
            "model_info_responses",
            model_info_responses as FixtureDriver,
        ),
        (
            "model_list_responses",
            model_list_responses as FixtureDriver,
        ),
        ("http_errors", http_errors as FixtureDriver),
        ("completion_choices", completion_choices as FixtureDriver),
        (
            "completion_responses",
            completion_responses as FixtureDriver,
        ),
        ("request_options", request_options as FixtureDriver),
        ("usage", usage as FixtureDriver),
        ("structured", structured as FixtureDriver),
        (
            "structured.invalid_text",
            structured_invalid_text as FixtureDriver,
        ),
        ("embedding_responses", embedding_responses as FixtureDriver),
        ("rerank_responses", rerank_responses as FixtureDriver),
        (
            "unsupported_operations",
            unsupported_operations as FixtureDriver,
        ),
    ])
}

pub fn vercel_tasks() -> Result<Vec<Task>, String> {
    let summary =
        Task::new("summary", ModelPolicy::Level(ModelLevel::Small)).map_err(|e| e.to_string())?;
    let labels = Task::new(
        "labels",
        ModelPolicy::Models(BTreeMap::from([(
            Provider::Vercel,
            PINNED_MODEL.to_owned(),
        )])),
    )
    .map_err(|e| e.to_string())?;
    Ok(vec![summary, labels])
}

fn structured_schema_value() -> Result<Value, String> {
    let fixture = load_fixture("vercel")?;
    fixture
        .get("structured")
        .and_then(|s| s.get("schema"))
        .ok_or_else(|| "missing vercel structured.schema".to_owned())?
        .to_serde_value()
}

fn catalog_transport(item: &FixtureJson) -> Result<MockTransport, String> {
    let responses = item
        .get("responses")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| "missing responses".to_owned())?;
    Ok(MockTransport::with_handler(move |_| {
        let Some(raw) = responses.get("list") else {
            return Err(camlock::TransportError::InvalidRequest);
        };
        fixture_response(raw, None).map_err(|_| camlock::TransportError::InvalidResponse)
    }))
}

fn check_catalog_requests(
    transport: &MockTransport,
    item: &FixtureJson,
    label: &str,
) -> Result<(), String> {
    let responses = item
        .get("responses")
        .and_then(FixtureJson::as_object)
        .ok_or_else(|| format!("{label}: missing responses"))?;
    let requests = transport.requests()?;
    if requests.len() != responses.len() {
        return Err(format!(
            "{label}: expected {} catalog requests, got {}",
            responses.len(),
            requests.len()
        ));
    }
    let expected_url = format!("{VERCEL_API}/models");
    for req in &requests {
        if req.method != HttpMethod::Get {
            return Err(format!("{label}: catalog request must be GET"));
        }
        if req.url != expected_url {
            return Err(format!(
                "{label}: expected URL {expected_url}, got {}",
                req.url
            ));
        }
        if header_value(req, "Authorization").is_some() {
            return Err(format!("{label}: catalog request sent Authorization"));
        }
        if req.body.is_some() {
            return Err(format!("{label}: catalog request sent body"));
        }
        if req.url.contains(SYNTHETIC_KEY) {
            return Err(format!("{label}: catalog URL leaked key"));
        }
    }
    Ok(())
}

fn key_checks(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    let result = client.test_connection(&VERCEL_ENV_SETTINGS, None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        result.map_err(|err| format!("{label}: unexpected error {err}"))?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{VERCEL_API}/credits"),
        &label,
    )?;
    if req.body.is_some() {
        return Err(format!("{label}: expected no request body"));
    }
    Ok(())
}

fn key_status_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    let result = client.key_status(&VERCEL_ENV_SETTINGS);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let status = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = item
            .get("expected")
            .ok_or_else(|| format!("{label}: missing expected"))?;
        if req_str(expected, "kind", &label)? != "account_credits" {
            return Err(format!("{label}: expected kind account_credits"));
        }
        let expected_status = KeyStatus::AccountCredits(AccountCreditsStatus {
            provider: Provider::Vercel,
            balance: opt_f64(expected, "balance")?,
            total_used: opt_f64(expected, "total_used")?,
        });
        if status.provider() != Provider::Vercel || status != expected_status {
            return Err(format!(
                "{label}: status mismatch: actual={status:?} expected={expected_status:?}"
            ));
        }
    }
    let _ = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{VERCEL_API}/credits"),
        &label,
    )?;
    Ok(())
}

fn model_info_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let args = item.get("arguments");
    let model = args
        .and_then(|obj| opt_str(obj, "model"))
        .unwrap_or(CATALOG_MODEL);
    let privacy = match args.and_then(|obj| opt_str(obj, "privacy")) {
        Some(raw) => serde_json::from_value(json!(raw))
            .map_err(|err| format!("{label}: invalid privacy: {err}"))?,
        None => Privacy::Standard,
    };
    let task = Task::with_privacy(
        "catalog",
        ModelPolicy::Models(BTreeMap::from([(Provider::Vercel, model.to_owned())])),
        privacy,
    )
    .map_err(|err| err.to_string())?;
    let transport = catalog_transport(item)?;
    let client = Client::with_options(
        vec![task],
        ClientOptions {
            key_store: Some(Arc::new(RecordingStore::failing(true, true))),
            environment: Some(env_map([(VERCEL_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.model_info(Provider::Vercel, "catalog", None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let info = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = expected_model_info(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            Provider::Vercel,
            &label,
        )?;
        if info != expected {
            return Err(format!(
                "{label}: model_info mismatch: actual={info:?} expected={expected:?}"
            ));
        }
    }
    check_catalog_requests(&transport, item, &label)
}

fn model_list_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let args = item
        .get("arguments")
        .ok_or_else(|| format!("{label}: missing arguments"))?;
    let kind_str = req_str(args, "kind", &label)?;
    let kind: RequestKind = serde_json::from_value(json!(kind_str))
        .map_err(|err| format!("{label}: invalid kind {kind_str}: {err}"))?;
    let privacy = match opt_str(args, "privacy") {
        Some(raw) => serde_json::from_value(json!(raw))
            .map_err(|err| format!("{label}: invalid privacy: {err}"))?,
        None => Privacy::Standard,
    };
    let transport = catalog_transport(item)?;
    let client = Client::with_options(
        Vec::new(),
        ClientOptions {
            key_store: Some(Arc::new(RecordingStore::failing(true, true))),
            environment: Some(env_map([(VERCEL_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.list_models(
        Provider::Vercel,
        kind,
        ListModelsOptions {
            privacy,
            timeout: None,
        },
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let models = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected_list = req_arr(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            &label,
        )?;
        let mut expected = Vec::with_capacity(expected_list.len());
        for entry in expected_list {
            expected.push(expected_model_info(entry, Provider::Vercel, &label)?);
        }
        if models != expected {
            return Err(format!(
                "{label}: model list mismatch: actual={models:?} expected={expected:?}"
            ));
        }
    }
    check_catalog_requests(&transport, item, &label)
}

fn http_errors(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let fallback = if item.contains_key("body") {
        None
    } else {
        Some(SYNTHETIC_KEY.as_bytes())
    };
    let transport = MockTransport::respond_with(fixture_response(item, fallback)?);
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    assert_failure(
        client.complete(
            &VERCEL_ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &expected,
        &label,
    )?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn completion_choices(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let choice = item
        .get("choice")
        .ok_or_else(|| format!("{label}: missing choice"))?
        .to_serde_value()?;
    let body = json!({ "model": SERVING_MODEL, "choices": [choice] });
    let encoded = serde_json::to_vec(&body).map_err(|err| err.to_string())?;
    let code = parse_error_code(req_str(item, "error", &label)?)?;
    let transport = MockTransport::respond_with(synthetic_response(200, encoded));
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    assert_failure(
        client.complete(
            &VERCEL_ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &ExpectedError {
            code,
            status_code: Some(200),
            expect_no_status: false,
            retry_after: None,
        },
        &label,
    )?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn completion_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    assert_failure(
        client.complete(
            &VERCEL_ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &expected,
        &label,
    )?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn parse_request_options(
    item: &FixtureJson,
    label: &str,
) -> Result<(Privacy, Option<ReasoningEffort>, Option<u64>), String> {
    let options = item
        .get("options")
        .ok_or_else(|| format!("{label}: missing options"))?;
    let privacy = match opt_str(item, "privacy") {
        Some(raw) => serde_json::from_value(json!(raw))
            .map_err(|err| format!("{label}: invalid privacy: {err}"))?,
        None => Privacy::Standard,
    };
    let reasoning_effort = match options.get("reasoning_effort") {
        None | Some(FixtureJson::Null) => None,
        Some(raw) => Some(
            serde_json::from_value::<ReasoningEffort>(json!(req_str(
                options,
                "reasoning_effort",
                label
            )?))
            .map_err(|err| format!("{label}: bad reasoning_effort {raw:?}: {err}"))?,
        ),
    };
    let max_output_tokens = opt_u64(options, "max_output_tokens")?;
    Ok((privacy, reasoning_effort, max_output_tokens))
}

fn request_options(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    if is_unrepresentable_request_option(item) {
        return Ok(());
    }
    let (privacy, reasoning_effort, max_output_tokens) = parse_request_options(item, &label)?;
    let body = serde_json::to_vec(&chat_body("Synthetic answer")).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, body));
    let task = Task::with_privacy("summary", ModelPolicy::Level(ModelLevel::Small), privacy)
        .map_err(|err| err.to_string())?;
    let call_options = CompleteOptions {
        schema: None,
        timeout: None,
        reasoning_effort,
        max_output_tokens,
    };
    if let Some(expected) = expected_error(item)? {
        let store = RecordingStore::new(Some(SYNTHETIC_KEY));
        let client = Client::with_options(
            vec![task],
            ClientOptions {
                key_store: Some(Arc::new(store.clone())),
                environment: Some(env_map([])),
                transport: Some(Arc::new(transport.clone())),
            },
        )
        .map_err(|err| err.to_string())?;
        assert_failure(
            client.complete(
                &VERCEL_APP_SETTINGS,
                "summary",
                &synthetic_messages(),
                call_options,
            ),
            &expected,
            &label,
        )?;
        if !transport.requests()?.is_empty() {
            return Err(format!("{label}: expected no HTTP requests"));
        }
        if !store.actions()?.is_empty() {
            return Err(format!("{label}: expected no store actions"));
        }
        return Ok(());
    }
    let store = Arc::new(camlock::InMemoryKeyStore::with_keys([(
        Provider::Vercel,
        SYNTHETIC_KEY.to_owned(),
    )]));
    let client = Client::with_options(
        vec![task],
        ClientOptions {
            key_store: Some(store),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    client
        .complete(
            &VERCEL_APP_SETTINGS,
            "summary",
            &synthetic_messages(),
            call_options,
        )
        .map_err(|err| format!("{label}: unexpected error {err}"))?;
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/chat/completions"),
        &label,
    )?;
    let mut expected_payload = json!({
        "model": "openai/gpt-5.6-luna",
        "stream": false,
        "messages": [
            { "role": "system", "content": "Keep it short." },
            { "role": "user", "content": "Synthetic prompt" },
        ]
    });
    if let (Some(dest), Some(extra)) = (
        expected_payload.as_object_mut(),
        item.get("payload").and_then(FixtureJson::as_object),
    ) {
        for (k, v) in extra {
            dest.insert(k.clone(), v.to_serde_value()?);
        }
    }
    let actual_payload = sent_payload(&req)?;
    if actual_payload != expected_payload {
        return Err(format!(
            "{label}: payload mismatch: actual={actual_payload} expected={expected_payload}"
        ));
    }
    Ok(())
}

fn usage(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let raw_body = if let Some(usage_val) = item.get("usage") {
        let usage_json = usage_val.to_json_string();
        format!(
            r#"{{"model":"{SERVING_MODEL}","choices":[{{"finish_reason":"stop","message":{{"role":"assistant","content":"Synthetic answer"}}}}],"usage":{usage_json}}}"#
        )
        .into_bytes()
    } else {
        serde_json::to_vec(&chat_body("Synthetic answer")).map_err(|err| err.to_string())?
    };
    let transport = MockTransport::respond_with(synthetic_response(200, raw_body));
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    let completion = client
        .complete(
            &VERCEL_ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        )
        .map_err(|err| format!("{label}: unexpected error {err}"))?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/chat/completions"),
        &label,
    )?;
    if completion.provider != Provider::Vercel
        || completion.model != SERVING_MODEL
        || completion.text != "Synthetic answer"
        || completion.parsed.is_some()
    {
        return Err(format!("{label}: unexpected completion {completion:?}"));
    }
    let expected = parse_expected_usage(item.get("expected"))?;
    assert_usage_eq(completion.usage.as_ref(), expected.as_ref(), &label)
}

fn structured(item: &FixtureJson) -> Result<(), String> {
    let schema_val = item
        .get("schema")
        .ok_or_else(|| "structured: missing schema".to_owned())?
        .to_serde_value()?;
    let valid_text = req_str(item, "valid_text", "structured")?;
    let expected_val = item
        .get("expected")
        .ok_or_else(|| "structured: missing expected".to_owned())?
        .to_serde_value()?;
    let expected = expected_val
        .as_object()
        .ok_or_else(|| "structured.expected must be object".to_owned())?;
    let privacy_cases: [(Privacy, Option<Value>); 3] = [
        (Privacy::Standard, None),
        (
            Privacy::NoTraining,
            Some(json!({ "gateway": { "disallowPromptTraining": true } })),
        ),
        (
            Privacy::Zdr,
            Some(json!({ "gateway": { "zeroDataRetention": true } })),
        ),
    ];
    for (privacy, expected_options) in privacy_cases {
        let task = Task::with_privacy(
            "labels",
            ModelPolicy::Models(BTreeMap::from([(
                Provider::Vercel,
                PINNED_MODEL.to_owned(),
            )])),
            privacy,
        )
        .map_err(|e| e.to_string())?;
        let body = serde_json::to_vec(&chat_body(valid_text)).map_err(|err| err.to_string())?;
        let transport = MockTransport::respond_with(synthetic_response(200, body));
        let client = vercel_env_client(transport.clone(), vec![task])?;
        let original = schema_val.clone();
        let completion = client
            .complete(
                &VERCEL_ENV_SETTINGS,
                "labels",
                &synthetic_messages(),
                CompleteOptions {
                    schema: Some(Schema::from_value(schema_val.clone())),
                    timeout: None,
                    reasoning_effort: None,
                    max_output_tokens: None,
                },
            )
            .map_err(|err| format!("structured ({privacy:?}): unexpected error {err}"))?;
        if schema_val != original {
            return Err(format!("structured ({privacy:?}): schema mutated"));
        }
        if completion.provider != Provider::Vercel
            || completion.model != SERVING_MODEL
            || completion.text != valid_text
            || completion.parsed.as_ref() != Some(expected)
            || completion.usage.is_some()
        {
            return Err(format!(
                "structured ({privacy:?}): completion mismatch {completion:?}"
            ));
        }
        let req = expect_single_request(
            &transport,
            HttpMethod::Post,
            &format!("{VERCEL_API}/chat/completions"),
            &format!("structured ({privacy:?})"),
        )?;
        let payload = sent_payload(&req)?;
        let mut expected_payload = json!({
            "model": PINNED_MODEL,
            "messages": [
                { "role": "system", "content": "Keep it short." },
                { "role": "user", "content": "Synthetic prompt" },
            ],
            "stream": false,
            "response_format": {
                "type": "json_schema",
                "json_schema": {
                    "name": "camlock_response",
                    "strict": true,
                    "schema": original,
                }
            },
        });
        if let Some(options) = expected_options
            && let Some(obj) = expected_payload.as_object_mut()
        {
            obj.insert("providerOptions".to_owned(), options);
        }
        if payload != expected_payload {
            return Err(format!(
                "structured ({privacy:?}): unexpected payload {payload}"
            ));
        }
    }
    Ok(())
}

fn structured_invalid_text(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let text = req_str(item, "text", &label)?;
    let schema = Schema::from_value(structured_schema_value()?);
    let body = serde_json::to_vec(&chat_body(text)).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, body));
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    assert_failure(
        client.complete(
            &VERCEL_ENV_SETTINGS,
            "labels",
            &synthetic_messages(),
            CompleteOptions {
                schema: Some(schema),
                timeout: None,
                reasoning_effort: None,
                max_output_tokens: None,
            },
        ),
        &ExpectedError {
            code: ErrorCode::InvalidStructuredOutput,
            status_code: Some(200),
            expect_no_status: false,
            retry_after: None,
        },
        &label,
    )?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn embedding_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let args = item.get("arguments");
    let dimensions = match args {
        Some(obj) => opt_u64(obj, "dimensions")?
            .map(|v| u32::try_from(v).map_err(|_| format!("{label}: dimensions overflow")))
            .transpose()?,
        None => None,
    };
    let input_type = args
        .and_then(|obj| opt_str(obj, "input_type"))
        .map(str::to_owned);
    let texts = vec![
        "Synthetic prompt one".to_owned(),
        "Synthetic prompt two".to_owned(),
    ];
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    let result = client.embed(
        &VERCEL_ENV_SETTINGS,
        "labels",
        &texts,
        EmbedOptions {
            dimensions,
            input_type,
            timeout: None,
        },
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let embeddings = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let body_model = item
            .get("body")
            .and_then(|b| opt_str(b, "model"))
            .ok_or_else(|| format!("{label}: missing body.model"))?;
        let expected = item
            .get("expected")
            .ok_or_else(|| format!("{label}: missing expected"))?;
        let expected_dims = opt_usize(expected, "dimensions")?
            .ok_or_else(|| format!("{label}: missing dimensions"))?;
        let mut expected_vectors = Vec::new();
        for vec_val in req_arr(
            expected
                .get("vectors")
                .ok_or_else(|| format!("{label}: missing vectors"))?,
            &label,
        )? {
            let mut vec = Vec::new();
            for item_val in req_arr(vec_val, &label)? {
                vec.push(
                    item_val
                        .as_f64()
                        .ok_or_else(|| format!("{label}: vector element must be f64"))?,
                );
            }
            expected_vectors.push(vec);
        }
        if embeddings.provider != Provider::Vercel
            || embeddings.model != body_model
            || embeddings.dimensions != expected_dims
            || embeddings.vectors != expected_vectors
        {
            return Err(format!("{label}: embeddings mismatch {embeddings:?}"));
        }
        let expected_usage = parse_expected_usage(expected.get("usage"))?;
        assert_usage_eq(embeddings.usage.as_ref(), expected_usage.as_ref(), &label)?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/embeddings"),
        &label,
    )?;
    let mut expected_payload = json!({
        "model": PINNED_MODEL,
        "input": texts,
        "encoding_format": "base64",
    });
    if let (Some(dest), Some(extra)) = (
        expected_payload.as_object_mut(),
        args.and_then(FixtureJson::as_object),
    ) {
        for (k, v) in extra {
            dest.insert(k.clone(), v.to_serde_value()?);
        }
    }
    if sent_payload(&req)? != expected_payload {
        return Err(format!("{label}: unexpected embed payload"));
    }
    Ok(())
}

fn rerank_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let top_n = match item.get("arguments") {
        Some(obj) => opt_usize(obj, "top_n")?,
        None => None,
    };
    let documents = vec![
        "Synthetic prompt one".to_owned(),
        "Synthetic prompt two".to_owned(),
        "Synthetic prompt three".to_owned(),
    ];
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = vercel_env_client(transport.clone(), vercel_tasks()?)?;
    let result = client.rerank(
        &VERCEL_ENV_SETTINGS,
        "labels",
        RERANK_QUERY,
        &documents,
        RerankOptions {
            top_n,
            timeout: None,
        },
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let ranking = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = item
            .get("expected")
            .ok_or_else(|| format!("{label}: missing expected"))?;
        let expected_model = req_str(expected, "model", &label)?;
        let mut expected_results = Vec::new();
        for raw in req_arr(
            expected
                .get("results")
                .ok_or_else(|| format!("{label}: missing results"))?,
            &label,
        )? {
            expected_results.push(camlock::RankedDocument {
                index: opt_usize(raw, "index")?.ok_or_else(|| format!("{label}: missing index"))?,
                relevance_score: opt_f64(raw, "relevance_score")?
                    .ok_or_else(|| format!("{label}: missing relevance_score"))?,
            });
        }
        if ranking.provider != Provider::Vercel
            || ranking.model != expected_model
            || ranking.results != expected_results
        {
            return Err(format!("{label}: ranking mismatch {ranking:?}"));
        }
        let expected_usage = parse_expected_usage(expected.get("usage"))?;
        assert_usage_eq(ranking.usage.as_ref(), expected_usage.as_ref(), &label)?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/rerank"),
        &label,
    )?;
    let mut expected_payload = json!({
        "model": PINNED_MODEL,
        "query": RERANK_QUERY,
        "documents": documents,
        "return_documents": false,
    });
    if let (Some(dest), Some(cap)) = (expected_payload.as_object_mut(), top_n) {
        dest.insert("top_n".to_owned(), json!(cap.min(documents.len())));
    }
    if sent_payload(&req)? != expected_payload {
        return Err(format!("{label}: unexpected rerank payload"));
    }
    Ok(())
}

fn unsupported_operations(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let operation = req_str(item, "operation", &label)?;
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    let store = RecordingStore::failing(true, true);
    let transport = MockTransport::with_handler(|_| Err(camlock::TransportError::InvalidRequest));
    let client = Client::with_options(
        Vec::new(),
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let bad_schema = Schema::from_json_str(r#"{"type":"array"}"#);
    match operation {
        "decide" => assert_failure(
            client.decide(
                &VERCEL_APP_SETTINGS,
                "missing",
                "s",
                &BTreeMap::from([("q".to_owned(), "Ask?".to_owned())]),
                DecideOptions::default(),
            ),
            &expected,
            &label,
        )?,
        "choose" => assert_failure(
            client.choose(
                &VERCEL_APP_SETTINGS,
                "missing",
                "s",
                "Pick",
                &[
                    ChoiceOption {
                        name: "a".to_owned(),
                        description: "A".to_owned(),
                    },
                    ChoiceOption {
                        name: "b".to_owned(),
                        description: "B".to_owned(),
                    },
                ],
                ChooseOptions::default(),
            ),
            &expected,
            &label,
        )?,
        "submit_batch" => assert_failure(
            client.submit_batch(
                &VERCEL_APP_SETTINGS,
                "missing",
                &batch_items(),
                camlock::SubmitBatchOptions {
                    schema: Some(bad_schema),
                    ..camlock::SubmitBatchOptions::default()
                },
            ),
            &expected,
            &label,
        )?,
        "batch_status" => assert_failure(
            client.batch_status(&VERCEL_APP_SETTINGS, "../bad", Some(Duration::ZERO)),
            &expected,
            &label,
        )?,
        "batch_results" => assert_failure(
            client.batch_results(
                &VERCEL_APP_SETTINGS,
                "../bad",
                camlock::BatchResultsOptions {
                    schema: Some(bad_schema),
                    limit: Some(0),
                    timeout: Some(Duration::ZERO),
                    ..camlock::BatchResultsOptions::default()
                },
            ),
            &expected,
            &label,
        )?,
        "cancel_batch" => assert_failure(
            client.cancel_batch(&VERCEL_APP_SETTINGS, "../bad", Some(Duration::ZERO)),
            &expected,
            &label,
        )?,
        "delete_batch" => assert_failure(
            client.delete_batch(&VERCEL_APP_SETTINGS, "../bad", Some(Duration::ZERO)),
            &expected,
            &label,
        )?,
        other => return Err(format!("{label}: unknown unsupported operation {other}")),
    }
    if !store.actions()?.is_empty() {
        return Err(format!("{label}: expected no store actions"));
    }
    if !transport.requests()?.is_empty() {
        return Err(format!("{label}: expected no HTTP requests"));
    }
    Ok(())
}
