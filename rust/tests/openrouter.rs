mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use camlock::{
    BatchRequest, BatchResultsOptions, ChoiceOption, ChooseOptions, Client, ClientOptions,
    CompleteOptions, DecideOptions, EmbedOptions, ErrorCode, HttpBody, HttpMethod, HttpResponse,
    InMemoryKeyStore, KeyStore, ListModelsOptions, Message, ModelLevel, ModelPolicy, Privacy,
    Provider, ReasoningEffort, RerankOptions, Schema, SubmitBatchOptions, Task, TransportError,
};
use serde_json::json;

use support::openrouter::{
    BATCH_ID, PINNED_MODEL, SERVING_MODEL, batch_items, chat_body, expect_single_request,
    openrouter_drivers, standard_tasks, structured_schema_value, synthetic_messages,
};
use support::{
    API, APP_SETTINGS, ENV_NAME, ENV_SETTINGS, ExpectedError, MockTransport, RecordingStore,
    SYNTHETIC_KEY, assert_failure, env_client, env_map, fixture_groups, load_fixture, sent_payload,
    synthetic_response,
};

#[test]
fn openrouter_fixtures_pass() -> Result<(), String> {
    let fixture = load_fixture("openrouter")?;
    let groups = fixture_groups(&fixture)?;
    let drivers = openrouter_drivers();

    for (group_name, driver) in drivers {
        let value = groups
            .get(group_name)
            .ok_or_else(|| format!("missing fixture group {group_name}"))?;
        if value.is_object() {
            driver(value).map_err(|err| format!("{group_name}: {err}"))?;
            continue;
        }
        let items = value
            .as_array()
            .ok_or_else(|| format!("{group_name} must be array or object"))?;
        for item in items {
            driver(item).map_err(|err| format!("{group_name}: {err}"))?;
        }
    }
    Ok(())
}

fn err_only(code: ErrorCode) -> ExpectedError {
    ExpectedError {
        code,
        status_code: None,
        expect_no_status: true,
        retry_after: None,
    }
}

fn err_status(code: ErrorCode, status: u16) -> ExpectedError {
    ExpectedError {
        code,
        status_code: Some(status),
        expect_no_status: false,
        retry_after: None,
    }
}

#[test]
fn client_rejects_duplicate_tasks_and_handles_status() -> Result<(), String> {
    let dup = vec![
        Task::new("a", ModelPolicy::Level(ModelLevel::Small)).map_err(|e| e.to_string())?,
        Task::new("a", ModelPolicy::Level(ModelLevel::Large)).map_err(|e| e.to_string())?,
    ];
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let result = Client::with_options(
        dup,
        ClientOptions {
            transport: Some(Arc::new(transport.clone())),
            ..ClientOptions::default()
        },
    );
    if !matches!(result, Err(err) if err.code() == ErrorCode::InvalidTask) {
        return Err("expected InvalidTask for duplicate task names".to_owned());
    }

    let client_no_store = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: None,
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;
    if client_no_store.can_save_keys() {
        return Err("expected can_save_keys == false".to_owned());
    }
    let none_status = client_no_store.status(None).map_err(|e| e.to_string())?;
    if none_status.settings.is_some() || none_status.key_available {
        return Err(format!("unexpected status(None): {none_status:?}"));
    }
    assert_failure(
        client_no_store.status(Some(&APP_SETTINGS)),
        &err_only(ErrorCode::StoreUnavailable),
        "status(AppKey) without store",
    )?;

    let malformed_env = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(InMemoryKeyStore::new())),
            environment: Some(env_map([(ENV_NAME, "bad key \u{00E9}")])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;
    if !malformed_env.can_save_keys() {
        return Err("expected can_save_keys == true".to_owned());
    }
    let env_status = malformed_env
        .status(Some(&ENV_SETTINGS))
        .map_err(|e| e.to_string())?;
    if env_status.settings != Some(ENV_SETTINGS) || !env_status.key_available {
        return Err(format!(
            "expected key_available=true for malformed nonblank key, got {env_status:?}"
        ));
    }
    assert_failure(
        malformed_env.test_connection(&ENV_SETTINGS, None),
        &err_only(ErrorCode::MalformedKey),
        "malformed env key",
    )?;
    if !transport.requests()?.is_empty() {
        return Err("malformed key must not send request".to_owned());
    }
    Ok(())
}

#[test]
fn client_key_validation_and_store_failures() -> Result<(), String> {
    let transport = MockTransport::respond_with(synthetic_response(
        200,
        br#"{"data":{"is_management_key":false}}"#.to_vec(),
    ));
    let failing_store = RecordingStore::failing(true, true);
    let client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(failing_store)),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;

    assert_failure(
        client.status(Some(&APP_SETTINGS)),
        &err_only(ErrorCode::StoreUnavailable),
        "status store failure",
    )?;
    assert_failure(
        client.test_connection(&APP_SETTINGS, None),
        &err_only(ErrorCode::StoreUnavailable),
        "test_connection store failure",
    )?;
    assert_failure(
        client.configure(&APP_SETTINGS, Some(SYNTHETIC_KEY)),
        &err_only(ErrorCode::StoreUnavailable),
        "configure set_key failure",
    )?;
    assert_failure(
        client.test_connection(&ENV_SETTINGS, Some(SYNTHETIC_KEY)),
        &err_only(ErrorCode::InvalidRequest),
        "test_connection api_key on Environment",
    )?;

    for (label, key, expected) in [
        ("missing_empty", "", ErrorCode::MissingKey),
        (
            "missing_blank_fs",
            "\u{001C}\u{001F} ",
            ErrorCode::MissingKey,
        ),
        ("malformed_space", "sk or key", ErrorCode::MalformedKey),
        (
            "malformed_non_ascii",
            "sk-\u{FFFD}",
            ErrorCode::MalformedKey,
        ),
        ("malformed_ctrl", "sk-\x7f", ErrorCode::MalformedKey),
    ] {
        assert_failure(
            client.test_connection(&APP_SETTINGS, Some(key)),
            &err_only(expected),
            label,
        )?;
    }

    let no_store_client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: None,
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport)),
        },
    )
    .map_err(|e| e.to_string())?;
    assert_failure(
        no_store_client.configure(&APP_SETTINGS, Some("")),
        &err_only(ErrorCode::StoreUnavailable),
        "configure checks store before key",
    )?;
    Ok(())
}

#[test]
fn configure_verifies_key_before_writing_store() -> Result<(), String> {
    let rejecting_transport = MockTransport::respond_with(synthetic_response(
        401,
        br#"{"error":{"code":401,"message":"bad"}}"#.to_vec(),
    ));
    let store = RecordingStore::new(None);
    let client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(rejecting_transport)),
        },
    )
    .map_err(|e| e.to_string())?;
    assert_failure(
        client.configure(&APP_SETTINGS, Some(SYNTHETIC_KEY)),
        &err_status(ErrorCode::KeyRejected, 401),
        "configure rejects before write",
    )?;
    if !store.actions()?.is_empty() || store.current()?.is_some() {
        return Err("configure wrote to store on failed verification".to_owned());
    }

    let accepting_transport = MockTransport::respond_with(synthetic_response(
        200,
        br#"{"data":{"is_management_key":false}}"#.to_vec(),
    ));
    let store2 = RecordingStore::new(None);
    let client2 = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(store2.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(accepting_transport)),
        },
    )
    .map_err(|e| e.to_string())?;
    let saved = client2
        .configure(&APP_SETTINGS, Some(SYNTHETIC_KEY))
        .map_err(|e| e.to_string())?;
    if saved != APP_SETTINGS || store2.current()?.as_deref() != Some(SYNTHETIC_KEY) {
        return Err("configure failed to store verified key".to_owned());
    }
    if store2
        .get_key(Provider::OpenRouter)
        .ok()
        .flatten()
        .as_deref()
        != Some(SYNTHETIC_KEY)
    {
        return Err("store trait get_key mismatch".to_owned());
    }
    Ok(())
}

#[test]
fn validation_ordering_and_batch_privacy_before_key_lookup() -> Result<(), String> {
    let zdr_task = Task::with_privacy(
        "zdr_batch",
        ModelPolicy::Models(BTreeMap::from([(
            Provider::OpenRouter,
            PINNED_MODEL.to_owned(),
        )])),
        Privacy::Zdr,
    )
    .map_err(|e| e.to_string())?;
    let mut tasks = standard_tasks()?;
    tasks.push(zdr_task);

    let store = RecordingStore::new(None);
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let client = Client::with_options(
        tasks,
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;

    // ZDR batch fails with PrivacyUnavailable before checking empty requests or key store.
    assert_failure(
        client.submit_batch(
            &APP_SETTINGS,
            "zdr_batch",
            &[],
            SubmitBatchOptions::default(),
        ),
        &err_only(ErrorCode::PrivacyUnavailable),
        "zdr batch before requests and key",
    )?;
    assert_failure(
        client.decide(
            &APP_SETTINGS,
            "summary",
            "",
            &BTreeMap::from([("ok".to_owned(), "q".to_owned())]),
            DecideOptions::default(),
        ),
        &err_only(ErrorCode::InvalidTask),
        "size task rejected on decide",
    )?;
    assert_failure(
        client.decide(
            &APP_SETTINGS,
            "labels",
            "",
            &BTreeMap::from([("bad key".to_owned(), "q".to_owned())]),
            DecideOptions::default(),
        ),
        &err_only(ErrorCode::InvalidRequest),
        "invalid decision key",
    )?;
    assert_failure(
        client.decide(
            &APP_SETTINGS,
            "labels",
            "",
            &BTreeMap::from([("a".repeat(65), "q".to_owned())]),
            DecideOptions::default(),
        ),
        &err_only(ErrorCode::InvalidRequest),
        "too-long decision key",
    )?;
    if !transport.requests()?.is_empty() || !store.actions()?.is_empty() {
        return Err("pre-flight validation must not access store or transport".to_owned());
    }
    Ok(())
}

#[test]
fn choose_and_embed_validation_precede_key_lookup() -> Result<(), String> {
    let store = RecordingStore::new(None);
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;

    assert_failure(
        client.choose(
            &APP_SETTINGS,
            "labels",
            "",
            "Pick one",
            &[
                ChoiceOption {
                    name: "dup".to_owned(),
                    description: "first".to_owned(),
                },
                ChoiceOption {
                    name: "dup".to_owned(),
                    description: "second".to_owned(),
                },
            ],
            ChooseOptions::default(),
        ),
        &err_only(ErrorCode::InvalidRequest),
        "duplicate choice option",
    )?;
    assert_failure(
        client.embed(
            &APP_SETTINGS,
            "labels",
            &["ok".to_owned()],
            EmbedOptions {
                dimensions: Some(0),
                input_type: None,
                timeout: None,
            },
        ),
        &err_only(ErrorCode::InvalidRequest),
        "embed dimensions 0",
    )?;
    assert_failure(
        client.embed(
            &APP_SETTINGS,
            "labels",
            &["ok".to_owned()],
            EmbedOptions {
                dimensions: Some(65_537),
                input_type: None,
                timeout: None,
            },
        ),
        &err_only(ErrorCode::InvalidRequest),
        "embed dimensions 65537",
    )?;
    if !transport.requests()?.is_empty() || !store.actions()?.is_empty() {
        return Err("pre-flight validation must not access store or transport".to_owned());
    }
    Ok(())
}

#[test]
fn rerank_batch_and_catalog_validation_precede_key_lookup() -> Result<(), String> {
    let store = RecordingStore::new(None);
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;

    assert_failure(
        client.rerank(
            &APP_SETTINGS,
            "labels",
            "query",
            &[" ".to_owned()],
            RerankOptions {
                top_n: Some(0),
                timeout: None,
            },
        ),
        &err_only(ErrorCode::InvalidRequest),
        "rerank top_n 0",
    )?;
    assert_failure(
        client.batch_results(
            &APP_SETTINGS,
            BATCH_ID,
            BatchResultsOptions {
                limit: Some(1001),
                ..BatchResultsOptions::default()
            },
        ),
        &err_only(ErrorCode::InvalidRequest),
        "batch limit 1001",
    )?;
    assert_failure(
        client.batch_results(&APP_SETTINGS, "bad/id", BatchResultsOptions::default()),
        &err_only(ErrorCode::InvalidRequest),
        "batch id with slash",
    )?;
    assert_failure(
        client.complete(
            &APP_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions {
                timeout: Some(Duration::ZERO),
                ..CompleteOptions::default()
            },
        ),
        &err_only(ErrorCode::InvalidRequest),
        "zero timeout",
    )?;
    if !transport.requests()?.is_empty() || !store.actions()?.is_empty() {
        return Err("pre-flight validation must not access store or transport".to_owned());
    }
    Ok(())
}

#[test]
fn batch_and_catalog_validation_precede_key_lookup() -> Result<(), String> {
    let store = RecordingStore::new(None);
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let client = Client::with_options(
        standard_tasks()?,
        ClientOptions {
            key_store: Some(Arc::new(store.clone())),
            environment: Some(env_map([])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;

    assert_failure(
        client.list_models(
            Provider::OpenRouter,
            camlock::RequestKind::Completion,
            ListModelsOptions {
                privacy: Privacy::NoTraining,
                timeout: None,
            },
        ),
        &err_only(ErrorCode::InvalidRequest),
        "list_models no_training",
    )?;
    assert_failure(
        client.submit_batch(
            &APP_SETTINGS,
            "labels",
            &[
                BatchRequest {
                    id: "dup".to_owned(),
                    messages: synthetic_messages(),
                    reasoning_effort: None,
                    max_output_tokens: None,
                },
                BatchRequest {
                    id: "dup".to_owned(),
                    messages: synthetic_messages(),
                    reasoning_effort: None,
                    max_output_tokens: None,
                },
            ],
            SubmitBatchOptions::default(),
        ),
        &err_only(ErrorCode::InvalidRequest),
        "duplicate batch item id",
    )?;
    assert_failure(
        client.submit_batch(
            &APP_SETTINGS,
            "labels",
            &batch_items(),
            SubmitBatchOptions {
                schema: Some(Schema::from_json_str(r#"{"type":"string"}"#)),
                ..SubmitBatchOptions::default()
            },
        ),
        &err_only(ErrorCode::InvalidSchema),
        "invalid batch schema",
    )?;
    if !transport.requests()?.is_empty() || !store.actions()?.is_empty() {
        return Err("pre-flight validation must not access store or transport".to_owned());
    }
    Ok(())
}

#[test]
fn custom_transport_body_guards_and_completion_deserialize() -> Result<(), String> {
    #[derive(serde::Deserialize, PartialEq, Debug)]
    struct Label {
        name: String,
        confidence: f64,
    }
    #[derive(serde::Deserialize, PartialEq, Debug)]
    struct Labels {
        labels: Vec<Label>,
    }

    let gzip_transport = MockTransport::respond_with(HttpResponse {
        status_code: 200,
        headers: vec![("Content-Encoding".to_owned(), "gzip".to_owned())],
        body: HttpBody::Bytes(b"{}".to_vec()),
    });
    let gzip_client = env_client(gzip_transport, standard_tasks()?)?;
    assert_failure(
        gzip_client.complete(
            &ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &err_status(ErrorCode::InvalidResponse, 200),
        "custom transport gzip",
    )?;

    let oversized_transport = MockTransport::respond_with(HttpResponse {
        status_code: 200,
        headers: Vec::new(),
        body: HttpBody::Bytes(vec![b' '; 16 * 1024 * 1024 + 1]),
    });
    let oversized_client = env_client(oversized_transport, standard_tasks()?)?;
    assert_failure(
        oversized_client.complete(
            &ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &err_status(ErrorCode::InvalidResponse, 200),
        "custom transport >16MiB",
    )?;

    let transport_err = MockTransport::with_handler(|_| Err(TransportError::Timeout));
    let timeout_client = env_client(transport_err, standard_tasks()?)?;
    assert_failure(
        timeout_client.complete(
            &ENV_SETTINGS,
            "summary",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &err_only(ErrorCode::Timeout),
        "transport timeout",
    )?;

    let ok_body = serde_json::to_vec(&chat_body(
        r#"{"labels":[{"name":"draft","confidence":0.5}]}"#,
    ))
    .map_err(|e| e.to_string())?;
    let ok_client = env_client(
        MockTransport::respond_with(synthetic_response(200, ok_body)),
        standard_tasks()?,
    )?;
    let completion = ok_client
        .complete(
            &ENV_SETTINGS,
            "labels",
            &synthetic_messages(),
            CompleteOptions {
                schema: Some(Schema::from_value(structured_schema_value()?)),
                ..CompleteOptions::default()
            },
        )
        .map_err(|e| e.to_string())?;
    let decoded: Labels = completion.deserialize().map_err(|e| e.to_string())?;
    if decoded.labels.len() != 1 || decoded.labels.first().map(|l| l.name.as_str()) != Some("draft")
    {
        return Err(format!("unexpected decoded labels: {decoded:?}"));
    }
    let bad_decode: camlock::Result<i64> = completion.deserialize();
    if bad_decode.err().map(|e| e.code()) != Some(ErrorCode::InvalidStructuredOutput) {
        return Err("expected InvalidStructuredOutput on deserialize type mismatch".to_owned());
    }
    Ok(())
}

#[test]
fn decide_choose_embed_rerank_allow_empty_state_and_whitespace_texts() -> Result<(), String> {
    let decide_body = serde_json::to_vec(&json!({
        "model": SERVING_MODEL,
        "answers": { "ok": { "type": "noul", "noul": 0.25 } }
    }))
    .map_err(|e| e.to_string())?;
    let decide_client = env_client(
        MockTransport::respond_with(synthetic_response(200, decide_body)),
        standard_tasks()?,
    )?;
    let decision = decide_client
        .decide(
            &ENV_SETTINGS,
            "labels",
            "",
            &BTreeMap::from([("ok".to_owned(), "question".to_owned())]),
            DecideOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    if decision.answers.get("ok").copied() != Some(0.25) {
        return Err(format!("unexpected decision: {decision:?}"));
    }

    let choose_body = serde_json::to_vec(&json!({
        "model": SERVING_MODEL,
        "answers": {
            "choice": {
                "type": "choice",
                "choice": "b",
                "probabilities": { "a": 0.2, "b": 0.8 }
            }
        }
    }))
    .map_err(|e| e.to_string())?;
    let choose_client = env_client(
        MockTransport::respond_with(synthetic_response(200, choose_body)),
        standard_tasks()?,
    )?;
    let choice = choose_client
        .choose(
            &ENV_SETTINGS,
            "labels",
            "",
            "pick",
            &[
                ChoiceOption {
                    name: "b".to_owned(),
                    description: "first".to_owned(),
                },
                ChoiceOption {
                    name: "a".to_owned(),
                    description: "second".to_owned(),
                },
            ],
            ChooseOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    if choice.probability("b") != Some(0.8) || choice.probability("missing").is_some() {
        return Err(format!("unexpected choice lookup: {choice:?}"));
    }

    let embed_body = serde_json::to_vec(&json!({
        "model": SERVING_MODEL,
        "data": [{ "embedding": [1.0, 2.0], "index": 0 }]
    }))
    .map_err(|e| e.to_string())?;
    let embed_client = env_client(
        MockTransport::respond_with(synthetic_response(200, embed_body)),
        standard_tasks()?,
    )?;
    let embeddings = embed_client
        .embed(
            &ENV_SETTINGS,
            "labels",
            &[" ".to_owned()],
            EmbedOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    if embeddings.dimensions != 2 {
        return Err(format!("unexpected embeddings: {embeddings:?}"));
    }

    let rerank_body = serde_json::to_vec(&json!({
        "model": SERVING_MODEL,
        "results": [{ "index": 0, "relevance_score": 0.9 }]
    }))
    .map_err(|e| e.to_string())?;
    let rerank_client = env_client(
        MockTransport::respond_with(synthetic_response(200, rerank_body)),
        standard_tasks()?,
    )?;
    let ranking = rerank_client
        .rerank(
            &ENV_SETTINGS,
            "labels",
            "query",
            &[" ".to_owned()],
            RerankOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    if ranking.results.len() != 1 {
        return Err(format!("unexpected ranking: {ranking:?}"));
    }
    Ok(())
}

#[test]
fn batch_results_isolates_instance_invalid_schema_and_fails_page_on_budget_exhaustion()
-> Result<(), String> {
    let recursive_schema = Schema::from_json_str(
        r##"{
            "type": "object",
            "properties": { "child": { "$ref": "#" } }
        }"##,
    );
    let mut deep = String::new();
    for _ in 0..300 {
        deep.push_str(r#"{"child":"#);
    }
    deep.push_str("{}");
    for _ in 0..300 {
        deep.push('}');
    }
    let body = serde_json::to_vec(&json!({
        "data": [
            {
                "custom_id": "deep",
                "response": {
                    "status_code": 200,
                    "body": chat_body(&deep)
                },
                "error": null
            },
            {
                "custom_id": "shallow",
                "response": {
                    "status_code": 200,
                    "body": chat_body(r#"{"child":{}}"#)
                },
                "error": null
            }
        ],
        "has_more": false,
        "next_cursor": null
    }))
    .map_err(|e| e.to_string())?;
    let client = env_client(
        MockTransport::respond_with(synthetic_response(200, body.clone())),
        standard_tasks()?,
    )?;
    let page = client
        .batch_results(
            &ENV_SETTINGS,
            BATCH_ID,
            BatchResultsOptions {
                schema: Some(recursive_schema),
                timeout: Some(Duration::from_secs(5)),
                ..BatchResultsOptions::default()
            },
        )
        .map_err(|e| e.to_string())?;
    let Some(first) = page.results.first() else {
        return Err("missing first batch result".to_owned());
    };
    let Some(second) = page.results.get(1) else {
        return Err("missing second batch result".to_owned());
    };
    if first.error != Some(ErrorCode::InvalidSchema) || first.completion.is_some() {
        return Err(format!(
            "expected isolated InvalidSchema on deep item, got {first:?}"
        ));
    }
    if second.error.is_some() || second.completion.is_none() {
        return Err(format!("expected valid shallow item, got {second:?}"));
    }

    let timeout_client = env_client(
        MockTransport::respond_with(synthetic_response(200, body)),
        standard_tasks()?,
    )?;
    assert_failure(
        timeout_client.batch_results(
            &ENV_SETTINGS,
            BATCH_ID,
            BatchResultsOptions {
                schema: Some(Schema::from_value(structured_schema_value()?)),
                timeout: Some(Duration::from_nanos(1)),
                ..BatchResultsOptions::default()
            },
        ),
        &err_status(ErrorCode::Timeout, 200),
        "batch budget exhaustion",
    )?;
    Ok(())
}

#[cfg(feature = "ureq")]
#[test]
fn client_new_constructs_with_default_ureq_transport() -> Result<(), String> {
    let client = Client::new(standard_tasks()?).map_err(|e| e.to_string())?;
    let status = client.status(None).map_err(|e| e.to_string())?;
    if status.settings.is_some() || status.key_available {
        return Err(format!("unexpected status(None): {status:?}"));
    }
    Ok(())
}

#[cfg(not(feature = "ureq"))]
#[test]
fn client_with_options_requires_transport_without_ureq() {
    let result = Client::with_options(
        standard_tasks().unwrap_or_default(),
        ClientOptions::default(),
    );
    assert_eq!(
        result.err().map(|e| e.code()),
        Some(ErrorCode::InvalidRequest)
    );
}

#[test]
fn default_env_lookup_maps_non_utf8_env_to_malformed_key() -> Result<(), String> {
    if std::env::var_os("CAMLOCK_SUBPROCESS_NON_UTF8_ENV").is_some() {
        let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
        let client = Client::with_options(
            standard_tasks()?,
            ClientOptions {
                key_store: None,
                environment: None,
                transport: Some(Arc::new(transport.clone())),
            },
        )
        .map_err(|e| e.to_string())?;
        let status = client
            .status(Some(&ENV_SETTINGS))
            .map_err(|e| e.to_string())?;
        if !status.key_available {
            return Err("expected key_available=true for present non-UTF-8 env var".to_owned());
        }
        assert_failure(
            client.test_connection(&ENV_SETTINGS, None),
            &err_only(ErrorCode::MalformedKey),
            "non-UTF-8 env var",
        )?;
        if !transport.requests()?.is_empty() {
            return Err("malformed env var must not send HTTP request".to_owned());
        }
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let output = std::process::Command::new(exe)
            .args([
                "--exact",
                "default_env_lookup_maps_non_utf8_env_to_malformed_key",
                "--nocapture",
            ])
            .env("CAMLOCK_SUBPROCESS_NON_UTF8_ENV", "1")
            .env(ENV_NAME, std::ffi::OsStr::from_bytes(b"sk-\xff"))
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "subprocess env test failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt as _;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bad = std::ffi::OsString::from_wide(&[
            u16::from(b's'),
            u16::from(b'k'),
            u16::from(b'-'),
            0xD800,
        ]);
        let output = std::process::Command::new(exe)
            .args([
                "--exact",
                "default_env_lookup_maps_non_utf8_env_to_malformed_key",
                "--nocapture",
            ])
            .env("CAMLOCK_SUBPROCESS_NON_UTF8_ENV", "1")
            .env(ENV_NAME, bad)
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!(
                "subprocess env test failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    Ok(())
}

#[test]
fn privacy_routing_payloads() -> Result<(), String> {
    let model_policy = || {
        ModelPolicy::Models(BTreeMap::from([(
            Provider::OpenRouter,
            PINNED_MODEL.to_owned(),
        )]))
    };
    let tasks = vec![
        Task::with_privacy("no_train", model_policy(), Privacy::NoTraining)
            .map_err(|e| e.to_string())?,
        Task::with_privacy("zdr", model_policy(), Privacy::Zdr).map_err(|e| e.to_string())?,
    ];
    let schema_val = structured_schema_value()?;

    let ok_body = serde_json::to_vec(&chat_body("Synthetic answer")).map_err(|e| e.to_string())?;
    let no_train_transport = MockTransport::respond_with(synthetic_response(200, ok_body.clone()));
    let no_train_client = env_client(no_train_transport.clone(), tasks.clone())?;
    no_train_client
        .complete(
            &ENV_SETTINGS,
            "no_train",
            &synthetic_messages(),
            CompleteOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let no_train_req = expect_single_request(
        &no_train_transport,
        HttpMethod::Post,
        &format!("{API}/v1/chat/completions"),
        "no_train complete",
    )?;
    if sent_payload(&no_train_req)?.get("provider") != Some(&json!({ "data_collection": "deny" })) {
        return Err("expected data_collection=deny for NoTraining".to_owned());
    }

    let zdr_transport = MockTransport::respond_with(synthetic_response(200, ok_body));
    let zdr_client = env_client(zdr_transport.clone(), tasks.clone())?;
    zdr_client
        .complete(
            &ENV_SETTINGS,
            "zdr",
            &synthetic_messages(),
            CompleteOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let zdr_req = expect_single_request(
        &zdr_transport,
        HttpMethod::Post,
        &format!("{API}/v1/chat/completions"),
        "zdr complete",
    )?;
    if sent_payload(&zdr_req)?.get("provider") != Some(&json!({ "zdr": true })) {
        return Err("expected zdr=true for Zdr".to_owned());
    }

    let structured_body = serde_json::to_vec(&chat_body(
        r#"{"labels":[{"name":"draft","confidence":0.5}]}"#,
    ))
    .map_err(|e| e.to_string())?;
    let zdr_schema_transport =
        MockTransport::respond_with(synthetic_response(200, structured_body));
    let zdr_schema_client = env_client(zdr_schema_transport.clone(), tasks)?;
    zdr_schema_client
        .complete(
            &ENV_SETTINGS,
            "zdr",
            &synthetic_messages(),
            CompleteOptions {
                schema: Some(Schema::from_value(schema_val)),
                ..CompleteOptions::default()
            },
        )
        .map_err(|e| e.to_string())?;
    let zdr_schema_req = expect_single_request(
        &zdr_schema_transport,
        HttpMethod::Post,
        &format!("{API}/v1/chat/completions"),
        "zdr + schema complete",
    )?;
    if sent_payload(&zdr_schema_req)?.get("provider")
        != Some(&json!({ "require_parameters": true, "zdr": true }))
    {
        return Err("expected require_parameters + zdr for Zdr + schema".to_owned());
    }
    Ok(())
}

#[test]
fn batch_option_inheritance_and_privacy_payloads() -> Result<(), String> {
    let tasks = vec![
        Task::with_privacy(
            "no_train",
            ModelPolicy::Models(BTreeMap::from([(
                Provider::OpenRouter,
                PINNED_MODEL.to_owned(),
            )])),
            Privacy::NoTraining,
        )
        .map_err(|e| e.to_string())?,
    ];
    let schema_val = structured_schema_value()?;
    let batch_body = serde_json::to_vec(&json!({
        "id": BATCH_ID,
        "status": "validating",
        "model": PINNED_MODEL,
    }))
    .map_err(|e| e.to_string())?;
    let batch_transport = MockTransport::respond_with(synthetic_response(200, batch_body));
    let batch_client = env_client(batch_transport.clone(), tasks)?;
    let requests = vec![
        BatchRequest {
            id: "inherited".to_owned(),
            messages: vec![Message::user("Synthetic prompt one")],
            reasoning_effort: None,
            max_output_tokens: None,
        },
        BatchRequest {
            id: "overridden".to_owned(),
            messages: vec![Message::user("Synthetic prompt two")],
            reasoning_effort: Some(ReasoningEffort::High),
            max_output_tokens: Some(64),
        },
    ];
    batch_client
        .submit_batch(
            &ENV_SETTINGS,
            "no_train",
            &requests,
            SubmitBatchOptions {
                schema: Some(Schema::from_value(schema_val.clone())),
                timeout: None,
                reasoning_effort: Some(ReasoningEffort::Low),
                max_output_tokens: Some(256),
            },
        )
        .map_err(|e| e.to_string())?;
    let batch_req = expect_single_request(
        &batch_transport,
        HttpMethod::Post,
        &format!("{API}/v1/batches"),
        "no_train batch options",
    )?;
    let expected_response_format = json!({
        "type": "json_schema",
        "json_schema": {
            "name": "camlock_response",
            "strict": true,
            "schema": schema_val,
        }
    });
    let expected_batch_payload = json!({
        "endpoint": "/v1/chat/completions",
        "model": PINNED_MODEL,
        "requests": [
            {
                "custom_id": "inherited",
                "body": {
                    "model": PINNED_MODEL,
                    "messages": [{ "role": "user", "content": "Synthetic prompt one" }],
                    "stream": false,
                    "reasoning": { "effort": "low" },
                    "max_tokens": 256,
                    "response_format": expected_response_format,
                },
            },
            {
                "custom_id": "overridden",
                "body": {
                    "model": PINNED_MODEL,
                    "messages": [{ "role": "user", "content": "Synthetic prompt two" }],
                    "stream": false,
                    "reasoning": { "effort": "high" },
                    "max_tokens": 64,
                    "response_format": expected_response_format,
                },
            },
        ],
    });
    let actual_batch_payload = sent_payload(&batch_req)?;
    if actual_batch_payload != expected_batch_payload {
        return Err(format!(
            "batch option inheritance payload mismatch: actual={actual_batch_payload} expected={expected_batch_payload}"
        ));
    }
    Ok(())
}
