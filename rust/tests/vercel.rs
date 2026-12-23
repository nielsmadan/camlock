mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use camlock::{
    AccountCreditsStatus, Client, ClientOptions, CompleteOptions, EmbedOptions, ErrorCode,
    HttpMethod, InMemoryKeyStore, KeyLimitStatus, KeyStatus, KeyStore, ModelPolicy, Privacy,
    Provider, RerankOptions, Task,
};
use serde_json::json;

use support::openrouter::{PINNED_MODEL, expect_single_request, synthetic_messages};
use support::vercel::{vercel_drivers, vercel_tasks};
use support::{
    API, APP_SETTINGS, ENV_NAME, ENV_SETTINGS, ExpectedError, MockTransport, VERCEL_API,
    VERCEL_APP_SETTINGS, VERCEL_ENV_NAME, VERCEL_ENV_SETTINGS, assert_failure, env_map,
    fixture_groups, header_value, load_fixture, sent_payload, synthetic_response,
    vercel_env_client,
};

const OPENROUTER_KEY: &str = "sk-or-v1-synthetic-openrouter-key";
const VERCEL_KEY: &str = "vck-synthetic-vercel-key";

#[test]
fn vercel_fixtures_pass() -> Result<(), String> {
    let fixture = load_fixture("vercel")?;
    let groups = fixture_groups(&fixture)?;
    let drivers = vercel_drivers();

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

#[test]
fn cross_provider_env_and_store_isolation() -> Result<(), String> {
    let store = Arc::new(InMemoryKeyStore::new());
    let transport = MockTransport::with_handler(|req| {
        if req.url == format!("{API}/v1/key") {
            return Ok(synthetic_response(
                200,
                br#"{"data":{"is_management_key":false,"limit":5}}"#.to_vec(),
            ));
        }
        if req.url == format!("{VERCEL_API}/credits") {
            return Ok(synthetic_response(
                200,
                br#"{"balance":"12.50","total_used":"3.25"}"#.to_vec(),
            ));
        }
        Err(camlock::TransportError::InvalidRequest)
    });
    let client = Client::with_options(
        vercel_tasks()?,
        ClientOptions {
            key_store: Some(store.clone()),
            environment: Some(env_map([
                (ENV_NAME, OPENROUTER_KEY),
                (VERCEL_ENV_NAME, VERCEL_KEY),
            ])),
            transport: Some(Arc::new(transport.clone())),
        },
    )
    .map_err(|e| e.to_string())?;

    let openrouter_status = client
        .key_status(&ENV_SETTINGS)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        openrouter_status,
        KeyStatus::KeyLimit(KeyLimitStatus {
            provider: Provider::OpenRouter,
            limit: Some(5.0),
            remaining: None,
            limit_reset: None,
            usage: None,
            expires_at: None,
        })
    );

    let vercel_status = client
        .key_status(&VERCEL_ENV_SETTINGS)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        vercel_status,
        KeyStatus::AccountCredits(AccountCreditsStatus {
            provider: Provider::Vercel,
            balance: Some(12.5),
            total_used: Some(3.25),
        })
    );

    let requests = transport.requests()?;
    if requests.len() != 2 {
        return Err(format!("expected 2 requests, got {}", requests.len()));
    }
    let Some(first) = requests.first() else {
        return Err("missing first request".to_owned());
    };
    let Some(second) = requests.get(1) else {
        return Err("missing second request".to_owned());
    };
    if header_value(first, "Authorization") != Some(&format!("Bearer {OPENROUTER_KEY}")) {
        return Err("OpenRouter request used wrong key".to_owned());
    }
    if header_value(second, "Authorization") != Some(&format!("Bearer {VERCEL_KEY}")) {
        return Err("Vercel request used wrong key".to_owned());
    }

    client
        .configure(&APP_SETTINGS, Some(OPENROUTER_KEY))
        .map_err(|e| e.to_string())?;
    client
        .configure(&VERCEL_APP_SETTINGS, Some(VERCEL_KEY))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        store.get_key(Provider::OpenRouter).ok().flatten(),
        Some(OPENROUTER_KEY.to_owned())
    );
    assert_eq!(
        store.get_key(Provider::Vercel).ok().flatten(),
        Some(VERCEL_KEY.to_owned())
    );
    Ok(())
}

#[test]
fn openrouter_only_pinned_task_fails_on_vercel() -> Result<(), String> {
    let task = Task::new(
        "or_only",
        ModelPolicy::Models(BTreeMap::from([(
            Provider::OpenRouter,
            PINNED_MODEL.to_owned(),
        )])),
    )
    .map_err(|e| e.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let client = vercel_env_client(transport.clone(), vec![task])?;
    assert_failure(
        client.complete(
            &VERCEL_ENV_SETTINGS,
            "or_only",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &ExpectedError {
            code: ErrorCode::InvalidTask,
            status_code: None,
            expect_no_status: true,
            retry_after: None,
        },
        "or_only on vercel",
    )?;
    if !transport.requests()?.is_empty() {
        return Err("expected no HTTP requests".to_owned());
    }
    Ok(())
}

#[test]
fn vercel_privacy_routing_for_embed_and_rerank() -> Result<(), String> {
    let model = || {
        ModelPolicy::Models(BTreeMap::from([(
            Provider::Vercel,
            PINNED_MODEL.to_owned(),
        )]))
    };
    let tasks = vec![
        Task::with_privacy("no_train", model(), Privacy::NoTraining).map_err(|e| e.to_string())?,
        Task::with_privacy("zdr", model(), Privacy::Zdr).map_err(|e| e.to_string())?,
    ];
    let embed_body = serde_json::to_vec(&json!({
        "model": PINNED_MODEL,
        "data": [{"index": 0, "embedding": [1.0, 2.0]}]
    }))
    .map_err(|e| e.to_string())?;
    let embed_transport = MockTransport::respond_with(synthetic_response(200, embed_body));
    let embed_client = vercel_env_client(embed_transport.clone(), tasks.clone())?;
    embed_client
        .embed(
            &VERCEL_ENV_SETTINGS,
            "no_train",
            &["hello".to_owned()],
            EmbedOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    let embed_req = expect_single_request(
        &embed_transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/embeddings"),
        "vercel no_train embed",
    )?;
    if sent_payload(&embed_req)?.get("providerOptions")
        != Some(&json!({"gateway": {"disallowPromptTraining": true}}))
    {
        return Err("expected disallowPromptTraining on embed".to_owned());
    }

    let rerank_body = serde_json::to_vec(&json!({
        "results": [{"index": 0, "relevance_score": 0.9}]
    }))
    .map_err(|e| e.to_string())?;
    let rerank_transport = MockTransport::respond_with(synthetic_response(200, rerank_body));
    let rerank_client = vercel_env_client(rerank_transport.clone(), tasks)?;
    let ranking = rerank_client
        .rerank(
            &VERCEL_ENV_SETTINGS,
            "zdr",
            "query",
            &["doc".to_owned()],
            RerankOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    if ranking.model != PINNED_MODEL {
        return Err(format!("expected model fallback, got {}", ranking.model));
    }
    let rerank_req = expect_single_request(
        &rerank_transport,
        HttpMethod::Post,
        &format!("{VERCEL_API}/rerank"),
        "vercel zdr rerank",
    )?;
    if sent_payload(&rerank_req)?.get("providerOptions")
        != Some(&json!({"gateway": {"zeroDataRetention": true}}))
    {
        return Err("expected zeroDataRetention on rerank".to_owned());
    }
    Ok(())
}

#[cfg(feature = "cli")]
#[test]
fn cli_configures_vercel_with_env_key() -> Result<(), String> {
    use camlock::ModelLevel;
    use support::SYNTHETIC_KEY;

    let transport =
        MockTransport::respond_with(synthetic_response(200, br#"{"balance":"5.00"}"#.to_vec()));
    let client = Client::with_options(
        vec![
            Task::new("summary", ModelPolicy::Level(ModelLevel::Small))
                .map_err(|e| e.to_string())?,
        ],
        ClientOptions {
            key_store: None,
            environment: Some(env_map([(VERCEL_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport)),
        },
    )
    .map_err(|e| e.to_string())?;
    let mut answers = ["vercel", "yes"].into_iter();
    let mut output = Vec::new();
    let selected = camlock::configure_cli_with(
        &client,
        |_| {
            answers
                .next()
                .map(str::to_owned)
                .ok_or(camlock::CliPromptError::Eof)
        },
        |_| Err(camlock::CliPromptError::Eof),
        |line| output.push(line.to_owned()),
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(selected, Some(VERCEL_ENV_SETTINGS));
    assert!(
        output
            .iter()
            .any(|line| line == "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys")
    );
    assert!(output.iter().all(|line| !line.contains(SYNTHETIC_KEY)));
    Ok(())
}
