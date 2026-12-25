use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use camlock::{
    BatchResultsOptions, ChoiceOption, ChooseOptions, Client, ClientOptions, CompleteOptions,
    DecideOptions, EmbedOptions, ErrorCode, HttpMethod, ListModelsOptions, ModelLevel, ModelPolicy,
    Privacy, Provider, ReasoningEffort, RequestKind, RerankOptions, Schema, SubmitBatchOptions,
    Task,
};
use serde_json::{Value, json};

use super::contracts::FixtureDriver;
use super::openrouter::{
    BATCH_ID, CATALOG_MODEL, PINNED_MODEL, SERVING_MODEL, batch_items, chat_body,
    expect_single_request, expected_model_info, is_unrepresentable_request_option,
    synthetic_messages,
};
use super::{
    ExpectedError, FixtureJson, MockTransport, REQUESTY_API, REQUESTY_APP_SETTINGS,
    REQUESTY_ENV_NAME, REQUESTY_ENV_SETTINGS, RecordingStore, SYNTHETIC_KEY, assert_failure,
    assert_usage_eq, case_label, env_map, expected_error, fixture_response, header_value,
    load_fixture, opt_str, opt_u64, opt_usize, parse_error_code, parse_expected_usage, req_arr,
    req_str, requesty_env_client, sent_payload, synthetic_response,
};

pub const REQUESTY_UNREPRESENTABLE_REQUEST_OPTIONS: &[&str] = &[
    "unknown_reasoning_effort",
    "uppercase_reasoning_effort",
    "non_string_reasoning_effort",
    "negative_max_output_tokens",
    "fractional_max_output_tokens",
    "integral_float_max_output_tokens",
    "boolean_max_output_tokens",
    "string_max_output_tokens",
];

pub fn requesty_drivers() -> BTreeMap<&'static str, FixtureDriver> {
    BTreeMap::from([
        ("key_checks", key_checks as FixtureDriver),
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
        (
            "unsupported_operations",
            unsupported_operations as FixtureDriver,
        ),
    ])
}

pub fn requesty_tasks() -> Result<Vec<Task>, String> {
    let summary =
        Task::new("summary", ModelPolicy::Level(ModelLevel::Small)).map_err(|e| e.to_string())?;
    let labels = Task::new(
        "labels",
        ModelPolicy::Models(BTreeMap::from([(
            Provider::Requesty,
            PINNED_MODEL.to_owned(),
        )])),
    )
    .map_err(|e| e.to_string())?;
    Ok(vec![summary, labels])
}

fn structured_schema_value() -> Result<Value, String> {
    let fixture = load_fixture("requesty")?;
    fixture
        .get("structured")
        .and_then(|s| s.get("schema"))
        .ok_or_else(|| "missing requesty structured.schema".to_owned())?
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
    expected_timeout: Duration,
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
    let expected_url = format!("{REQUESTY_API}/models");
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
        if req.timeout != expected_timeout {
            return Err(format!(
                "{label}: expected {expected_timeout:?} timeout, got {:?}",
                req.timeout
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
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    let result = client.test_connection(&REQUESTY_ENV_SETTINGS, None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        result.map_err(|err| format!("{label}: unexpected error {err}"))?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{REQUESTY_API}/models"),
        &label,
    )?;
    if req.timeout != Duration::from_secs(10) {
        return Err(format!(
            "{label}: expected 10s timeout, got {:?}",
            req.timeout
        ));
    }
    if req.body.is_some() {
        return Err(format!("{label}: expected no request body"));
    }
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
        ModelPolicy::Models(BTreeMap::from([(Provider::Requesty, model.to_owned())])),
        privacy,
    )
    .map_err(|err| err.to_string())?;
    let transport = catalog_transport(item)?;
    let client = Client::with_options(
        vec![task],
        ClientOptions {
            key_store: Some(Arc::new(RecordingStore::failing(true, true))),
            environment: Some(env_map([(REQUESTY_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.model_info(Provider::Requesty, "catalog", None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let info = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = expected_model_info(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            Provider::Requesty,
            &label,
        )?;
        if info != expected {
            return Err(format!(
                "{label}: model_info mismatch: actual={info:?} expected={expected:?}"
            ));
        }
    }
    check_catalog_requests(&transport, item, Duration::from_secs(10), &label)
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
            environment: Some(env_map([(REQUESTY_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.list_models(
        Provider::Requesty,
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
            expected.push(expected_model_info(entry, Provider::Requesty, &label)?);
        }
        if models != expected {
            return Err(format!(
                "{label}: model list mismatch: actual={models:?} expected={expected:?}"
            ));
        }
    }
    check_catalog_requests(&transport, item, Duration::from_secs(30), &label)
}

fn http_errors(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let fallback = if item.contains_key("body") {
        None
    } else {
        Some(SYNTHETIC_KEY.as_bytes())
    };
    let transport = MockTransport::respond_with(fixture_response(item, fallback)?);
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    assert_failure(
        client.complete(
            &REQUESTY_ENV_SETTINGS,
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
        &format!("{REQUESTY_API}/chat/completions"),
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
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    assert_failure(
        client.complete(
            &REQUESTY_ENV_SETTINGS,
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
        &format!("{REQUESTY_API}/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn completion_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    assert_failure(
        client.complete(
            &REQUESTY_ENV_SETTINGS,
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
        &format!("{REQUESTY_API}/chat/completions"),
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
                &REQUESTY_APP_SETTINGS,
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
        Provider::Requesty,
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
            &REQUESTY_APP_SETTINGS,
            "summary",
            &synthetic_messages(),
            call_options,
        )
        .map_err(|err| format!("{label}: unexpected error {err}"))?;
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{REQUESTY_API}/chat/completions"),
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
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    let completion = client
        .complete(
            &REQUESTY_ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        )
        .map_err(|err| format!("{label}: unexpected error {err}"))?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{REQUESTY_API}/chat/completions"),
        &label,
    )?;
    if completion.provider != Provider::Requesty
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

    let task = Task::new(
        "labels",
        ModelPolicy::Models(BTreeMap::from([(
            Provider::Requesty,
            PINNED_MODEL.to_owned(),
        )])),
    )
    .map_err(|e| e.to_string())?;
    let body = serde_json::to_vec(&chat_body(valid_text)).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, body));
    let client = requesty_env_client(transport.clone(), vec![task])?;
    let original = schema_val.clone();
    let completion = client
        .complete(
            &REQUESTY_ENV_SETTINGS,
            "labels",
            &synthetic_messages(),
            CompleteOptions {
                schema: Some(Schema::from_value(schema_val.clone())),
                timeout: None,
                reasoning_effort: None,
                max_output_tokens: None,
            },
        )
        .map_err(|err| format!("structured (standard): unexpected error {err}"))?;
    if schema_val != original {
        return Err("structured (standard): schema mutated".to_owned());
    }
    if completion.provider != Provider::Requesty
        || completion.model != SERVING_MODEL
        || completion.text != valid_text
        || completion.parsed.as_ref() != Some(expected)
        || completion.usage.is_some()
    {
        return Err(format!(
            "structured (standard): completion mismatch {completion:?}"
        ));
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{REQUESTY_API}/chat/completions"),
        "structured (standard)",
    )?;
    let expected_payload = json!({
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
    let payload = sent_payload(&req)?;
    if payload != expected_payload {
        return Err(format!(
            "structured (standard): unexpected payload {payload}"
        ));
    }

    assert_structured_privacy_gated()?;
    Ok(())
}

fn assert_structured_privacy_gated() -> Result<(), String> {
    for privacy in [Privacy::NoTraining, Privacy::Zdr] {
        let private_task = Task::with_privacy(
            "labels",
            ModelPolicy::Models(BTreeMap::from([(
                Provider::Requesty,
                PINNED_MODEL.to_owned(),
            )])),
            privacy,
        )
        .map_err(|e| e.to_string())?;
        let store = RecordingStore::failing(true, true);
        let no_net = MockTransport::with_handler(|_| Err(camlock::TransportError::InvalidRequest));
        let private_client = Client::with_options(
            vec![private_task],
            ClientOptions {
                key_store: Some(Arc::new(store.clone())),
                environment: Some(env_map([])),
                transport: Some(Arc::new(no_net.clone())),
            },
        )
        .map_err(|e| e.to_string())?;
        assert_failure(
            private_client.complete(
                &REQUESTY_APP_SETTINGS,
                "labels",
                &synthetic_messages(),
                CompleteOptions {
                    schema: Some(Schema::from_json_str(r#"{"type":"array"}"#)),
                    ..CompleteOptions::default()
                },
            ),
            &ExpectedError {
                code: ErrorCode::InvalidRequest,
                status_code: None,
                expect_no_status: true,
                retry_after: None,
            },
            &format!("structured ({privacy:?})"),
        )?;
        if !store.actions()?.is_empty() {
            return Err(format!(
                "structured ({privacy:?}): expected no store actions"
            ));
        }
        if !no_net.requests()?.is_empty() {
            return Err(format!(
                "structured ({privacy:?}): expected no HTTP requests"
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
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    assert_failure(
        client.complete(
            &REQUESTY_ENV_SETTINGS,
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
        &format!("{REQUESTY_API}/chat/completions"),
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
    let client = requesty_env_client(transport.clone(), requesty_tasks()?)?;
    let result = client.embed(
        &REQUESTY_ENV_SETTINGS,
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
        if embeddings.provider != Provider::Requesty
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
        &format!("{REQUESTY_API}/embeddings"),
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
    let valid_timeout = Some(Duration::from_secs(5));
    match operation {
        "key_status" => {
            assert_failure(client.key_status(&REQUESTY_APP_SETTINGS), &expected, &label)?;
        }
        "rerank" | "decide" | "choose" => {
            call_unsupported_single_op(&client, operation, valid_timeout, &expected, &label)?;
        }
        other => {
            call_unsupported_batch_op(
                &client,
                other,
                bad_schema,
                valid_timeout,
                &expected,
                &label,
            )?;
        }
    }
    if !store.actions()?.is_empty() {
        return Err(format!("{label}: expected no store actions"));
    }
    if !transport.requests()?.is_empty() {
        return Err(format!("{label}: expected no HTTP requests"));
    }
    Ok(())
}

fn call_unsupported_single_op(
    client: &Client,
    operation: &str,
    valid_timeout: Option<Duration>,
    expected: &ExpectedError,
    label: &str,
) -> Result<(), String> {
    match operation {
        "rerank" => assert_failure(
            client.rerank(
                &REQUESTY_APP_SETTINGS,
                "missing",
                "Synthetic query",
                &["Synthetic doc".to_owned()],
                RerankOptions {
                    top_n: Some(1),
                    timeout: valid_timeout,
                },
            ),
            expected,
            label,
        ),
        "decide" => assert_failure(
            client.decide(
                &REQUESTY_APP_SETTINGS,
                "missing",
                "Synthetic state",
                &BTreeMap::from([("q".to_owned(), "Ask?".to_owned())]),
                DecideOptions {
                    timeout: valid_timeout,
                },
            ),
            expected,
            label,
        ),
        "choose" => assert_failure(
            client.choose(
                &REQUESTY_APP_SETTINGS,
                "missing",
                "Synthetic state",
                "Pick one",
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
                ChooseOptions {
                    timeout: valid_timeout,
                },
            ),
            expected,
            label,
        ),
        other => Err(format!("{label}: unknown unsupported operation {other}")),
    }
}

fn call_unsupported_batch_op(
    client: &Client,
    operation: &str,
    bad_schema: Schema,
    valid_timeout: Option<Duration>,
    expected: &ExpectedError,
    label: &str,
) -> Result<(), String> {
    match operation {
        "submit_batch" => assert_failure(
            client.submit_batch(
                &REQUESTY_APP_SETTINGS,
                "missing",
                &batch_items(),
                SubmitBatchOptions {
                    schema: Some(bad_schema),
                    timeout: valid_timeout,
                    ..SubmitBatchOptions::default()
                },
            ),
            expected,
            label,
        ),
        "batch_status" => assert_failure(
            client.batch_status(&REQUESTY_APP_SETTINGS, BATCH_ID, valid_timeout),
            expected,
            label,
        ),
        "batch_results" => assert_failure(
            client.batch_results(
                &REQUESTY_APP_SETTINGS,
                BATCH_ID,
                BatchResultsOptions {
                    schema: Some(bad_schema),
                    cursor: Some("c1".to_owned()),
                    limit: Some(10),
                    timeout: valid_timeout,
                },
            ),
            expected,
            label,
        ),
        "cancel_batch" => assert_failure(
            client.cancel_batch(&REQUESTY_APP_SETTINGS, BATCH_ID, valid_timeout),
            expected,
            label,
        ),
        "delete_batch" => assert_failure(
            client.delete_batch(&REQUESTY_APP_SETTINGS, BATCH_ID, valid_timeout),
            expected,
            label,
        ),
        other => Err(format!("{label}: unknown unsupported operation {other}")),
    }
}
