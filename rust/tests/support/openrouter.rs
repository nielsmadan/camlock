use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use camlock::{
    BatchCounts, BatchJob, BatchRequest, BatchResultsOptions, BatchResultsPage, BatchStatus,
    Choice, ChoiceOption, ChooseOptions, Client, ClientOptions, CompleteOptions, DecideOptions,
    EmbedOptions, ErrorCode, HttpMethod, HttpRequest, KeyLimitStatus, KeyStatus, ListModelsOptions,
    Message, ModelInfo, ModelLevel, ModelPolicy, ModelPricing, Privacy, Provider, ReasoningEffort,
    RequestKind, RerankOptions, Schema, Task,
};
use serde_json::{Map, Value, json};

use super::contracts::FixtureDriver;
use super::{
    API, APP_SETTINGS, ENV_NAME, ENV_SETTINGS, ExpectedError, FixtureJson, MockTransport,
    RecordingStore, SYNTHETIC_KEY, assert_eq_set, assert_failure, assert_no_secrets,
    assert_usage_eq, case_label, env_client, env_map, expected_error, fixture_response,
    header_value, json_object_keys, load_fixture, opt_f64, opt_str, opt_u16, opt_u64, opt_usize,
    parse_error_code, parse_expected_usage, req_arr, req_str, sent_payload, synthetic_response,
};

pub const PINNED_MODEL: &str = "example/pinned-model-v2";
pub const SERVING_MODEL: &str = "example/serving-model-v2";
pub const CATALOG_MODEL: &str = "example/chat-model";
pub const BATCH_ID: &str = "batch_synthetic01";
pub const VALID_STRUCTURED_TEXT: &str = r#"{"labels":[{"name":"draft","confidence":0.5}]}"#;
const DECISION_STATE: &str = "Synthetic prompt";
const CHOICE_INSTRUCTIONS: &str = "Synthetic prompt: which team owns this?";
const RERANK_QUERY: &str = "Synthetic prompt query";

pub const UNREPRESENTABLE_REQUEST_OPTIONS: &[&str] = &[
    "unknown_reasoning_effort",
    "uppercase_reasoning_effort",
    "non_string_reasoning_effort",
    "negative_max_output_tokens",
    "fractional_max_output_tokens",
    "integral_float_max_output_tokens",
    "boolean_max_output_tokens",
    "string_max_output_tokens",
];

pub fn openrouter_drivers() -> BTreeMap<&'static str, FixtureDriver> {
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
        ("embedded_errors", embedded_errors as FixtureDriver),
        ("completion_choices", completion_choices as FixtureDriver),
        (
            "completion_responses",
            completion_responses as FixtureDriver,
        ),
        ("request_options", request_options as FixtureDriver),
        ("usage", usage as FixtureDriver),
        ("decision_responses", decision_responses as FixtureDriver),
        ("choice_responses", choice_responses as FixtureDriver),
        ("embedding_responses", embedding_responses as FixtureDriver),
        ("rerank_responses", rerank_responses as FixtureDriver),
        ("structured", structured as FixtureDriver),
        (
            "structured.invalid_text",
            structured_invalid_text as FixtureDriver,
        ),
        (
            "batch_submit_responses",
            batch_submit_responses as FixtureDriver,
        ),
        (
            "batch_status_responses",
            batch_status_responses as FixtureDriver,
        ),
        (
            "batch_results_responses",
            batch_results_responses as FixtureDriver,
        ),
        (
            "batch_cancel_responses",
            batch_cancel_responses as FixtureDriver,
        ),
        (
            "batch_delete_responses",
            batch_delete_responses as FixtureDriver,
        ),
    ])
}

pub fn standard_tasks() -> Result<Vec<Task>, String> {
    let summary =
        Task::new("summary", ModelPolicy::Level(ModelLevel::Small)).map_err(|e| e.to_string())?;
    let labels = Task::new(
        "labels",
        ModelPolicy::Models(BTreeMap::from([(
            Provider::OpenRouter,
            PINNED_MODEL.to_owned(),
        )])),
    )
    .map_err(|e| e.to_string())?;
    Ok(vec![summary, labels])
}

pub fn synthetic_messages() -> Vec<Message> {
    vec![
        Message::system("Keep it short."),
        Message::user("Synthetic prompt"),
    ]
}

pub fn batch_items() -> Vec<BatchRequest> {
    vec![
        BatchRequest {
            id: "first".to_owned(),
            messages: vec![Message::user("Synthetic prompt one")],
            reasoning_effort: None,
            max_output_tokens: None,
        },
        BatchRequest {
            id: "second".to_owned(),
            messages: vec![
                Message::system("Keep it short."),
                Message::user("Synthetic prompt two"),
            ],
            reasoning_effort: Some(ReasoningEffort::High),
            max_output_tokens: Some(128),
        },
    ]
}

pub fn chat_body(text: &str) -> Value {
    json!({
        "model": SERVING_MODEL,
        "choices": [
            {
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": text,
                }
            }
        ]
    })
}

pub fn structured_schema_value() -> Result<Value, String> {
    let fixture = load_fixture("openrouter")?;
    fixture
        .get("structured")
        .and_then(|s| s.get("schema"))
        .ok_or_else(|| "missing structured.schema".to_owned())?
        .to_serde_value()
}

pub fn structured_expected() -> Result<Map<String, Value>, String> {
    let fixture = load_fixture("openrouter")?;
    let value = fixture
        .get("structured")
        .and_then(|s| s.get("expected"))
        .ok_or_else(|| "missing structured.expected".to_owned())?
        .to_serde_value()?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| "structured.expected must be object".to_owned())
}

pub fn is_unrepresentable_request_option(item: &FixtureJson) -> bool {
    let Some(options) = item.get("options") else {
        return false;
    };
    if let Some(effort) = options.get("reasoning_effort")
        && !effort.is_null()
    {
        let valid = effort
            .as_str()
            .is_some_and(|raw| serde_json::from_value::<ReasoningEffort>(json!(raw)).is_ok());
        if !valid {
            return true;
        }
    }
    if let Some(tokens) = options.get("max_output_tokens")
        && !tokens.is_null()
        && tokens.as_u64().is_none()
    {
        return true;
    }
    false
}

pub fn expect_single_request(
    transport: &MockTransport,
    method: HttpMethod,
    url: &str,
    label: &str,
) -> Result<HttpRequest, String> {
    let requests = transport.requests()?;
    if requests.len() != 1 {
        return Err(format!(
            "{label}: expected 1 request, got {}",
            requests.len()
        ));
    }
    let req = requests
        .into_iter()
        .next()
        .ok_or_else(|| format!("{label}: missing request"))?;
    if req.method != method || req.url != url {
        return Err(format!(
            "{label}: expected {method:?} {url}, got {:?} {}",
            req.method, req.url
        ));
    }
    if header_value(&req, "Authorization") != Some(&format!("Bearer {SYNTHETIC_KEY}")) {
        return Err(format!("{label}: missing or wrong Authorization header"));
    }
    if header_value(&req, "Accept-Encoding") != Some("identity") {
        return Err(format!("{label}: missing Accept-Encoding: identity"));
    }
    Ok(req)
}

fn catalog_route(url: &str) -> Result<&'static str, String> {
    let without_query = url.split('?').next().unwrap_or(url);
    if without_query.ends_with("/api/v1/endpoints/zdr") {
        Ok("zdr")
    } else if without_query.ends_with("/api/v1/models") {
        Ok("list")
    } else if without_query.contains("/api/v1/model/") {
        Ok("model")
    } else {
        Err(format!("unexpected catalog URL: {url}"))
    }
}

fn catalog_transport(item: &FixtureJson) -> Result<MockTransport, String> {
    let responses = item
        .get("responses")
        .filter(|value| value.is_object())
        .cloned()
        .ok_or_else(|| "missing responses".to_owned())?;
    Ok(MockTransport::with_handler(move |request| {
        let route =
            catalog_route(&request.url).map_err(|_| camlock::TransportError::InvalidRequest)?;
        let Some(raw) = responses.get(route) else {
            return Err(camlock::TransportError::InvalidRequest);
        };
        fixture_response(raw, None).map_err(|_| camlock::TransportError::InvalidResponse)
    }))
}

fn check_catalog_requests(
    transport: &MockTransport,
    item: &FixtureJson,
    expected_urls: &BTreeMap<&'static str, String>,
    label: &str,
) -> Result<(), String> {
    let responses = item
        .get("responses")
        .and_then(FixtureJson::as_object)
        .ok_or_else(|| format!("{label}: missing responses"))?;
    let requests = transport.requests()?;
    let mut actual_routes = Vec::with_capacity(requests.len());
    for req in &requests {
        let route = catalog_route(&req.url)?;
        actual_routes.push(route);
        if req.method != HttpMethod::Get {
            return Err(format!("{label}: catalog request must be GET"));
        }
        let expected_url = expected_urls
            .get(route)
            .ok_or_else(|| format!("{label}: unexpected route {route}"))?;
        if req.url != *expected_url {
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
    let expected_routes: Vec<&str> = responses.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq_set(actual_routes, expected_routes, label)
}

pub fn expected_model_info(
    value: &FixtureJson,
    provider: Provider,
    label: &str,
) -> Result<ModelInfo, String> {
    let pricing = value
        .get("pricing")
        .ok_or_else(|| format!("{label}: missing pricing"))?;
    let mut request_kinds = BTreeSet::new();
    for entry in req_arr(
        value
            .get("request_kinds")
            .ok_or_else(|| format!("{label}: missing request_kinds"))?,
        label,
    )? {
        let raw_kind = entry
            .as_str()
            .ok_or_else(|| format!("{label}: request kind must be string"))?;
        let kind: RequestKind = serde_json::from_value(json!(raw_kind))
            .map_err(|err| format!("{label}: invalid request kind {raw_kind}: {err}"))?;
        request_kinds.insert(kind);
    }
    Ok(ModelInfo {
        provider,
        model: req_str(value, "model", label)?.to_owned(),
        name: opt_str(value, "name").map(str::to_owned),
        context_length: opt_u64(value, "context_length")?,
        pricing: ModelPricing {
            prompt: opt_str(pricing, "prompt").map(str::to_owned),
            completion: opt_str(pricing, "completion").map(str::to_owned),
            request: opt_str(pricing, "request").map(str::to_owned),
            input_cache_read: opt_str(pricing, "input_cache_read").map(str::to_owned),
            input_cache_write: opt_str(pricing, "input_cache_write").map(str::to_owned),
        },
        request_kinds,
        structured_output: value
            .get("structured_output")
            .and_then(FixtureJson::as_bool)
            .unwrap_or(false),
        zdr_available: value
            .get("zdr_available")
            .and_then(FixtureJson::as_bool)
            .unwrap_or(false),
    })
}

fn expected_batch_job(value: &FixtureJson, label: &str) -> Result<BatchJob, String> {
    let status: BatchStatus = serde_json::from_value(json!(req_str(value, "status", label)?))
        .map_err(|err| format!("{label}: invalid batch status: {err}"))?;
    let counts = match value.get("counts") {
        None | Some(FixtureJson::Null) => None,
        Some(raw) => Some(BatchCounts {
            total: opt_u64(raw, "total")?.ok_or_else(|| "missing total".to_owned())?,
            completed: opt_u64(raw, "completed")?.ok_or_else(|| "missing completed".to_owned())?,
            failed: opt_u64(raw, "failed")?.ok_or_else(|| "missing failed".to_owned())?,
        }),
    };
    Ok(BatchJob {
        provider: Provider::OpenRouter,
        id: req_str(value, "id", label)?.to_owned(),
        status,
        model: opt_str(value, "model").map(str::to_owned),
        counts,
        created_at: opt_u64(value, "created_at")?,
        expires_at: opt_u64(value, "expires_at")?,
        finalized_at: opt_u64(value, "finalized_at")?,
        usage: parse_expected_usage(value.get("usage"))?,
    })
}

fn key_checks(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.test_connection(&ENV_SETTINGS, None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        result.map_err(|err| format!("{label}: unexpected error {err}"))?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{API}/v1/key"),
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
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.key_status(&ENV_SETTINGS);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let status = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = item
            .get("expected")
            .ok_or_else(|| format!("{label}: missing expected"))?;
        if req_str(expected, "kind", &label)? != "key_limit" {
            return Err(format!("{label}: expected kind key_limit"));
        }
        let expected_status = KeyStatus::KeyLimit(KeyLimitStatus {
            provider: Provider::OpenRouter,
            limit: opt_f64(expected, "limit")?,
            remaining: opt_f64(expected, "remaining")?,
            limit_reset: opt_str(expected, "limit_reset").map(str::to_owned),
            usage: opt_f64(expected, "usage")?,
            expires_at: opt_str(expected, "expires_at").map(str::to_owned),
        });
        if status.provider() != Provider::OpenRouter || status != expected_status {
            return Err(format!(
                "{label}: status mismatch: actual={status:?} expected={expected_status:?}"
            ));
        }
    }
    let _ = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{API}/v1/key"),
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
        ModelPolicy::Models(BTreeMap::from([(Provider::OpenRouter, model.to_owned())])),
        privacy,
    )
    .map_err(|err| err.to_string())?;
    let transport = catalog_transport(item)?;
    let client = Client::with_options(
        vec![task],
        ClientOptions {
            key_store: Some(Arc::new(RecordingStore::failing(true, true))),
            environment: Some(env_map([(ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.model_info(Provider::OpenRouter, "catalog", None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let info = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = expected_model_info(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            Provider::OpenRouter,
            &label,
        )?;
        if info != expected {
            return Err(format!(
                "{label}: model_info mismatch: actual={info:?} expected={expected:?}"
            ));
        }
    }
    let urls = BTreeMap::from([
        ("model", format!("{API}/v1/model/{model}")),
        ("zdr", format!("{API}/v1/endpoints/zdr")),
    ]);
    check_catalog_requests(&transport, item, &urls, &label)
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
            environment: Some(env_map([(ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.list_models(
        Provider::OpenRouter,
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
            expected.push(expected_model_info(entry, Provider::OpenRouter, &label)?);
        }
        if models != expected {
            return Err(format!(
                "{label}: model list mismatch: actual={models:?} expected={expected:?}"
            ));
        }
    }
    let modality = match kind {
        RequestKind::Completion => "text",
        RequestKind::Decision => "decisions",
        RequestKind::Embedding => "embeddings",
        RequestKind::Rerank => "rerank",
        _ => return Err(format!("{label}: unhandled kind {kind}")),
    };
    let urls = BTreeMap::from([
        (
            "list",
            format!("{API}/v1/models?output_modalities={modality}"),
        ),
        ("zdr", format!("{API}/v1/endpoints/zdr")),
    ]);
    check_catalog_requests(&transport, item, &urls, &label)
}

fn http_errors(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let fallback = if item.contains_key("body") {
        None
    } else {
        Some(SYNTHETIC_KEY.as_bytes())
    };
    let transport = MockTransport::respond_with(fixture_response(item, fallback)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    assert_failure(
        client.complete(
            &ENV_SETTINGS,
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
        &format!("{API}/v1/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn embedded_errors(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let details = item
        .get("details")
        .ok_or_else(|| format!("{label}: missing details"))?
        .to_serde_value()?;
    let mut body = chat_body("Synthetic answer");
    let field = opt_str(item, "field").unwrap_or("");
    let obj = body
        .as_object_mut()
        .ok_or_else(|| "chat body not object".to_owned())?;
    if field == "top_level" {
        obj.insert("error".to_owned(), details);
    } else if field == "first_choice" {
        let first = obj
            .get_mut("choices")
            .and_then(Value::as_array_mut)
            .and_then(|arr| arr.first_mut())
            .and_then(Value::as_object_mut)
            .ok_or_else(|| "missing first choice".to_owned())?;
        first.insert("error".to_owned(), details);
    } else {
        let choices = obj
            .get_mut("choices")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| "missing choices".to_owned())?;
        choices.push(json!({ "error": details }));
    }
    let code = parse_error_code(req_str(item, "error", &label)?)?;
    let encoded = serde_json::to_vec(&body).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, encoded));
    let client = env_client(transport.clone(), standard_tasks()?)?;
    assert_failure(
        client.complete(
            &ENV_SETTINGS,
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
        &format!("{API}/v1/chat/completions"),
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
    let client = env_client(transport.clone(), standard_tasks()?)?;
    assert_failure(
        client.complete(
            &ENV_SETTINGS,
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
        &format!("{API}/v1/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn completion_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let expected = expected_error(item)?.ok_or_else(|| format!("{label}: missing error"))?;
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    assert_failure(
        client.complete(
            &ENV_SETTINGS,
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
        &format!("{API}/v1/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn request_options(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    if is_unrepresentable_request_option(item) {
        return Ok(());
    }
    let options = item
        .get("options")
        .ok_or_else(|| format!("{label}: missing options"))?;
    let reasoning_effort = match options.get("reasoning_effort") {
        None | Some(FixtureJson::Null) => None,
        Some(raw) => Some(
            serde_json::from_value::<ReasoningEffort>(json!(req_str(
                options,
                "reasoning_effort",
                &label
            )?))
            .map_err(|err| format!("{label}: bad reasoning_effort {raw:?}: {err}"))?,
        ),
    };
    let max_output_tokens = opt_u64(options, "max_output_tokens")?;
    let body = serde_json::to_vec(&chat_body("Synthetic answer")).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, body));
    let store = RecordingStore::new(Some(SYNTHETIC_KEY));
    let client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|err| err.to_string())?;
    let result = client.complete(
        &APP_SETTINGS,
        "summary",
        &synthetic_messages(),
        CompleteOptions {
            schema: None,
            timeout: None,
            reasoning_effort,
            max_output_tokens,
        },
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
        if !transport.requests()?.is_empty() {
            return Err(format!("{label}: expected no HTTP requests"));
        }
        if !store.actions()?.is_empty() {
            return Err(format!("{label}: expected no store actions"));
        }
        return Ok(());
    }
    result.map_err(|err| format!("{label}: unexpected error {err}"))?;
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{API}/v1/chat/completions"),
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
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let completion = client
        .complete(
            &ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        )
        .map_err(|err| format!("{label}: unexpected error {err}"))?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{API}/v1/chat/completions"),
        &label,
    )?;
    if completion.provider != Provider::OpenRouter
        || completion.model != SERVING_MODEL
        || completion.text != "Synthetic answer"
        || completion.parsed.is_some()
    {
        return Err(format!("{label}: unexpected completion {completion:?}"));
    }
    let expected = parse_expected_usage(item.get("expected"))?;
    assert_usage_eq(completion.usage.as_ref(), expected.as_ref(), &label)
}

fn decision_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let questions = BTreeMap::from([
        (
            "needs-review".to_owned(),
            "Does the record need more review?".to_owned(),
        ),
        (
            "seen".to_owned(),
            "Has a reviewer already read the record?".to_owned(),
        ),
    ]);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.decide(
        &ENV_SETTINGS,
        "labels",
        DECISION_STATE,
        &questions,
        DecideOptions::default(),
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let decision = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let body_model = item
            .get("body")
            .and_then(|b| opt_str(b, "model"))
            .ok_or_else(|| format!("{label}: missing body.model"))?;
        let expected_answers_obj = item
            .get("answers")
            .and_then(FixtureJson::as_object)
            .ok_or_else(|| format!("{label}: missing answers"))?;
        let mut expected_answers = BTreeMap::new();
        for (k, v) in expected_answers_obj {
            let prob = v
                .as_f64()
                .ok_or_else(|| format!("{label}: answer {k} must be float"))?;
            expected_answers.insert(k.clone(), prob);
        }
        if decision.provider != Provider::OpenRouter
            || decision.model != body_model
            || decision.answers != expected_answers
        {
            return Err(format!("{label}: decision mismatch {decision:?}"));
        }
        let expected_usage = parse_expected_usage(item.get("usage"))?;
        assert_usage_eq(decision.usage.as_ref(), expected_usage.as_ref(), &label)?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{API}/alpha/decisions"),
        &label,
    )?;
    let expected_payload = json!({
        "model": PINNED_MODEL,
        "state": DECISION_STATE,
        "questions": {
            "needs-review": {
                "type": "noul",
                "instructions": "Does the record need more review?",
            },
            "seen": {
                "type": "noul",
                "instructions": "Has a reviewer already read the record?",
            },
        },
    });
    if sent_payload(&req)? != expected_payload {
        return Err(format!("{label}: unexpected decide payload"));
    }
    Ok(())
}

fn choice_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let options = vec![
        ChoiceOption {
            name: "account".to_owned(),
            description: "Synthetic prompt: sign-in and profile".to_owned(),
        },
        ChoiceOption {
            name: "frontend".to_owned(),
            description: "Synthetic prompt: screens and layout".to_owned(),
        },
        ChoiceOption {
            name: "payments".to_owned(),
            description: "Synthetic prompt: billing & refunds".to_owned(),
        },
    ];
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.choose(
        &ENV_SETTINGS,
        "labels",
        DECISION_STATE,
        CHOICE_INSTRUCTIONS,
        &options,
        ChooseOptions::default(),
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let choice = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        assert_choice_result(&choice, item, &options, &label)?;
    }
    assert_choice_request(&transport, &label)
}

fn assert_choice_result(
    choice: &Choice,
    item: &FixtureJson,
    options: &[ChoiceOption],
    label: &str,
) -> Result<(), String> {
    let body_model = item
        .get("body")
        .and_then(|b| opt_str(b, "model"))
        .ok_or_else(|| format!("{label}: missing body.model"))?;
    let expected = item
        .get("expected")
        .ok_or_else(|| format!("{label}: missing expected"))?;
    let expected_winner = req_str(expected, "winner", label)?;
    let probs = expected
        .get("probabilities")
        .ok_or_else(|| format!("{label}: missing probabilities"))?;
    let expected_probs: Vec<(String, f64)> = options
        .iter()
        .map(|opt| {
            let p = probs
                .get(&opt.name)
                .and_then(FixtureJson::as_f64)
                .ok_or_else(|| format!("{label}: missing prob for {}", opt.name))?;
            Ok((opt.name.clone(), p))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let actual_probs: Vec<(String, f64)> = choice
        .probabilities
        .iter()
        .map(|p| (p.option.clone(), p.probability))
        .collect();
    if choice.provider != Provider::OpenRouter
        || choice.model != body_model
        || choice.winner != expected_winner
        || actual_probs != expected_probs
    {
        return Err(format!("{label}: choice mismatch {choice:?}"));
    }
    let expected_usage = parse_expected_usage(expected.get("usage"))?;
    assert_usage_eq(choice.usage.as_ref(), expected_usage.as_ref(), label)
}

fn assert_choice_request(transport: &MockTransport, label: &str) -> Result<(), String> {
    let req = expect_single_request(
        transport,
        HttpMethod::Post,
        &format!("{API}/alpha/decisions"),
        label,
    )?;
    let expected_payload = json!({
        "model": PINNED_MODEL,
        "state": DECISION_STATE,
        "questions": {
            "choice": {
                "type": "choice",
                "instructions": CHOICE_INSTRUCTIONS,
                "criteria": {
                    "account": "Synthetic prompt: sign-in and profile",
                    "frontend": "Synthetic prompt: screens and layout",
                    "payments": "Synthetic prompt: billing & refunds",
                }
            }
        }
    });
    if sent_payload(&req)? != expected_payload {
        return Err(format!("{label}: unexpected choose payload"));
    }
    let body = req
        .body
        .as_deref()
        .ok_or_else(|| format!("{label}: missing choose body"))?;
    let body_text = std::str::from_utf8(body).map_err(|err| err.to_string())?;
    let criteria_marker = r#""criteria":{"#;
    let start = body_text
        .find(criteria_marker)
        .ok_or_else(|| format!("{label}: missing criteria in payload"))?
        + criteria_marker.len()
        - 1;
    let slice = body_text
        .get(start..)
        .ok_or_else(|| format!("{label}: bad slice"))?;
    let end = slice
        .find('}')
        .ok_or_else(|| format!("{label}: missing closing brace"))?;
    let criteria_slice = slice
        .get(..=end)
        .ok_or_else(|| format!("{label}: bad criteria slice"))?;
    let order = json_object_keys(criteria_slice.as_bytes())?;
    if order != vec!["account", "frontend", "payments"] {
        return Err(format!("{label}: criteria key order mismatch: {order:?}"));
    }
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
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.embed(
        &ENV_SETTINGS,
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
        if embeddings.provider != Provider::OpenRouter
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
        &format!("{API}/v1/embeddings"),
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
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.rerank(
        &ENV_SETTINGS,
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
        let body_model = item
            .get("body")
            .and_then(|b| opt_str(b, "model"))
            .ok_or_else(|| format!("{label}: missing body.model"))?;
        let expected = item
            .get("expected")
            .ok_or_else(|| format!("{label}: missing expected"))?;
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
        if ranking.provider != Provider::OpenRouter
            || ranking.model != body_model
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
        &format!("{API}/v1/rerank"),
        &label,
    )?;
    let mut expected_payload = json!({
        "model": PINNED_MODEL,
        "query": RERANK_QUERY,
        "documents": documents,
    });
    if let (Some(dest), Some(cap)) = (expected_payload.as_object_mut(), top_n) {
        dest.insert("top_n".to_owned(), json!(cap.min(documents.len())));
    }
    if sent_payload(&req)? != expected_payload {
        return Err(format!("{label}: unexpected rerank payload"));
    }
    Ok(())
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
    let body = serde_json::to_vec(&chat_body(valid_text)).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, body));
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let original = schema_val.clone();
    let completion = client
        .complete(
            &ENV_SETTINGS,
            "labels",
            &synthetic_messages(),
            CompleteOptions {
                schema: Some(Schema::from_value(schema_val.clone())),
                timeout: None,
                reasoning_effort: None,
                max_output_tokens: None,
            },
        )
        .map_err(|err| format!("structured: unexpected error {err}"))?;
    if schema_val != original {
        return Err("structured: schema mutated".to_owned());
    }
    if completion.provider != Provider::OpenRouter
        || completion.model != SERVING_MODEL
        || completion.text != valid_text
        || completion.parsed.as_ref() != Some(expected)
        || completion.usage.is_some()
    {
        return Err(format!("structured: completion mismatch {completion:?}"));
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{API}/v1/chat/completions"),
        "structured",
    )?;
    let payload = sent_payload(&req)?;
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
        "provider": { "require_parameters": true },
    });
    if payload != expected_payload {
        return Err(format!("structured: unexpected payload {payload}"));
    }
    Ok(())
}

fn structured_invalid_text(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let text = req_str(item, "text", &label)?;
    let schema = Schema::from_value(structured_schema_value()?);
    let body = serde_json::to_vec(&chat_body(text)).map_err(|err| err.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, body));
    let client = env_client(transport.clone(), standard_tasks()?)?;
    assert_failure(
        client.complete(
            &ENV_SETTINGS,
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
        &format!("{API}/v1/chat/completions"),
        &label,
    )?;
    Ok(())
}

fn batch_submit_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.submit_batch(
        &ENV_SETTINGS,
        "labels",
        &batch_items(),
        camlock::SubmitBatchOptions::default(),
    );
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let job = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = expected_batch_job(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            &label,
        )?;
        if job != expected {
            return Err(format!(
                "{label}: job mismatch: actual={job:?} expected={expected:?}"
            ));
        }
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{API}/v1/batches"),
        &label,
    )?;
    let body = req
        .body
        .as_deref()
        .ok_or_else(|| format!("{label}: missing batch body"))?;
    let keys = json_object_keys(body)?;
    if keys != vec!["endpoint", "model", "requests"] {
        return Err(format!("{label}: unexpected batch key order {keys:?}"));
    }
    let expected_payload = json!({
        "endpoint": "/v1/chat/completions",
        "model": PINNED_MODEL,
        "requests": [
            {
                "custom_id": "first",
                "body": {
                    "model": PINNED_MODEL,
                    "messages": [
                        { "role": "user", "content": "Synthetic prompt one" },
                    ],
                    "stream": false,
                },
            },
            {
                "custom_id": "second",
                "body": {
                    "model": PINNED_MODEL,
                    "messages": [
                        { "role": "system", "content": "Keep it short." },
                        { "role": "user", "content": "Synthetic prompt two" },
                    ],
                    "stream": false,
                    "reasoning": { "effort": "high" },
                    "max_tokens": 128,
                },
            },
        ],
    });
    let actual_payload = sent_payload(&req)?;
    if actual_payload != expected_payload {
        return Err(format!(
            "{label}: batch payload mismatch: actual={actual_payload} expected={expected_payload}"
        ));
    }
    Ok(())
}

fn batch_status_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.batch_status(&ENV_SETTINGS, BATCH_ID, None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let job = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = expected_batch_job(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            &label,
        )?;
        if job != expected {
            return Err(format!(
                "{label}: job mismatch: actual={job:?} expected={expected:?}"
            ));
        }
        assert_no_secrets(&format!("{job:?}"), &label)?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{API}/v1/batches/{BATCH_ID}"),
        &label,
    )?;
    if req.body.is_some() {
        return Err(format!("{label}: expected no body"));
    }
    Ok(())
}

fn batch_results_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    if let Some(expected) = expected_error(item)? {
        assert_failure(
            client.batch_results(&ENV_SETTINGS, BATCH_ID, BatchResultsOptions::default()),
            &expected,
            &label,
        )?;
        let _ = expect_single_request(
            &transport,
            HttpMethod::Get,
            &format!("{API}/v1/batches/{BATCH_ID}/results"),
            &label,
        )?;
        return Ok(());
    }
    let page = client
        .batch_results(
            &ENV_SETTINGS,
            BATCH_ID,
            BatchResultsOptions {
                schema: Some(Schema::from_value(structured_schema_value()?)),
                cursor: Some("cursor-synthetic-1".to_owned()),
                limit: Some(500),
                timeout: Some(Duration::from_millis(3500)),
            },
        )
        .map_err(|err| format!("{label}: unexpected error {err}"))?;
    let _ = expect_single_request(
        &transport,
        HttpMethod::Get,
        &format!("{API}/v1/batches/{BATCH_ID}/results?cursor=cursor-synthetic-1&limit=500"),
        &label,
    )?;
    assert_batch_results_page(&page, item, &label)
}

fn assert_batch_results_page(
    page: &BatchResultsPage,
    item: &FixtureJson,
    label: &str,
) -> Result<(), String> {
    let expected = item
        .get("expected")
        .ok_or_else(|| format!("{label}: missing expected"))?;
    let has_more = expected
        .get("has_more")
        .and_then(FixtureJson::as_bool)
        .ok_or_else(|| format!("{label}: missing has_more"))?;
    let next_cursor = opt_str(expected, "next_cursor");
    if page.provider != Provider::OpenRouter
        || page.batch_id != BATCH_ID
        || page.has_more != has_more
        || page.next_cursor.as_deref() != next_cursor
    {
        return Err(format!("{label}: page header mismatch {page:?}"));
    }
    let outcomes = expected
        .get("results")
        .and_then(FixtureJson::as_object)
        .ok_or_else(|| format!("{label}: missing results"))?;
    let expected_ids: Vec<&str> = outcomes.iter().map(|(k, _)| k.as_str()).collect();
    let actual_ids: Vec<&str> = page.results.iter().map(|r| r.id.as_str()).collect();
    if actual_ids != expected_ids {
        return Err(format!(
            "{label}: result id order mismatch: actual={actual_ids:?} expected={expected_ids:?}"
        ));
    }
    let expected_parsed = structured_expected()?;
    for result in &page.results {
        let outcome = expected
            .get("results")
            .and_then(|r| r.get(&result.id))
            .ok_or_else(|| format!("{label}: missing outcome for {}", result.id))?;
        let expected_code = opt_str(outcome, "error")
            .map(parse_error_code)
            .transpose()?;
        let expected_status = opt_u16(outcome, "status_code")?;
        if result.error != expected_code || result.status_code != expected_status {
            return Err(format!(
                "{label} {}: outcome mismatch: actual=({:?},{:?}) expected=({:?},{:?})",
                result.id, result.error, result.status_code, expected_code, expected_status
            ));
        }
        if expected_code.is_none() {
            let completion = result
                .completion
                .as_ref()
                .ok_or_else(|| format!("{label} {}: missing completion", result.id))?;
            if completion.provider != Provider::OpenRouter
                || completion.text != VALID_STRUCTURED_TEXT
                || completion.model != SERVING_MODEL
                || completion.parsed.as_ref() != Some(&expected_parsed)
            {
                return Err(format!("{label} {}: completion mismatch", result.id));
            }
            let expected_usage = (result.id == "ok-1").then_some(camlock::Usage {
                prompt_tokens: Some(10),
                completion_tokens: Some(5),
                reasoning_tokens: None,
                cost: Some(0.0001),
            });
            assert_usage_eq(completion.usage.as_ref(), expected_usage.as_ref(), label)?;
        } else if result.completion.is_some() {
            return Err(format!(
                "{label} {}: expected no completion on error item",
                result.id
            ));
        }
    }
    assert_no_secrets(&format!("{page:?}"), label)
}

fn batch_cancel_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.cancel_batch(&ENV_SETTINGS, BATCH_ID, None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        let job = result.map_err(|err| format!("{label}: unexpected error {err}"))?;
        let expected = expected_batch_job(
            item.get("expected")
                .ok_or_else(|| format!("{label}: missing expected"))?,
            &label,
        )?;
        if job != expected {
            return Err(format!(
                "{label}: job mismatch: actual={job:?} expected={expected:?}"
            ));
        }
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Post,
        &format!("{API}/v1/batches/{BATCH_ID}/cancel"),
        &label,
    )?;
    if req.body.is_some() {
        return Err(format!("{label}: expected no body"));
    }
    Ok(())
}

fn batch_delete_responses(item: &FixtureJson) -> Result<(), String> {
    let label = case_label(item);
    let transport = MockTransport::respond_with(fixture_response(item, None)?);
    let client = env_client(transport.clone(), standard_tasks()?)?;
    let result = client.delete_batch(&ENV_SETTINGS, BATCH_ID, None);
    if let Some(expected) = expected_error(item)? {
        assert_failure(result, &expected, &label)?;
    } else {
        result.map_err(|err| format!("{label}: unexpected error {err}"))?;
    }
    let req = expect_single_request(
        &transport,
        HttpMethod::Delete,
        &format!("{API}/v1/batches/{BATCH_ID}"),
        &label,
    )?;
    if req.body.is_some() {
        return Err(format!("{label}: expected no body"));
    }
    Ok(())
}
