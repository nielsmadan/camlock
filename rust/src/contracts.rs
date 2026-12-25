use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use serde::de::{self, MapAccess, Visitor};

use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::is_blank;
use crate::internal::json::{FloatMode, StrictJsonValue, parse_json_object_str};

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[non_exhaustive]
pub enum Provider {
    #[serde(rename = "openrouter")]
    OpenRouter,
    #[serde(rename = "vercel")]
    Vercel,
    #[serde(rename = "requesty")]
    Requesty,
}

impl Provider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
            Self::Vercel => "vercel",
            Self::Requesty => "requesty",
        }
    }

    fn parse_exact(value: &str) -> Option<Self> {
        match value {
            "openrouter" => Some(Self::OpenRouter),
            "vercel" => Some(Self::Vercel),
            "requesty" => Some(Self::Requesty),
            _ => None,
        }
    }
}

impl fmt::Display for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProviderInfo {
    pub provider: Provider,
    pub label: &'static str,
    pub api_key_url: &'static str,
    pub env_var: &'static str,
    pub instructions: &'static str,
}

const PROVIDERS: [ProviderInfo; 3] = [
    ProviderInfo {
        provider: Provider::OpenRouter,
        label: "OpenRouter",
        api_key_url: "https://openrouter.ai/settings/keys",
        env_var: "OPENROUTER_API_KEY",
        instructions: "Create a regular API key on your OpenRouter API Keys page.",
    },
    ProviderInfo {
        provider: Provider::Vercel,
        label: "Vercel AI Gateway",
        api_key_url: "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys",
        env_var: "AI_GATEWAY_API_KEY",
        instructions: "Create an API key on your Vercel AI Gateway API Keys page.",
    },
    ProviderInfo {
        provider: Provider::Requesty,
        label: "Requesty",
        api_key_url: "https://app.requesty.ai/api-keys",
        env_var: "REQUESTY_API_KEY",
        instructions: "Create an inference API key on your Requesty API Keys page.",
    },
];

pub const fn providers() -> &'static [ProviderInfo] {
    &PROVIDERS
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CredentialSource {
    AppKey,
    Environment,
}

impl CredentialSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppKey => "app_key",
            Self::Environment => "environment",
        }
    }

    fn parse_exact(value: &str) -> Option<Self> {
        match value {
            "app_key" => Some(Self::AppKey),
            "environment" => Some(Self::Environment),
            _ => None,
        }
    }
}

impl fmt::Display for CredentialSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Settings {
    pub provider: Provider,
    pub credential_source: CredentialSource,
}

impl<'de> serde::Deserialize<'de> for Settings {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct SettingsVisitor;

        impl<'de> Visitor<'de> for SettingsVisitor {
            type Value = Settings;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a settings object with provider and credential_source")
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut provider = None;
                let mut credential_source = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "provider" => {
                            if provider.is_some() {
                                return Err(de::Error::duplicate_field("provider"));
                            }
                            let value: String = map.next_value()?;
                            let parsed = Provider::parse_exact(&value).ok_or_else(|| {
                                de::Error::custom(ErrorCode::InvalidSettings.message())
                            })?;
                            provider = Some(parsed);
                        }
                        "credential_source" => {
                            if credential_source.is_some() {
                                return Err(de::Error::duplicate_field("credential_source"));
                            }
                            let value: String = map.next_value()?;
                            let parsed =
                                CredentialSource::parse_exact(&value).ok_or_else(|| {
                                    de::Error::custom(ErrorCode::InvalidSettings.message())
                                })?;
                            credential_source = Some(parsed);
                        }
                        _ => return Err(de::Error::custom(ErrorCode::InvalidSettings.message())),
                    }
                }
                let provider = provider.ok_or_else(|| de::Error::missing_field("provider"))?;
                let credential_source = credential_source
                    .ok_or_else(|| de::Error::missing_field("credential_source"))?;
                Ok(Settings::new(provider, credential_source))
            }
        }

        deserializer.deserialize_map(SettingsVisitor)
    }
}

impl Settings {
    pub const fn new(provider: Provider, credential_source: CredentialSource) -> Self {
        Self {
            provider,
            credential_source,
        }
    }

    pub fn from_mapping(value: &serde_json::Value) -> Result<Self> {
        let Some(object) = value.as_object() else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        if object.len() != 2 {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        }
        let Some(provider_value) = object.get("provider").and_then(serde_json::Value::as_str)
        else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        let Some(source_value) = object
            .get("credential_source")
            .and_then(serde_json::Value::as_str)
        else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        let (Some(provider), Some(credential_source)) = (
            Provider::parse_exact(provider_value),
            CredentialSource::parse_exact(source_value),
        ) else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        Ok(Self::new(provider, credential_source))
    }

    pub fn from_json(json: &str) -> Result<Self> {
        let object = parse_json_object_str(json, FloatMode::Finite)
            .map_err(|_| CamlockError::new(ErrorCode::InvalidSettings))?;
        if object.len() != 2 {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        }
        let Some(provider_value) = object.get("provider").and_then(StrictJsonValue::as_str) else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        let Some(source_value) = object
            .get("credential_source")
            .and_then(StrictJsonValue::as_str)
        else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        let (Some(provider), Some(credential_source)) = (
            Provider::parse_exact(provider_value),
            CredentialSource::parse_exact(source_value),
        ) else {
            return Err(CamlockError::new(ErrorCode::InvalidSettings));
        };
        Ok(Self::new(provider, credential_source))
    }

    pub fn to_mapping(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::with_capacity(2);
        map.insert(
            "provider".to_owned(),
            serde_json::Value::String(self.provider.as_str().to_owned()),
        );
        map.insert(
            "credential_source".to_owned(),
            serde_json::Value::String(self.credential_source.as_str().to_owned()),
        );
        map
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    source: SchemaSource,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SchemaSource {
    Value(serde_json::Value),
    Json(String),
}

impl Schema {
    pub const fn from_value(value: serde_json::Value) -> Self {
        Self {
            source: SchemaSource::Value(value),
        }
    }

    pub fn from_json_str(json: impl Into<String>) -> Self {
        Self {
            source: SchemaSource::Json(json.into()),
        }
    }

    pub(crate) const fn source(&self) -> &SchemaSource {
        &self.source
    }
}

impl From<serde_json::Value> for Schema {
    fn from(value: serde_json::Value) -> Self {
        Self::from_value(value)
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ModelLevel {
    Small,
    Standard,
    Large,
}

impl ModelLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Standard => "standard",
            Self::Large => "large",
        }
    }
}

impl fmt::Display for ModelLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

const fn default_model(provider: Provider, level: ModelLevel) -> &'static str {
    match (provider, level) {
        (Provider::OpenRouter | Provider::Vercel | Provider::Requesty, ModelLevel::Small) => {
            "openai/gpt-5.6-luna"
        }
        (Provider::OpenRouter | Provider::Vercel | Provider::Requesty, ModelLevel::Standard) => {
            "openai/gpt-5.6-terra"
        }
        (Provider::OpenRouter | Provider::Vercel | Provider::Requesty, ModelLevel::Large) => {
            "openai/gpt-5.6-sol"
        }
    }
}

fn is_reserved_model_level(value: &str) -> bool {
    matches!(value, "small" | "standard" | "large")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelPolicy {
    Level(ModelLevel),
    Models(BTreeMap<Provider, String>),
}

#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Privacy {
    #[default]
    Standard,
    NoTraining,
    Zdr,
}

impl Privacy {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::NoTraining => "no_training",
            Self::Zdr => "zdr",
        }
    }
}

impl fmt::Display for Privacy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    name: String,
    model: ModelPolicy,
    privacy: Privacy,
}

impl Task {
    pub fn new(name: impl Into<String>, model: ModelPolicy) -> Result<Self> {
        Self::with_privacy(name, model, Privacy::Standard)
    }

    pub fn with_privacy(
        name: impl Into<String>,
        model: ModelPolicy,
        privacy: Privacy,
    ) -> Result<Self> {
        let name = name.into();
        if is_blank(&name) {
            return Err(CamlockError::new(ErrorCode::InvalidTask));
        }
        if let ModelPolicy::Models(ref models) = model
            && (models.is_empty()
                || models
                    .values()
                    .any(|id| is_blank(id) || is_reserved_model_level(id)))
        {
            return Err(CamlockError::new(ErrorCode::InvalidTask));
        }
        Ok(Self {
            name,
            model,
            privacy,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub const fn model(&self) -> &ModelPolicy {
        &self.model
    }

    pub const fn privacy(&self) -> Privacy {
        self.privacy
    }

    pub fn resolve_model(&self, provider: Provider) -> Result<String> {
        match &self.model {
            ModelPolicy::Level(level) => Ok(default_model(provider, *level).to_owned()),
            ModelPolicy::Models(models) => models
                .get(&provider)
                .cloned()
                .ok_or_else(|| CamlockError::new(ErrorCode::InvalidTask)),
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum RequestKind {
    Completion,
    Decision,
    Embedding,
    Rerank,
}

impl RequestKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completion => "completion",
            Self::Decision => "decision",
            Self::Embedding => "embedding",
            Self::Rerank => "rerank",
        }
    }
}

impl fmt::Display for RequestKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ReasoningEffort {
    None,
    Minimal,
    Low,
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

impl ReasoningEffort {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
        }
    }
}

impl fmt::Display for ReasoningEffort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    User,
    Assistant,
}

impl MessageRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

impl fmt::Display for MessageRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    pub role: MessageRole,
    pub content: String,
}

impl Message {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cost: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub provider: Provider,
    pub model: String,
    pub text: String,
    pub parsed: Option<serde_json::Map<String, serde_json::Value>>,
    pub usage: Option<Usage>,
}

impl Completion {
    pub fn deserialize<T: serde::de::DeserializeOwned>(&self) -> Result<T> {
        let Some(parsed) = &self.parsed else {
            return Err(CamlockError::new(ErrorCode::InvalidStructuredOutput));
        };
        serde_json::from_value(serde_json::Value::Object(parsed.clone()))
            .map_err(|_| CamlockError::new(ErrorCode::InvalidStructuredOutput))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Decision {
    pub provider: Provider,
    pub model: String,
    pub answers: BTreeMap<String, f64>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceOption {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionProbability {
    pub option: String,
    pub probability: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub provider: Provider,
    pub model: String,
    pub winner: String,
    pub probabilities: Vec<OptionProbability>,
    pub usage: Option<Usage>,
}

impl Choice {
    pub fn probability(&self, option: &str) -> Option<f64> {
        self.probabilities
            .iter()
            .find(|entry| entry.option == option)
            .map(|entry| entry.probability)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Embeddings {
    pub provider: Provider,
    pub model: String,
    pub vectors: Vec<Vec<f64>>,
    pub dimensions: usize,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RankedDocument {
    pub index: usize,
    pub relevance_score: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ranking {
    pub provider: Provider,
    pub model: String,
    pub results: Vec<RankedDocument>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelPricing {
    pub prompt: Option<String>,
    pub completion: Option<String>,
    pub request: Option<String>,
    pub input_cache_read: Option<String>,
    pub input_cache_write: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub provider: Provider,
    pub model: String,
    pub name: Option<String>,
    pub context_length: Option<u64>,
    pub pricing: ModelPricing,
    pub request_kinds: BTreeSet<RequestKind>,
    pub structured_output: bool,
    pub zdr_available: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BatchStatus {
    Pending,
    InProgress,
    Cancelling,
    Completed,
    Failed,
    Expired,
    Cancelled,
}

impl BatchStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Cancelling => "cancelling",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Expired | Self::Cancelled
        )
    }
}

impl fmt::Display for BatchStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchRequest {
    pub id: String,
    pub messages: Vec<Message>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub max_output_tokens: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchCounts {
    pub total: u64,
    pub completed: u64,
    pub failed: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatchJob {
    pub provider: Provider,
    pub id: String,
    pub status: BatchStatus,
    pub model: Option<String>,
    pub counts: Option<BatchCounts>,
    pub created_at: Option<u64>,
    pub expires_at: Option<u64>,
    pub finalized_at: Option<u64>,
    pub usage: Option<Usage>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatchResult {
    pub id: String,
    pub completion: Option<Completion>,
    pub error: Option<ErrorCode>,
    pub status_code: Option<u16>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatchResultsPage {
    pub provider: Provider,
    pub batch_id: String,
    pub results: Vec<BatchResult>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionStatus {
    pub settings: Option<Settings>,
    pub key_available: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyLimitStatus {
    pub provider: Provider,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub limit_reset: Option<String>,
    pub usage: Option<f64>,
    pub expires_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AccountCreditsStatus {
    pub provider: Provider,
    pub balance: Option<f64>,
    pub total_used: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum KeyStatus {
    KeyLimit(KeyLimitStatus),
    AccountCredits(AccountCreditsStatus),
}

impl KeyStatus {
    pub const fn provider(&self) -> Provider {
        match self {
            Self::KeyLimit(status) => status.provider,
            Self::AccountCredits(status) => status.provider,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ListModelsOptions {
    pub privacy: Privacy,
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct CompleteOptions {
    pub schema: Option<Schema>,
    pub timeout: Option<Duration>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub max_output_tokens: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct DecideOptions {
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct ChooseOptions {
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct EmbedOptions {
    pub dimensions: Option<u32>,
    pub input_type: Option<String>,
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct RerankOptions {
    pub top_n: Option<usize>,
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct SubmitBatchOptions {
    pub schema: Option<Schema>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub max_output_tokens: Option<u64>,
    pub timeout: Option<Duration>,
}

#[derive(Clone, Debug, Default)]
pub struct BatchResultsOptions {
    pub schema: Option<Schema>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
    pub timeout: Option<Duration>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_accepts_both_sources_and_round_trips() -> Result<()> {
        for source in [CredentialSource::AppKey, CredentialSource::Environment] {
            let settings = Settings::new(Provider::OpenRouter, source);
            let mapping = settings.to_mapping();
            let value = serde_json::Value::Object(mapping);
            assert_eq!(Settings::from_mapping(&value)?, settings);
            let json = serde_json::to_string(&settings)
                .map_err(|_| CamlockError::new(ErrorCode::InvalidSettings))?;
            let decoded: Settings = serde_json::from_str(&json)
                .map_err(|_| CamlockError::new(ErrorCode::InvalidSettings))?;
            assert_eq!(decoded, settings);
        }
        Ok(())
    }

    #[test]
    fn settings_rejects_invalid_shapes_and_values() {
        let invalid_json = [
            r#"["openrouter","environment"]"#,
            r#""openrouter""#,
            "null",
            "{}",
            r#"{"provider":"openrouter"}"#,
            r#"{"credential_source":"environment"}"#,
            r#"{"provider":"openrouter","credential_source":"environment","extra":true}"#,
            r#"{"provider":"openrouter","provider":"openrouter","credential_source":"environment"}"#,
            r#"{"provider":"openrouter","credential_source":"app_key","credential_source":"environment"}"#,
            r#"{"provider":"other","credential_source":"environment"}"#,
            r#"{"provider":"openrouter","credential_source":"other"}"#,
            r#"{"provider":1,"credential_source":"environment"}"#,
            r#"{"provider":"openrouter","credential_source":false}"#,
        ];
        for raw in invalid_json {
            assert!(
                serde_json::from_str::<Settings>(raw).is_err(),
                "expected serde error for {raw}"
            );
            assert_eq!(
                Settings::from_json(raw),
                Err(CamlockError::new(ErrorCode::InvalidSettings)),
                "expected InvalidSettings from Settings::from_json for {raw}"
            );
        }

        for raw in [
            r#"{"provider":"openrouter","credential_source":"environment"} []"#,
            r#"{"provider":"openrouter","credential_source":"environment","extra":NaN}"#,
            r#"{"\u0070rovider":"openrouter","provider":"openrouter","credential_source":"environment"}"#,
            "\u{FEFF}{\"provider\":\"openrouter\",\"credential_source\":\"environment\"}",
        ] {
            assert_eq!(
                Settings::from_json(raw),
                Err(CamlockError::new(ErrorCode::InvalidSettings)),
                "expected InvalidSettings from Settings::from_json for {raw}"
            );
        }
        assert_eq!(
            Settings::from_json(r#"{"provider":"openrouter","credential_source":"environment"}"#),
            Ok(Settings::new(
                Provider::OpenRouter,
                CredentialSource::Environment
            ))
        );

        let invalid_values = [
            json!(["openrouter", "environment"]),
            json!("openrouter"),
            json!(null),
            json!({}),
            json!({"provider": "openrouter"}),
            json!({"provider": "openrouter", "credential_source": "environment", "extra": 1}),
            json!({"provider": "other", "credential_source": "environment"}),
            json!({"provider": "openrouter", "credential_source": "other"}),
            json!({"provider": 1, "credential_source": "environment"}),
            json!({"provider": "openrouter", "credential_source": null}),
        ];
        for value in invalid_values {
            assert_eq!(
                Settings::from_mapping(&value),
                Err(CamlockError::new(ErrorCode::InvalidSettings))
            );
        }
    }

    #[test]
    fn task_validates_names_and_models_and_resolves_defaults() -> Result<()> {
        for blank in [
            "", " ", "\t\n\r", "\u{001C}", "\u{001D}", "\u{001E}", "\u{001F}", "\u{00A0}",
            "\u{3000}",
        ] {
            assert_eq!(
                Task::new(blank, ModelPolicy::Level(ModelLevel::Small)),
                Err(CamlockError::new(ErrorCode::InvalidTask))
            );
            assert_eq!(
                Task::new(
                    "valid",
                    ModelPolicy::Models(BTreeMap::from([(Provider::OpenRouter, blank.to_owned())]))
                ),
                Err(CamlockError::new(ErrorCode::InvalidTask))
            );
        }
        assert_eq!(
            Task::new("empty", ModelPolicy::Models(BTreeMap::new())),
            Err(CamlockError::new(ErrorCode::InvalidTask))
        );
        for reserved in ["small", "standard", "large"] {
            assert_eq!(
                Task::new(
                    "reserved",
                    ModelPolicy::Models(BTreeMap::from([(
                        Provider::OpenRouter,
                        reserved.to_owned()
                    )]))
                ),
                Err(CamlockError::new(ErrorCode::InvalidTask))
            );
        }

        let small = Task::new("s", ModelPolicy::Level(ModelLevel::Small))?;
        let standard = Task::new("m", ModelPolicy::Level(ModelLevel::Standard))?;
        let large = Task::new("l", ModelPolicy::Level(ModelLevel::Large))?;
        assert_eq!(
            small.resolve_model(Provider::OpenRouter)?,
            "openai/gpt-5.6-luna"
        );
        assert_eq!(
            standard.resolve_model(Provider::OpenRouter)?,
            "openai/gpt-5.6-terra"
        );
        assert_eq!(
            large.resolve_model(Provider::OpenRouter)?,
            "openai/gpt-5.6-sol"
        );
        assert_eq!(
            small.resolve_model(Provider::Vercel)?,
            "openai/gpt-5.6-luna"
        );
        assert_eq!(
            standard.resolve_model(Provider::Vercel)?,
            "openai/gpt-5.6-terra"
        );
        assert_eq!(large.resolve_model(Provider::Vercel)?, "openai/gpt-5.6-sol");
        assert_eq!(
            small.resolve_model(Provider::Requesty)?,
            "openai/gpt-5.6-luna"
        );
        assert_eq!(
            standard.resolve_model(Provider::Requesty)?,
            "openai/gpt-5.6-terra"
        );
        assert_eq!(
            large.resolve_model(Provider::Requesty)?,
            "openai/gpt-5.6-sol"
        );
        assert_eq!(small.privacy(), Privacy::Standard);

        let pinned = Task::with_privacy(
            "pinned",
            ModelPolicy::Models(BTreeMap::from([(
                Provider::OpenRouter,
                "vendor/model".to_owned(),
            )])),
            Privacy::Zdr,
        )?;
        assert_eq!(pinned.name(), "pinned");
        assert_eq!(pinned.privacy(), Privacy::Zdr);
        assert_eq!(pinned.resolve_model(Provider::OpenRouter)?, "vendor/model");
        Ok(())
    }

    #[test]
    fn completion_deserialize_hides_raw_values_on_error() -> Result<()> {
        #[derive(Debug, PartialEq, serde::Deserialize)]
        struct Summary {
            label: String,
            score: u32,
        }

        let mut ok_map = serde_json::Map::new();
        ok_map.insert("label".to_owned(), json!("ok"));
        ok_map.insert("score".to_owned(), json!(7));
        let valid = Completion {
            provider: Provider::OpenRouter,
            model: "m".to_owned(),
            text: "{}".to_owned(),
            parsed: Some(ok_map),
            usage: None,
        };
        assert_eq!(
            valid.deserialize::<Summary>()?,
            Summary {
                label: "ok".to_owned(),
                score: 7
            }
        );

        let missing = Completion {
            parsed: None,
            ..valid.clone()
        };
        assert_eq!(
            missing.deserialize::<Summary>(),
            Err(CamlockError::new(ErrorCode::InvalidStructuredOutput))
        );

        let mut bad_map = serde_json::Map::new();
        bad_map.insert("label".to_owned(), json!("secret-raw-value"));
        bad_map.insert("score".to_owned(), json!("not-a-number"));
        let mismatch = Completion {
            parsed: Some(bad_map),
            ..valid
        };
        let Err(err) = mismatch.deserialize::<Summary>() else {
            return Err(CamlockError::new(ErrorCode::InvalidRequest));
        };
        assert_eq!(err.code(), ErrorCode::InvalidStructuredOutput);
        assert_eq!(
            err.to_string(),
            ErrorCode::InvalidStructuredOutput.message()
        );
        Ok(())
    }

    fn assert_enum_cases<T>(cases: &[(T, &str)], as_str: fn(T) -> &'static str) -> Result<()>
    where
        T: Copy + Eq + fmt::Debug + fmt::Display + serde::Serialize + serde::de::DeserializeOwned,
    {
        for &(variant, expected) in cases {
            assert_eq!(as_str(variant), expected);
            assert_eq!(variant.to_string(), expected);
            let encoded = serde_json::to_string(&variant)
                .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
            assert_eq!(encoded, format!("\"{expected}\""));
            let decoded: T = serde_json::from_str(&encoded)
                .map_err(|_| CamlockError::new(ErrorCode::InvalidRequest))?;
            assert_eq!(decoded, variant);
        }
        Ok(())
    }

    #[test]
    fn enum_strings_and_serde_round_trip() -> Result<()> {
        assert_enum_cases(
            &[
                (Provider::OpenRouter, "openrouter"),
                (Provider::Vercel, "vercel"),
                (Provider::Requesty, "requesty"),
            ],
            Provider::as_str,
        )?;
        assert_enum_cases(
            &[
                (CredentialSource::AppKey, "app_key"),
                (CredentialSource::Environment, "environment"),
            ],
            CredentialSource::as_str,
        )?;
        assert_enum_cases(
            &[
                (ModelLevel::Small, "small"),
                (ModelLevel::Standard, "standard"),
                (ModelLevel::Large, "large"),
            ],
            ModelLevel::as_str,
        )?;
        assert_enum_cases(
            &[
                (Privacy::Standard, "standard"),
                (Privacy::NoTraining, "no_training"),
                (Privacy::Zdr, "zdr"),
            ],
            Privacy::as_str,
        )?;
        assert_enum_cases(
            &[
                (RequestKind::Completion, "completion"),
                (RequestKind::Decision, "decision"),
                (RequestKind::Embedding, "embedding"),
                (RequestKind::Rerank, "rerank"),
            ],
            RequestKind::as_str,
        )?;
        assert_enum_cases(
            &[
                (ReasoningEffort::None, "none"),
                (ReasoningEffort::Minimal, "minimal"),
                (ReasoningEffort::Low, "low"),
                (ReasoningEffort::Medium, "medium"),
                (ReasoningEffort::High, "high"),
                (ReasoningEffort::XHigh, "xhigh"),
                (ReasoningEffort::Max, "max"),
            ],
            ReasoningEffort::as_str,
        )?;
        assert_enum_cases(
            &[
                (MessageRole::System, "system"),
                (MessageRole::User, "user"),
                (MessageRole::Assistant, "assistant"),
            ],
            MessageRole::as_str,
        )?;
        assert_enum_cases(
            &[
                (BatchStatus::Pending, "pending"),
                (BatchStatus::InProgress, "in_progress"),
                (BatchStatus::Cancelling, "cancelling"),
                (BatchStatus::Completed, "completed"),
                (BatchStatus::Failed, "failed"),
                (BatchStatus::Expired, "expired"),
                (BatchStatus::Cancelled, "cancelled"),
            ],
            BatchStatus::as_str,
        )?;
        Ok(())
    }

    #[test]
    fn provider_metadata_and_enum_helpers() {
        let catalog = providers();
        assert_eq!(catalog.len(), 3);
        assert_eq!(
            catalog.first(),
            Some(&ProviderInfo {
                provider: Provider::OpenRouter,
                label: "OpenRouter",
                api_key_url: "https://openrouter.ai/settings/keys",
                env_var: "OPENROUTER_API_KEY",
                instructions: "Create a regular API key on your OpenRouter API Keys page.",
            })
        );
        assert_eq!(
            catalog.get(1),
            Some(&ProviderInfo {
                provider: Provider::Vercel,
                label: "Vercel AI Gateway",
                api_key_url: "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys",
                env_var: "AI_GATEWAY_API_KEY",
                instructions: "Create an API key on your Vercel AI Gateway API Keys page.",
            })
        );
        assert_eq!(
            catalog.get(2),
            Some(&ProviderInfo {
                provider: Provider::Requesty,
                label: "Requesty",
                api_key_url: "https://app.requesty.ai/api-keys",
                env_var: "REQUESTY_API_KEY",
                instructions: "Create an inference API key on your Requesty API Keys page.",
            })
        );
        assert_eq!(
            KeyStatus::KeyLimit(KeyLimitStatus {
                provider: Provider::OpenRouter,
                limit: None,
                remaining: None,
                limit_reset: None,
                usage: None,
                expires_at: None,
            })
            .provider(),
            Provider::OpenRouter
        );
        assert_eq!(
            KeyStatus::AccountCredits(AccountCreditsStatus {
                provider: Provider::Vercel,
                balance: Some(1.0),
                total_used: None,
            })
            .provider(),
            Provider::Vercel
        );
        assert!(BatchStatus::Completed.is_terminal());
        assert!(BatchStatus::Failed.is_terminal());
        assert!(BatchStatus::Expired.is_terminal());
        assert!(BatchStatus::Cancelled.is_terminal());
        assert!(!BatchStatus::Pending.is_terminal());
        assert!(!BatchStatus::InProgress.is_terminal());
        assert!(!BatchStatus::Cancelling.is_terminal());
        let choice = Choice {
            provider: Provider::OpenRouter,
            model: "m".to_owned(),
            winner: "a".to_owned(),
            probabilities: vec![
                OptionProbability {
                    option: "a".to_owned(),
                    probability: 0.75,
                },
                OptionProbability {
                    option: "b".to_owned(),
                    probability: 0.25,
                },
            ],
            usage: None,
        };
        assert_eq!(choice.probability("a"), Some(0.75));
        assert_eq!(choice.probability("c"), None);
    }
}
