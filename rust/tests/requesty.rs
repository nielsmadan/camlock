mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use camlock::{
    AccountCreditsStatus, Client, ClientOptions, CompleteOptions, EmbedOptions, ErrorCode,
    InMemoryKeyStore, KeyLimitStatus, KeyStatus, KeyStore, ModelPolicy, Privacy, Provider, Schema,
    Task,
};

use support::openrouter::{PINNED_MODEL, synthetic_messages};
use support::requesty::{requesty_drivers, requesty_tasks};
use support::{
    API, APP_SETTINGS, ENV_NAME, ENV_SETTINGS, ExpectedError, MockTransport, REQUESTY_API,
    REQUESTY_APP_SETTINGS, REQUESTY_ENV_NAME, REQUESTY_ENV_SETTINGS, RecordingStore, VERCEL_API,
    VERCEL_APP_SETTINGS, VERCEL_ENV_NAME, VERCEL_ENV_SETTINGS, assert_failure, env_map,
    fixture_groups, header_value, load_fixture, requesty_env_client, synthetic_response,
};

const OPENROUTER_KEY: &str = "sk-or-v1-synthetic-openrouter-key";
const VERCEL_KEY: &str = "vck-synthetic-vercel-key";
const REQUESTY_KEY: &str = "rqsty-synthetic-requesty-key";

#[test]
fn requesty_fixtures_pass() -> Result<(), String> {
    let fixture = load_fixture("requesty")?;
    let groups = fixture_groups(&fixture)?;
    let drivers = requesty_drivers();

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
        if req.url == format!("{REQUESTY_API}/models") {
            return Ok(synthetic_response(200, br#"{"data":[]}"#.to_vec()));
        }
        Err(camlock::TransportError::InvalidRequest)
    });
    let client = Client::with_options(
        requesty_tasks()?,
        ClientOptions {
            key_store: Some(store.clone()),
            environment: Some(env_map([
                (ENV_NAME, OPENROUTER_KEY),
                (VERCEL_ENV_NAME, VERCEL_KEY),
                (REQUESTY_ENV_NAME, REQUESTY_KEY),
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

    client
        .test_connection(&REQUESTY_ENV_SETTINGS, None)
        .map_err(|e| e.to_string())?;

    let requests = transport.requests()?;
    let expected_auth = [
        ("OpenRouter", OPENROUTER_KEY),
        ("Vercel", VERCEL_KEY),
        ("Requesty", REQUESTY_KEY),
    ];
    if requests.len() != expected_auth.len() {
        return Err(format!(
            "expected {} requests, got {}",
            expected_auth.len(),
            requests.len()
        ));
    }
    for (req, (provider, key)) in requests.iter().zip(expected_auth) {
        if header_value(req, "Authorization") != Some(&format!("Bearer {key}")) {
            return Err(format!("{provider} request used wrong key"));
        }
    }

    client
        .configure(&APP_SETTINGS, Some(OPENROUTER_KEY))
        .map_err(|e| e.to_string())?;
    client
        .configure(&VERCEL_APP_SETTINGS, Some(VERCEL_KEY))
        .map_err(|e| e.to_string())?;
    client
        .configure(&REQUESTY_APP_SETTINGS, Some(REQUESTY_KEY))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        store.get_key(Provider::OpenRouter).ok().flatten(),
        Some(OPENROUTER_KEY.to_owned())
    );
    assert_eq!(
        store.get_key(Provider::Vercel).ok().flatten(),
        Some(VERCEL_KEY.to_owned())
    );
    assert_eq!(
        store.get_key(Provider::Requesty).ok().flatten(),
        Some(REQUESTY_KEY.to_owned())
    );
    Ok(())
}

#[test]
fn other_provider_only_pinned_task_fails_on_requesty() -> Result<(), String> {
    let task = Task::new(
        "other_only",
        ModelPolicy::Models(BTreeMap::from([
            (Provider::OpenRouter, PINNED_MODEL.to_owned()),
            (Provider::Vercel, PINNED_MODEL.to_owned()),
        ])),
    )
    .map_err(|e| e.to_string())?;
    let transport = MockTransport::respond_with(synthetic_response(200, b"{}".to_vec()));
    let client = requesty_env_client(transport.clone(), vec![task])?;
    assert_failure(
        client.complete(
            &REQUESTY_ENV_SETTINGS,
            "other_only",
            &synthetic_messages(),
            CompleteOptions::default(),
        ),
        &ExpectedError {
            code: ErrorCode::InvalidTask,
            status_code: None,
            expect_no_status: true,
            retry_after: None,
        },
        "other_only on requesty",
    )?;
    assert_failure(
        client.embed(
            &REQUESTY_ENV_SETTINGS,
            "other_only",
            &["hello".to_owned()],
            EmbedOptions {
                timeout: Some(std::time::Duration::ZERO),
                ..EmbedOptions::default()
            },
        ),
        &ExpectedError {
            code: ErrorCode::InvalidTask,
            status_code: None,
            expect_no_status: true,
            retry_after: None,
        },
        "other_only embed on requesty before timeout validation",
    )?;
    if !transport.requests()?.is_empty() {
        return Err("expected no HTTP requests".to_owned());
    }
    Ok(())
}

#[test]
fn requesty_privacy_gated_before_schema_prep_and_key_lookup() -> Result<(), String> {
    let model = || {
        ModelPolicy::Models(BTreeMap::from([(
            Provider::Requesty,
            PINNED_MODEL.to_owned(),
        )]))
    };
    for privacy in [Privacy::NoTraining, Privacy::Zdr] {
        let task = Task::with_privacy("private", model(), privacy).map_err(|e| e.to_string())?;
        let store = RecordingStore::failing(true, true);
        let transport =
            MockTransport::with_handler(|_| Err(camlock::TransportError::InvalidRequest));
        let client = Client::with_options(
            vec![task],
            ClientOptions {
                key_store: Some(Arc::new(store.clone())),
                environment: Some(env_map([])),
                transport: Some(Arc::new(transport.clone())),
            },
        )
        .map_err(|e| e.to_string())?;
        let expected = ExpectedError {
            code: ErrorCode::InvalidRequest,
            status_code: None,
            expect_no_status: true,
            retry_after: None,
        };
        assert_failure(
            client.complete(
                &REQUESTY_APP_SETTINGS,
                "private",
                &synthetic_messages(),
                CompleteOptions {
                    schema: Some(Schema::from_json_str(r#"{"type":"array"}"#)),
                    ..CompleteOptions::default()
                },
            ),
            &expected,
            &format!("complete {privacy:?}"),
        )?;
        assert_failure(
            client.embed(
                &REQUESTY_APP_SETTINGS,
                "private",
                &["hello".to_owned()],
                EmbedOptions::default(),
            ),
            &expected,
            &format!("embed {privacy:?}"),
        )?;
        if !store.actions()?.is_empty() {
            return Err(format!("{privacy:?}: expected no store actions"));
        }
        if !transport.requests()?.is_empty() {
            return Err(format!("{privacy:?}: expected no HTTP requests"));
        }
    }
    Ok(())
}

#[cfg(feature = "cli")]
#[test]
fn cli_configures_requesty_with_env_key() -> Result<(), String> {
    use camlock::ModelLevel;
    use support::SYNTHETIC_KEY;

    let transport =
        MockTransport::respond_with(synthetic_response(200, br#"{"data":[]}"#.to_vec()));
    let client = Client::with_options(
        vec![
            Task::new("summary", ModelPolicy::Level(ModelLevel::Small))
                .map_err(|e| e.to_string())?,
        ],
        ClientOptions {
            key_store: None,
            environment: Some(env_map([(REQUESTY_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport)),
        },
    )
    .map_err(|e| e.to_string())?;
    let mut answers = ["requesty", "yes"].into_iter();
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
    assert_eq!(selected, Some(REQUESTY_ENV_SETTINGS));
    assert!(
        output
            .iter()
            .any(|line| line == "https://app.requesty.ai/api-keys")
    );
    assert!(output.iter().all(|line| !line.contains(SYNTHETIC_KEY)));
    Ok(())
}
