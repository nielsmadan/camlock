use std::collections::BTreeMap;
use std::sync::Mutex;

use camlock::{
    BatchRequest, BatchResultsOptions, BatchStatus, CamlockError, ChoiceOption, ChooseOptions,
    CompleteOptions, Completion, CredentialSource, DecideOptions, EmbedOptions, ErrorCode,
    HttpBody, HttpMethod, HttpRequest, HttpResponse, HttpTransport, InMemoryKeyStore,
    ListModelsOptions, Message, ModelLevel, ModelPolicy, Privacy, Provider, REJECTS_DUPLICATE_JSON_KEYS,
    RequestKind, RerankOptions, Schema, Settings, SubmitBatchOptions, Task, TransportError,
    Client, ClientOptions, configure_cli_with, providers,
};
#[cfg(feature = "keyring")]
use camlock::KeyringStore;
use serde::Deserialize;
use serde_json::json;

const ENV_KEY: &str = "sk-or-v1-synthetic-env-key";
const APP_KEY: &str = "sk-or-v1-synthetic-app-key";
const CLI_APP_KEY: &str = "sk-or-v1-synthetic-cli-key";

#[derive(Debug, PartialEq, Deserialize)]
struct LabelOutput {
    category: String,
    reason: String,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct WrongShape {
    count: u64,
}

struct ProbeTransport {
    requests: Mutex<Vec<(HttpMethod, String)>>,
}

impl ProbeTransport {
    fn new() -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
        }
    }

    fn take_requests(&self) -> Vec<(HttpMethod, String)> {
        let mut guard = self.requests.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *guard)
    }
}

fn json_response(status_code: u16, body: &serde_json::Value) -> HttpResponse {
    HttpResponse {
        status_code,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: HttpBody::Bytes(serde_json::to_vec(body).unwrap_or_default()),
    }
}

impl HttpTransport for ProbeTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        self.requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((request.method, request.url.clone()));

        let path = request
            .url
            .strip_prefix("https://openrouter.ai/api")
            .unwrap_or(&request.url);

        match (request.method, path) {
            (HttpMethod::Get, "/v1/key") => Ok(json_response(
                200,
                &json!({
                    "data": {
                        "is_management_key": false,
                        "limit": 10.0,
                        "limit_remaining": 7.5,
                        "limit_reset": "daily",
                        "usage": 2.5
                    }
                }),
            )),
            (HttpMethod::Get, "/v1/model/example/embed-model") => Ok(json_response(
                200,
                &json!({
                    "data": {
                        "id": "example/embed-model",
                        "name": "Example Embed",
                        "context_length": 8192,
                        "pricing": {"prompt": "0.00000002", "completion": "0"},
                        "supported_parameters": [],
                        "endpoints": ["/api/v1/embeddings"]
                    }
                }),
            )),
            (HttpMethod::Get, "/v1/models?output_modalities=embeddings") => Ok(json_response(
                200,
                &json!({
                    "data": [
                        {
                            "id": "example/embed-model",
                            "name": "Example Embed",
                            "context_length": 8192,
                            "pricing": {"prompt": "0.00000002", "completion": "0"},
                            "supported_parameters": [],
                            "endpoints": ["/api/v1/embeddings"]
                        },
                        {
                            "id": "example/retained-embed",
                            "name": "Retained Embed",
                            "context_length": 8192,
                            "pricing": {"prompt": "0.00000002", "completion": "0"},
                            "supported_parameters": [],
                            "endpoints": ["/api/v1/embeddings"]
                        }
                    ]
                }),
            )),
            (HttpMethod::Get, "/v1/endpoints/zdr") => Ok(json_response(
                200,
                &json!({
                    "data": [
                        {"model_id": "example/embed-model", "safety_retention": false},
                        {"model_id": "example/retained-embed", "safety_retention": true}
                    ]
                }),
            )),
            (HttpMethod::Post, "/v1/chat/completions") => Ok(json_response(
                200,
                &json!({
                    "model": "openai/gpt-5.6-luna",
                    "choices": [{
                        "finish_reason": "stop",
                        "message": {
                            "role": "assistant",
                            "content": "{\"category\":\"billing\",\"reason\":\"Duplicate charge\"}"
                        }
                    }],
                    "usage": {"prompt_tokens": 5, "completion_tokens": 4, "cost": 0.0001}
                }),
            )),
            (HttpMethod::Post, "/alpha/decisions") => {
                let body_str = request
                    .body
                    .as_deref()
                    .and_then(|bytes| std::str::from_utf8(bytes).ok())
                    .unwrap_or("");
                if body_str.contains("\"type\":\"choice\"") {
                    Ok(json_response(
                        200,
                        &json!({
                            "model": "example/decision-model",
                            "answers": {
                                "choice": {
                                    "type": "choice",
                                    "choice": "billing",
                                    "probabilities": {"billing": 0.8, "support": 0.2}
                                }
                            }
                        }),
                    ))
                } else {
                    Ok(json_response(
                        200,
                        &json!({
                            "model": "example/decision-model",
                            "answers": {
                                "overdue": {"type": "noul", "noul": 0.91}
                            }
                        }),
                    ))
                }
            }
            (HttpMethod::Post, "/v1/embeddings") => Ok(json_response(
                200,
                &json!({
                    "model": "example/embed-model",
                    "data": [
                        {"index": 0, "embedding": [0.5, -0.25]},
                        {"index": 1, "embedding": [1.0, 2.0]}
                    ],
                    "usage": {"prompt_tokens": 4, "total_tokens": 4}
                }),
            )),
            (HttpMethod::Post, "/v1/rerank") => Ok(json_response(
                200,
                &json!({
                    "model": "example/rerank-model",
                    "results": [
                        {"index": 0, "relevance_score": 0.25},
                        {"index": 1, "relevance_score": 0.75}
                    ],
                    "usage": {"total_tokens": 6}
                }),
            )),
            (HttpMethod::Post, "/v1/batches") => Ok(json_response(
                202,
                &json!({"id": "batch_probe", "status": "validating"}),
            )),
            (HttpMethod::Get, "/v1/batches/batch_probe") => Ok(json_response(
                200,
                &json!({
                    "id": "batch_probe",
                    "status": "completed",
                    "model": "example/batch-model",
                    "request_counts": {"total": 2, "completed": 1, "failed": 1}
                }),
            )),
            (HttpMethod::Get, "/v1/batches/batch_probe/results?cursor=c1&limit=10") => {
                Ok(json_response(
                    200,
                    &json!({
                        "data": [
                            {
                                "custom_id": "req-1",
                                "response": {
                                    "status_code": 200,
                                    "body": {
                                        "model": "example/batch-model",
                                        "choices": [{
                                            "finish_reason": "stop",
                                            "message": {
                                                "role": "assistant",
                                                "content": "{\"category\":\"billing\",\"reason\":\"Duplicate charge\"}"
                                            }
                                        }]
                                    }
                                },
                                "error": null
                            },
                            {
                                "custom_id": "req-2",
                                "response": null,
                                "error": {"code": 500, "message": "synthetic failure"}
                            }
                        ],
                        "has_more": false,
                        "next_cursor": null
                    }),
                ))
            }
            (HttpMethod::Post, "/v1/batches/batch_probe/cancel") => Ok(json_response(
                200,
                &json!({"id": "batch_probe", "status": "cancelling"}),
            )),
            (HttpMethod::Delete, "/v1/batches/batch_probe") => Ok(json_response(
                200,
                &json!({"id": "batch_probe", "object": "batch"}),
            )),
            _ => Err(TransportError::InvalidRequest),
        }
    }
}

fn check_basics() -> Result<(), Box<dyn std::error::Error>> {
    assert!(REJECTS_DUPLICATE_JSON_KEYS);
    assert_eq!(providers().len(), 1);

    let env_settings = Settings::new(Provider::OpenRouter, CredentialSource::Environment);
    let mapping = env_settings.to_mapping();
    assert_eq!(
        Settings::from_mapping(&serde_json::Value::Object(mapping))?,
        env_settings
    );
    assert_eq!(
        Settings::from_json(r#"{"provider":"openrouter","credential_source":"environment"}"#)?,
        env_settings
    );
    assert_eq!(
        Settings::from_json(
            r#"{"provider":"openrouter","provider":"openrouter","credential_source":"environment"}"#
        ),
        Err(CamlockError::new(ErrorCode::InvalidSettings))
    );

    let default_client = Client::new(Vec::<Task>::new())?;
    assert!(!default_client.can_save_keys());

    #[cfg(feature = "keyring")]
    {
        assert_eq!(
            KeyringStore::new("").err().map(|e| e.code()),
            Some(ErrorCode::InvalidSettings)
        );
        assert_eq!(
            KeyringStore::new("   ").err().map(|e| e.code()),
            Some(ErrorCode::InvalidSettings)
        );
        let keyring = KeyringStore::new("camlock-package-probe")?;
        let debug = format!("{keyring:?}");
        assert!(debug.contains("KeyringStore"));
    }

    Ok(())
}

fn build_tasks() -> Result<Vec<Task>, CamlockError> {
    let embed_models = BTreeMap::from([(Provider::OpenRouter, "example/embed-model".to_owned())]);
    let decide_models =
        BTreeMap::from([(Provider::OpenRouter, "example/decision-model".to_owned())]);
    let rerank_models = BTreeMap::from([(Provider::OpenRouter, "example/rerank-model".to_owned())]);
    let batch_models = BTreeMap::from([(Provider::OpenRouter, "example/batch-model".to_owned())]);

    Ok(vec![
        Task::new("summary", ModelPolicy::Level(ModelLevel::Small))?,
        Task::with_privacy("embed", ModelPolicy::Models(embed_models), Privacy::Zdr)?,
        Task::new("decide", ModelPolicy::Models(decide_models))?,
        Task::new("rerank", ModelPolicy::Models(rerank_models))?,
        Task::new("batch", ModelPolicy::Models(batch_models))?,
    ])
}

fn check_client_operations() -> Result<(), Box<dyn std::error::Error>> {
    let transport = std::sync::Arc::new(ProbeTransport::new());
    let key_store = std::sync::Arc::new(InMemoryKeyStore::new());
    let client = Client::with_options(
        build_tasks()?,
        ClientOptions {
            key_store: Some(key_store),
            environment: Some(std::sync::Arc::new(|name| {
                if name == "OPENROUTER_API_KEY" {
                    Some(ENV_KEY.to_owned())
                } else {
                    None
                }
            })),
            transport: Some(transport.clone()),
        },
    )?;

    assert!(client.can_save_keys());
    let env_settings = Settings::new(Provider::OpenRouter, CredentialSource::Environment);
    let app_settings = Settings::new(Provider::OpenRouter, CredentialSource::AppKey);

    assert!(!client.status(None)?.key_available);
    assert!(client.status(Some(&env_settings))?.key_available);
    assert!(!client.status(Some(&app_settings))?.key_available);

    assert_eq!(client.configure(&app_settings, Some(APP_KEY))?, app_settings);
    assert!(client.status(Some(&app_settings))?.key_available);

    client.test_connection(&env_settings, None)?;
    let key_status = client.key_status(&env_settings)?;
    assert_eq!(key_status.limit, Some(10.0));
    assert_eq!(key_status.remaining, Some(7.5));
    assert_eq!(key_status.limit_reset.as_deref(), Some("daily"));
    assert_eq!(key_status.usage, Some(2.5));

    let info = client.model_info(Provider::OpenRouter, "embed", None)?;
    assert!(info.zdr_available);
    assert_eq!(info.pricing.prompt.as_deref(), Some("0.00000002"));

    let models = client.list_models(
        Provider::OpenRouter,
        RequestKind::Embedding,
        ListModelsOptions {
            privacy: Privacy::Zdr,
            ..ListModelsOptions::default()
        },
    )?;
    assert_eq!(models, vec![info]);

    let schema_str = r#"{
        "type": "object",
        "properties": {
            "category": {"type": "string"},
            "reason": {"type": "string"}
        },
        "required": ["category", "reason"],
        "additionalProperties": false
    }"#;
    let completion: Completion = client.complete(
        &env_settings,
        "summary",
        &[Message::user("Classify")],
        CompleteOptions {
            schema: Some(Schema::from_json_str(schema_str)),
            ..CompleteOptions::default()
        },
    )?;
    assert_eq!(
        completion.deserialize::<LabelOutput>()?,
        LabelOutput {
            category: "billing".to_owned(),
            reason: "Duplicate charge".to_owned(),
        }
    );
    assert_eq!(
        completion.deserialize::<WrongShape>().err().map(|e| e.code()),
        Some(ErrorCode::InvalidStructuredOutput)
    );

    let questions = BTreeMap::from([("overdue".to_owned(), "Is it overdue?".to_owned())]);
    let decision = client.decide(
        &env_settings,
        "decide",
        "The invoice is past due.",
        &questions,
        DecideOptions::default(),
    )?;
    assert_eq!(decision.answers.get("overdue"), Some(&0.91));

    let choice = client.choose(
        &env_settings,
        "decide",
        "The invoice is past due.",
        "Which team?",
        &[
            ChoiceOption {
                name: "billing".to_owned(),
                description: "Billing team".to_owned(),
            },
            ChoiceOption {
                name: "support".to_owned(),
                description: "Support team".to_owned(),
            },
        ],
        ChooseOptions::default(),
    )?;
    assert_eq!(choice.winner, "billing");
    assert_eq!(choice.probability("billing"), Some(0.8));

    let embeddings = client.embed(
        &env_settings,
        "embed",
        &["first".to_owned(), "second".to_owned()],
        EmbedOptions {
            dimensions: Some(2),
            ..EmbedOptions::default()
        },
    )?;
    assert_eq!(embeddings.dimensions, 2);
    assert_eq!(embeddings.vectors.len(), 2);

    let ranking = client.rerank(
        &env_settings,
        "rerank",
        "query",
        &["first".to_owned(), "second".to_owned()],
        RerankOptions {
            top_n: Some(2),
            ..RerankOptions::default()
        },
    )?;
    assert_eq!(ranking.results.len(), 2);
    assert_eq!(ranking.results.first().map(|r| r.index), Some(1));

    let batch_schema = Schema::from_value(json!({
        "type": "object",
        "properties": {
            "category": {"type": "string"},
            "reason": {"type": "string"}
        },
        "required": ["category", "reason"],
        "additionalProperties": false
    }));
    let job = client.submit_batch(
        &env_settings,
        "batch",
        &[BatchRequest {
            id: "req-1".to_owned(),
            messages: vec![Message::user("Classify")],
            reasoning_effort: None,
            max_output_tokens: None,
        }],
        SubmitBatchOptions {
            schema: Some(batch_schema.clone()),
            ..SubmitBatchOptions::default()
        },
    )?;
    assert_eq!(job.id, "batch_probe");
    assert_eq!(job.status, BatchStatus::Pending);
    assert!(!job.status.is_terminal());

    let status = client.batch_status(&env_settings, "batch_probe", None)?;
    assert_eq!(status.status, BatchStatus::Completed);
    assert!(status.status.is_terminal());

    let page = client.batch_results(
        &env_settings,
        "batch_probe",
        BatchResultsOptions {
            schema: Some(batch_schema),
            cursor: Some("c1".to_owned()),
            limit: Some(10),
            timeout: None,
        },
    )?;
    assert!(!page.has_more);
    let mut results = page.results.into_iter();
    let first = results.next().ok_or("missing first batch result")?;
    let second = results.next().ok_or("missing second batch result")?;
    assert_eq!(first.id, "req-1");
    assert_eq!(
        first
            .completion
            .ok_or("missing batch completion")?
            .deserialize::<LabelOutput>()?,
        LabelOutput {
            category: "billing".to_owned(),
            reason: "Duplicate charge".to_owned(),
        }
    );
    assert_eq!(second.id, "req-2");
    assert_eq!(second.error, Some(ErrorCode::ProviderError));

    let cancelled = client.cancel_batch(&env_settings, "batch_probe", None)?;
    assert_eq!(cancelled.status, BatchStatus::Cancelling);
    client.delete_batch(&env_settings, "batch_probe", None)?;

    let mut env_answers = ["openrouter", "yes"].into_iter();
    let mut cli_output = Vec::new();
    let cli_env = configure_cli_with(
        &client,
        |_| env_answers.next().map(str::to_owned).ok_or(camlock::CliPromptError::Eof),
        |_| Err(camlock::CliPromptError::Eof),
        |line| cli_output.push(line.to_owned()),
    )?;
    assert_eq!(cli_env, Some(env_settings));

    let mut app_answers = ["openrouter", "no", "yes"].into_iter();
    let cli_app = configure_cli_with(
        &client,
        |_| app_answers.next().map(str::to_owned).ok_or(camlock::CliPromptError::Eof),
        |_| Ok(CLI_APP_KEY.to_owned()),
        |_| {},
    )?;
    assert_eq!(cli_app, Some(app_settings));

    let recorded = transport.take_requests();
    assert!(recorded.len() >= 16);
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    check_basics()?;
    check_client_operations()?;
    let mode = std::env::args().nth(1).unwrap_or_else(|| "default".to_owned());
    println!("Rust package probe passed ({mode}).");
    Ok(())
}
