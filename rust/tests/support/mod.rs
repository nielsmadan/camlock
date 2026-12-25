#![allow(dead_code, unreachable_pub)]

pub mod contracts;
pub mod json;
pub mod openrouter;
pub mod requesty;
pub mod vercel;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use camlock::{
    CamlockError, CredentialSource, ErrorCode, HttpBody, HttpRequest, HttpResponse, HttpTransport,
    KeyStore, KeyStoreError, Provider, Settings, Task, TransportError, Usage,
};
use serde::Deserializer as _;
use serde_json::Value;

pub use json::FixtureJson;

pub const API: &str = "https://openrouter.ai/api";
pub const VERCEL_API: &str = "https://ai-gateway.vercel.sh/v1";
pub const REQUESTY_API: &str = "https://router.requesty.ai/v1";
pub const ENV_NAME: &str = "OPENROUTER_API_KEY";
pub const VERCEL_ENV_NAME: &str = "AI_GATEWAY_API_KEY";
pub const REQUESTY_ENV_NAME: &str = "REQUESTY_API_KEY";
pub const SYNTHETIC_KEY: &str = "sk-or-v1-synthetic-key";
pub const ENV_SETTINGS: Settings =
    Settings::new(Provider::OpenRouter, CredentialSource::Environment);
pub const APP_SETTINGS: Settings = Settings::new(Provider::OpenRouter, CredentialSource::AppKey);
pub const VERCEL_ENV_SETTINGS: Settings =
    Settings::new(Provider::Vercel, CredentialSource::Environment);
pub const VERCEL_APP_SETTINGS: Settings = Settings::new(Provider::Vercel, CredentialSource::AppKey);
pub const REQUESTY_ENV_SETTINGS: Settings =
    Settings::new(Provider::Requesty, CredentialSource::Environment);
pub const REQUESTY_APP_SETTINGS: Settings =
    Settings::new(Provider::Requesty, CredentialSource::AppKey);

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from(".."), PathBuf::from)
}

pub fn load_fixture(name: &str) -> Result<FixtureJson, String> {
    let path = repo_root()
        .join("spec/fixtures")
        .join(format!("{name}.json"));
    let raw = std::fs::read_to_string(&path).map_err(|err| format!("read {name}: {err}"))?;
    FixtureJson::parse(&raw).map_err(|err| format!("parse {name}: {err}"))
}

pub fn fixture_groups(fixture: &FixtureJson) -> Result<BTreeMap<String, &FixtureJson>, String> {
    let root = fixture
        .as_object()
        .ok_or_else(|| "fixture root must be object".to_owned())?;
    let mut groups = BTreeMap::new();
    for (key, value) in root {
        if value.as_array().is_some() {
            groups.insert(key.clone(), value);
            continue;
        }
        let Some(child) = value.as_object() else {
            return Err(format!("{key}: fixture group must be array or object"));
        };
        let lists: Vec<&(String, FixtureJson)> = child
            .iter()
            .filter(|(_, item)| item.as_array().is_some())
            .collect();
        if child.is_empty() || lists.len() != child.len() {
            groups.insert(key.clone(), value);
        }
        for (subkey, subval) in lists {
            groups.insert(format!("{key}.{subkey}"), subval);
        }
    }
    Ok(groups)
}

pub fn case_identifier(item: &FixtureJson) -> Option<String> {
    if let Some(name) = item.get("name").and_then(FixtureJson::as_str) {
        return Some(name.to_owned());
    }
    if let Some(status) = item.get("status").and_then(FixtureJson::as_i64) {
        return Some(status.to_string());
    }
    if let Some(level) = item.get("level").and_then(FixtureJson::as_str) {
        return Some(level.to_owned());
    }
    None
}

pub fn case_label(item: &FixtureJson) -> String {
    case_identifier(item).unwrap_or_else(|| "<unnamed>".to_owned())
}

pub fn req_arr<'a>(value: &'a FixtureJson, label: &str) -> Result<&'a [FixtureJson], String> {
    value
        .as_array()
        .ok_or_else(|| format!("{label}: expected array"))
}

pub fn req_str<'a>(map: &'a FixtureJson, key: &str, label: &str) -> Result<&'a str, String> {
    map.get(key)
        .and_then(FixtureJson::as_str)
        .ok_or_else(|| format!("{label}: expected string field '{key}'"))
}

pub fn opt_str<'a>(map: &'a FixtureJson, key: &str) -> Option<&'a str> {
    map.get(key).and_then(FixtureJson::as_str)
}

pub fn opt_u64(map: &FixtureJson, key: &str) -> Result<Option<u64>, String> {
    match map.get(key) {
        None | Some(FixtureJson::Null) => Ok(None),
        Some(num) => num
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("expected u64 for '{key}', got {num:?}")),
    }
}

pub fn opt_u16(map: &FixtureJson, key: &str) -> Result<Option<u16>, String> {
    opt_u64(map, key)?
        .map(|val| u16::try_from(val).map_err(|_| format!("u16 overflow for '{key}': {val}")))
        .transpose()
}

pub fn opt_usize(map: &FixtureJson, key: &str) -> Result<Option<usize>, String> {
    opt_u64(map, key)?
        .map(|val| usize::try_from(val).map_err(|_| format!("usize overflow for '{key}': {val}")))
        .transpose()
}

pub fn opt_f64(map: &FixtureJson, key: &str) -> Result<Option<f64>, String> {
    match map.get(key) {
        None | Some(FixtureJson::Null) => Ok(None),
        Some(num) => num
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("expected f64 for '{key}', got {num:?}")),
    }
}

pub fn parse_error_code(text: &str) -> Result<ErrorCode, String> {
    text.parse::<ErrorCode>()
        .map_err(|_| format!("unknown ErrorCode: {text}"))
}

#[derive(Clone, Debug)]
pub struct ExpectedError {
    pub code: ErrorCode,
    pub status_code: Option<u16>,
    pub expect_no_status: bool,
    pub retry_after: Option<f64>,
}

pub fn expected_error(item: &FixtureJson) -> Result<Option<ExpectedError>, String> {
    let Some(raw_code) = opt_str(item, "error") else {
        return Ok(None);
    };
    let code = parse_error_code(raw_code)?;
    let (status_code, expect_no_status) = match item.get("status") {
        None | Some(FixtureJson::Null) => (None, true),
        Some(_) => (opt_u16(item, "status")?, false),
    };
    let retry_after = opt_f64(item, "retry_after")?;
    Ok(Some(ExpectedError {
        code,
        status_code,
        expect_no_status,
        retry_after,
    }))
}

pub fn assert_error_matches(
    err: &CamlockError,
    expected: &ExpectedError,
    label: &str,
) -> Result<(), String> {
    if err.code() != expected.code {
        return Err(format!(
            "{label}: expected error {}, got {}",
            expected.code,
            err.code()
        ));
    }
    if expected.expect_no_status && err.status_code().is_some() {
        return Err(format!(
            "{label}: expected no status, got {:?}",
            err.status_code()
        ));
    }
    if let Some(status) = expected.status_code
        && err.status_code() != Some(status)
    {
        return Err(format!(
            "{label}: expected status {status:?}, got {:?}",
            err.status_code()
        ));
    }
    if let Some(retry) = expected.retry_after {
        match err.retry_after() {
            Some(actual) if actual.to_bits() == retry.to_bits() => {}
            other => {
                return Err(format!(
                    "{label}: expected retry_after {retry:?}, got {other:?}"
                ));
            }
        }
    } else if err.retry_after().is_some() {
        return Err(format!(
            "{label}: expected no retry_after, got {:?}",
            err.retry_after()
        ));
    }
    let message = err.to_string();
    if message != err.code().message() {
        return Err(format!(
            "{label}: Display mismatch: {message:?} vs {:?}",
            err.code().message()
        ));
    }
    if message.contains(SYNTHETIC_KEY) || message.contains("synthetic-sensitive-key") {
        return Err(format!("{label}: error leaked key material"));
    }
    Ok(())
}

pub fn assert_failure<T: std::fmt::Debug>(
    result: camlock::Result<T>,
    expected: &ExpectedError,
    label: &str,
) -> Result<(), String> {
    match result {
        Ok(value) => Err(format!(
            "{label}: expected error {}, got Ok({value:?})",
            expected.code
        )),
        Err(err) => assert_error_matches(&err, expected, label),
    }
}

pub fn assert_no_secrets(text: &str, label: &str) -> Result<(), String> {
    for forbidden in [SYNTHETIC_KEY, "synthetic-sensitive-key", "Synthetic prompt"] {
        if text.contains(forbidden) {
            return Err(format!("{label}: leaked {forbidden:?} in {text:?}"));
        }
    }
    Ok(())
}

pub fn parse_expected_usage(value: Option<&FixtureJson>) -> Result<Option<Usage>, String> {
    match value {
        None | Some(FixtureJson::Null) => Ok(None),
        Some(raw) => {
            if !raw.is_object() {
                return Err("usage must be object".to_owned());
            }
            Ok(Some(Usage {
                prompt_tokens: opt_u64(raw, "prompt_tokens")?,
                completion_tokens: opt_u64(raw, "completion_tokens")?,
                reasoning_tokens: opt_u64(raw, "reasoning_tokens")?,
                cost: opt_f64(raw, "cost")?,
            }))
        }
    }
}

pub fn assert_usage_eq(
    actual: Option<&Usage>,
    expected: Option<&Usage>,
    label: &str,
) -> Result<(), String> {
    if actual != expected {
        return Err(format!(
            "{label}: usage mismatch: actual={actual:?} expected={expected:?}"
        ));
    }
    Ok(())
}

pub fn synthetic_response(status_code: u16, body: Vec<u8>) -> HttpResponse {
    HttpResponse {
        status_code,
        headers: Vec::new(),
        body: HttpBody::Bytes(body),
    }
}

pub fn fixture_response(
    item: &FixtureJson,
    fallback: Option<&[u8]>,
) -> Result<HttpResponse, String> {
    let status_code = opt_u16(item, "status")?.unwrap_or(200);
    let mut headers = Vec::new();
    if let Some(raw_headers) = item.get("headers").and_then(FixtureJson::as_object) {
        for (name, value) in raw_headers {
            let text = value
                .as_str()
                .ok_or_else(|| format!("header '{name}' must be string"))?;
            headers.push((name.clone(), text.to_owned()));
        }
    }
    let body = if let Some(content) = item.get("content") {
        let text = content
            .as_str()
            .ok_or_else(|| "fixture 'content' must be string".to_owned())?;
        text.as_bytes().to_vec()
    } else if let Some(body_value) = item.get("body") {
        body_value.to_json_string().into_bytes()
    } else if let Some(bytes) = fallback {
        bytes.to_vec()
    } else {
        b"{}".to_vec()
    };
    Ok(HttpResponse {
        status_code,
        headers,
        body: HttpBody::Bytes(body),
    })
}

type TransportHandler = dyn Fn(&HttpRequest) -> std::result::Result<HttpResponse, TransportError>
    + Send
    + Sync
    + 'static;

#[derive(Clone)]
pub struct MockTransport {
    requests: Arc<Mutex<Vec<HttpRequest>>>,
    handler: Arc<TransportHandler>,
}

impl MockTransport {
    pub fn respond_with(response: HttpResponse) -> Self {
        Self::with_handler(move |_| Ok(response.clone()))
    }

    pub fn with_handler(
        handler: impl Fn(&HttpRequest) -> std::result::Result<HttpResponse, TransportError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            requests: Arc::new(Mutex::new(Vec::new())),
            handler: Arc::new(handler),
        }
    }

    pub fn requests(&self) -> Result<Vec<HttpRequest>, String> {
        self.requests
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| "mock transport mutex poisoned".to_owned())
    }
}

impl HttpTransport for MockTransport {
    fn send(&self, request: &HttpRequest) -> std::result::Result<HttpResponse, TransportError> {
        if let Ok(mut guard) = self.requests.lock() {
            guard.push(request.clone());
        }
        (self.handler)(request)
    }
}

#[derive(Clone)]
pub struct RecordingStore {
    key: Arc<Mutex<Option<String>>>,
    actions: Arc<Mutex<Vec<String>>>,
    fail_get: bool,
    fail_set: bool,
}

impl RecordingStore {
    pub fn new(initial: Option<&str>) -> Self {
        Self {
            key: Arc::new(Mutex::new(initial.map(str::to_owned))),
            actions: Arc::new(Mutex::new(Vec::new())),
            fail_get: false,
            fail_set: false,
        }
    }

    pub fn failing(fail_get: bool, fail_set: bool) -> Self {
        Self {
            key: Arc::new(Mutex::new(None)),
            actions: Arc::new(Mutex::new(Vec::new())),
            fail_get,
            fail_set,
        }
    }

    pub fn actions(&self) -> Result<Vec<String>, String> {
        self.actions
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| "store actions mutex poisoned".to_owned())
    }

    pub fn current(&self) -> Result<Option<String>, String> {
        self.key
            .lock()
            .map(|guard| guard.clone())
            .map_err(|_| "store key mutex poisoned".to_owned())
    }
}

impl KeyStore for RecordingStore {
    fn get_key(&self, provider: Provider) -> std::result::Result<Option<String>, KeyStoreError> {
        if let Ok(mut actions) = self.actions.lock() {
            actions.push(format!("get:{provider}"));
        }
        if self.fail_get {
            return Err(Box::new(std::io::Error::other(SYNTHETIC_KEY)));
        }
        let guard = self
            .key
            .lock()
            .map_err(|_| -> KeyStoreError { Box::new(std::io::Error::other("poisoned")) })?;
        Ok(guard.clone())
    }

    fn set_key(&self, provider: Provider, key: &str) -> std::result::Result<(), KeyStoreError> {
        if let Ok(mut actions) = self.actions.lock() {
            actions.push(format!("set:{provider}"));
        }
        if self.fail_set {
            return Err(Box::new(std::io::Error::other(SYNTHETIC_KEY)));
        }
        let mut guard = self
            .key
            .lock()
            .map_err(|_| -> KeyStoreError { Box::new(std::io::Error::other("poisoned")) })?;
        *guard = Some(key.to_owned());
        drop(guard);
        Ok(())
    }
}

pub fn env_map(
    pairs: impl IntoIterator<Item = (&'static str, &'static str)>,
) -> Arc<camlock::EnvLookup> {
    let map: BTreeMap<String, String> = pairs
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    Arc::new(move |name| map.get(name).cloned())
}

pub fn json_object_keys(raw: &[u8]) -> Result<Vec<String>, String> {
    struct KeyOrderVisitor;

    impl<'de> serde::de::Visitor<'de> for KeyOrderVisitor {
        type Value = Vec<String>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut keys = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                let _ignored: serde::de::IgnoredAny = map.next_value()?;
                keys.push(key);
            }
            Ok(keys)
        }
    }

    let mut deserializer = serde_json::Deserializer::from_slice(raw);
    let keys = deserializer
        .deserialize_map(KeyOrderVisitor)
        .map_err(|err| format!("extract json keys: {err}"))?;
    deserializer
        .end()
        .map_err(|err| format!("trailing json bytes: {err}"))?;
    Ok(keys)
}

pub fn header_value<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

pub fn sent_payload(request: &HttpRequest) -> Result<Value, String> {
    let body = request
        .body
        .as_deref()
        .ok_or_else(|| "expected request body".to_owned())?;
    serde_json::from_slice(body).map_err(|err| format!("parse request body: {err}"))
}

pub fn assert_eq_set<T: Ord + std::fmt::Debug>(
    actual: impl IntoIterator<Item = T>,
    expected: impl IntoIterator<Item = T>,
    label: &str,
) -> Result<(), String> {
    let left: BTreeSet<T> = actual.into_iter().collect();
    let right: BTreeSet<T> = expected.into_iter().collect();
    if left != right {
        return Err(format!(
            "{label}: set mismatch: actual={left:?} expected={right:?}"
        ));
    }
    Ok(())
}

pub fn env_client(transport: MockTransport, tasks: Vec<Task>) -> Result<camlock::Client, String> {
    camlock::Client::with_options(
        tasks,
        camlock::ClientOptions {
            key_store: None,
            environment: Some(env_map([(ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport)),
        },
    )
    .map_err(|err| format!("create client: {err}"))
}

pub fn vercel_env_client(
    transport: MockTransport,
    tasks: Vec<Task>,
) -> Result<camlock::Client, String> {
    camlock::Client::with_options(
        tasks,
        camlock::ClientOptions {
            key_store: None,
            environment: Some(env_map([(VERCEL_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport)),
        },
    )
    .map_err(|err| format!("create client: {err}"))
}

pub fn requesty_env_client(
    transport: MockTransport,
    tasks: Vec<Task>,
) -> Result<camlock::Client, String> {
    camlock::Client::with_options(
        tasks,
        camlock::ClientOptions {
            key_store: None,
            environment: Some(env_map([(REQUESTY_ENV_NAME, SYNTHETIC_KEY)])),
            transport: Some(Arc::new(transport)),
        },
    )
    .map_err(|err| format!("create client: {err}"))
}
