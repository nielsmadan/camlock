use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use crate::contracts::{
    BatchJob, BatchRequest, BatchResultsOptions, BatchResultsPage, Choice, ChoiceOption,
    ChooseOptions, CompleteOptions, Completion, ConnectionStatus, CredentialSource, DecideOptions,
    Decision, EmbedOptions, Embeddings, KeyStatus, ListModelsOptions, Message, ModelInfo,
    ModelPolicy, Privacy, Provider, Ranking, RequestKind, RerankOptions, Schema, Settings,
    SubmitBatchOptions, Task, providers,
};
use crate::error::{CamlockError, ErrorCode, Result};
use crate::internal::http::{self, ProviderCall};
use crate::internal::is_blank;
use crate::internal::openrouter;
use crate::internal::openrouter::batch::BatchItem;
use crate::internal::requesty;
use crate::internal::schema::{PreparedSchema, prepare_schema};
use crate::internal::vercel;
use crate::store::KeyStore;
use crate::transport::HttpTransport;
#[cfg(feature = "ureq")]
use crate::transport::UreqTransport;

pub type EnvLookup = dyn Fn(&str) -> Option<String> + Send + Sync;

#[derive(Default)]
pub struct ClientOptions {
    pub key_store: Option<Arc<dyn KeyStore>>,
    pub environment: Option<Arc<EnvLookup>>,
    pub transport: Option<Arc<dyn HttpTransport>>,
}

pub struct Client {
    tasks: BTreeMap<String, Task>,
    key_store: Option<Arc<dyn KeyStore>>,
    environment: Arc<EnvLookup>,
    transport: Arc<dyn HttpTransport>,
}

impl Client {
    #[cfg(feature = "ureq")]
    pub fn new(tasks: impl IntoIterator<Item = Task>) -> Result<Self> {
        Self::with_options(tasks, ClientOptions::default())
    }

    pub fn with_options(
        tasks: impl IntoIterator<Item = Task>,
        options: ClientOptions,
    ) -> Result<Self> {
        let mut registry = BTreeMap::new();
        for task in tasks {
            let name = task.name().to_owned();
            if registry.insert(name, task).is_some() {
                return Err(CamlockError::new(ErrorCode::InvalidTask));
            }
        }
        let environment = options
            .environment
            .unwrap_or_else(|| Arc::new(default_env_lookup));
        #[cfg(feature = "ureq")]
        let transport = options
            .transport
            .unwrap_or_else(|| Arc::new(UreqTransport::new()));
        #[cfg(not(feature = "ureq"))]
        let transport = options
            .transport
            .ok_or_else(|| CamlockError::new(ErrorCode::InvalidRequest))?;
        Ok(Self {
            tasks: registry,
            key_store: options.key_store,
            environment,
            transport,
        })
    }

    pub fn can_save_keys(&self) -> bool {
        self.key_store.is_some()
    }

    pub fn status(&self, settings: Option<&Settings>) -> Result<ConnectionStatus> {
        let Some(settings) = settings else {
            return Ok(ConnectionStatus {
                settings: None,
                key_available: false,
            });
        };
        let key = self.selected_key(*settings)?;
        Ok(ConnectionStatus {
            settings: Some(*settings),
            key_available: key.is_some_and(|value| !is_blank(&value)),
        })
    }

    pub fn test_connection(&self, settings: &Settings, api_key: Option<&str>) -> Result<()> {
        if api_key.is_some() && settings.credential_source != CredentialSource::AppKey {
            return Err(CamlockError::new(ErrorCode::InvalidRequest));
        }
        let selected = match api_key {
            Some(candidate) => Some(candidate.to_owned()),
            None => self.selected_key(*settings)?,
        };
        let key = require_key(selected.as_deref())?;
        self.verify_key(settings.provider, key)
    }

    pub fn key_status(&self, settings: &Settings) -> Result<KeyStatus> {
        require_operation(settings.provider, Operation::KeyStatus)?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        match settings.provider {
            Provider::OpenRouter => {
                openrouter::operations::key_status(self.transport.as_ref(), key)
            }
            Provider::Vercel => vercel::operations::key_status(self.transport.as_ref(), key),
            Provider::Requesty => Err(CamlockError::new(ErrorCode::InvalidRequest)),
        }
    }

    pub fn configure(&self, settings: &Settings, api_key: Option<&str>) -> Result<Settings> {
        if settings.credential_source == CredentialSource::Environment {
            self.test_connection(settings, api_key)?;
            return Ok(*settings);
        }
        let store = self.require_store()?;
        let key = require_key(api_key)?;
        self.verify_key(settings.provider, key)?;
        store
            .set_key(settings.provider, key)
            .map_err(|_| CamlockError::new(ErrorCode::StoreUnavailable))?;
        Ok(*settings)
    }

    pub fn model_info(
        &self,
        provider: Provider,
        task: &str,
        timeout: Option<Duration>,
    ) -> Result<ModelInfo> {
        let registered = self.require_task(task, true)?;
        let timeout = validate_timeout(timeout, http::MODEL_INFO_TIMEOUT)?;
        let model = registered.resolve_model(provider)?;
        match provider {
            Provider::OpenRouter => openrouter::catalog::model_info(
                self.transport.as_ref(),
                &model,
                timeout,
                registered.privacy(),
            ),
            Provider::Vercel => {
                vercel::catalog::model_info(self.transport.as_ref(), &model, timeout)
            }
            Provider::Requesty => {
                requesty::catalog::model_info(self.transport.as_ref(), &model, timeout)
            }
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn list_models(
        &self,
        provider: Provider,
        kind: RequestKind,
        options: ListModelsOptions,
    ) -> Result<Vec<ModelInfo>> {
        let timeout = validate_timeout(options.timeout, http::LIST_MODELS_TIMEOUT)?;
        match provider {
            Provider::OpenRouter => openrouter::catalog::list_models(
                self.transport.as_ref(),
                kind,
                options.privacy,
                timeout,
            ),
            Provider::Vercel => vercel::catalog::list_models(
                self.transport.as_ref(),
                kind,
                options.privacy,
                timeout,
            ),
            Provider::Requesty => requesty::catalog::list_models(
                self.transport.as_ref(),
                kind,
                options.privacy,
                timeout,
            ),
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn complete(
        &self,
        settings: &Settings,
        task: &str,
        messages: &[Message],
        options: CompleteOptions,
    ) -> Result<Completion> {
        let registered = self.require_task(task, true)?;
        let timeout = validate_timeout(options.timeout, http::COMPLETE_TIMEOUT)?;
        let max_tokens = validate_positive_u64(options.max_output_tokens)?;
        let model = registered.resolve_model(settings.provider)?;
        require_privacy(settings.provider, registered.privacy())?;
        validate_messages(messages)?;
        let prepared = prepare_optional_schema(options.schema.as_ref())?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        let call = ProviderCall {
            api_key: key,
            model: &model,
            timeout,
            privacy: registered.privacy(),
        };
        match settings.provider {
            Provider::OpenRouter => openrouter::operations::complete(
                self.transport.as_ref(),
                &call,
                messages,
                prepared.as_ref(),
                options.reasoning_effort,
                max_tokens,
            ),
            Provider::Vercel => vercel::operations::complete(
                self.transport.as_ref(),
                &call,
                messages,
                prepared.as_ref(),
                options.reasoning_effort,
                max_tokens,
            ),
            Provider::Requesty => requesty::operations::complete(
                self.transport.as_ref(),
                &call,
                messages,
                prepared.as_ref(),
                options.reasoning_effort,
                max_tokens,
            ),
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn decide(
        &self,
        settings: &Settings,
        task: &str,
        state: &str,
        questions: &BTreeMap<String, String>,
        options: DecideOptions,
    ) -> Result<Decision> {
        require_operation(settings.provider, Operation::Decide)?;
        let registered = self.require_task(task, false)?;
        let timeout = validate_timeout(options.timeout, http::DECIDE_TIMEOUT)?;
        let model = registered.resolve_model(settings.provider)?;
        validate_decision_questions(questions)?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        let call = ProviderCall {
            api_key: key,
            model: &model,
            timeout,
            privacy: registered.privacy(),
        };
        openrouter::operations::decide(self.transport.as_ref(), &call, state, questions)
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn choose(
        &self,
        settings: &Settings,
        task: &str,
        state: &str,
        instructions: &str,
        options: &[ChoiceOption],
        call_options: ChooseOptions,
    ) -> Result<Choice> {
        require_operation(settings.provider, Operation::Choose)?;
        let registered = self.require_task(task, false)?;
        let timeout = validate_timeout(call_options.timeout, http::CHOOSE_TIMEOUT)?;
        let model = registered.resolve_model(settings.provider)?;
        validate_nonblank(instructions)?;
        validate_choice_options(options)?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        let call = ProviderCall {
            api_key: key,
            model: &model,
            timeout,
            privacy: registered.privacy(),
        };
        openrouter::operations::choose(self.transport.as_ref(), &call, state, instructions, options)
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn embed(
        &self,
        settings: &Settings,
        task: &str,
        texts: &[String],
        options: EmbedOptions,
    ) -> Result<Embeddings> {
        let registered = self.require_task(task, false)?;
        let model = registered.resolve_model(settings.provider)?;
        require_privacy(settings.provider, registered.privacy())?;
        let timeout = validate_timeout(options.timeout, http::EMBED_TIMEOUT)?;
        validate_nonempty_texts(texts)?;
        validate_embedding_dimensions(options.dimensions)?;
        if let Some(input_type) = options.input_type.as_deref() {
            validate_nonblank(input_type)?;
        }
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        let call = ProviderCall {
            api_key: key,
            model: &model,
            timeout,
            privacy: registered.privacy(),
        };
        match settings.provider {
            Provider::OpenRouter => openrouter::operations::embed(
                self.transport.as_ref(),
                &call,
                texts,
                options.dimensions,
                options.input_type.as_deref(),
            ),
            Provider::Vercel => vercel::operations::embed(
                self.transport.as_ref(),
                &call,
                texts,
                options.dimensions,
                options.input_type.as_deref(),
            ),
            Provider::Requesty => requesty::operations::embed(
                self.transport.as_ref(),
                &call,
                texts,
                options.dimensions,
                options.input_type.as_deref(),
            ),
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn rerank(
        &self,
        settings: &Settings,
        task: &str,
        query: &str,
        documents: &[String],
        options: RerankOptions,
    ) -> Result<Ranking> {
        require_operation(settings.provider, Operation::Rerank)?;
        let registered = self.require_task(task, false)?;
        let timeout = validate_timeout(options.timeout, http::RERANK_TIMEOUT)?;
        let model = registered.resolve_model(settings.provider)?;
        validate_nonblank(query)?;
        validate_nonempty_texts(documents)?;
        validate_positive_usize(options.top_n)?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        let call = ProviderCall {
            api_key: key,
            model: &model,
            timeout,
            privacy: registered.privacy(),
        };
        match settings.provider {
            Provider::OpenRouter => openrouter::operations::rerank(
                self.transport.as_ref(),
                &call,
                query,
                documents,
                options.top_n,
            ),
            Provider::Vercel => vercel::operations::rerank(
                self.transport.as_ref(),
                &call,
                query,
                documents,
                options.top_n,
            ),
            Provider::Requesty => Err(CamlockError::new(ErrorCode::InvalidRequest)),
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn submit_batch(
        &self,
        settings: &Settings,
        task: &str,
        requests: &[BatchRequest],
        options: SubmitBatchOptions,
    ) -> Result<BatchJob> {
        require_operation(settings.provider, Operation::SubmitBatch)?;
        let registered = self.require_task(task, true)?;
        let timeout = validate_timeout(options.timeout, http::SUBMIT_BATCH_TIMEOUT)?;
        let default_max_tokens = validate_positive_u64(options.max_output_tokens)?;
        let model = registered.resolve_model(settings.provider)?;
        openrouter::batch::validate_batch_privacy(registered.privacy())?;
        let items =
            validate_batch_requests(requests, options.reasoning_effort, default_max_tokens)?;
        let prepared = prepare_optional_schema(options.schema.as_ref())?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        let call = ProviderCall {
            api_key: key,
            model: &model,
            timeout,
            privacy: registered.privacy(),
        };
        openrouter::batch::submit_batch(self.transport.as_ref(), &call, &items, prepared.as_ref())
    }

    pub fn batch_status(
        &self,
        settings: &Settings,
        batch_id: &str,
        timeout: Option<Duration>,
    ) -> Result<BatchJob> {
        require_operation(settings.provider, Operation::BatchStatus)?;
        let (key, timeout) =
            self.batch_call_args(*settings, batch_id, timeout, http::BATCH_STATUS_TIMEOUT)?;
        openrouter::batch::batch_status(self.transport.as_ref(), &key, batch_id, timeout)
    }

    #[allow(clippy::needless_pass_by_value)]
    pub fn batch_results(
        &self,
        settings: &Settings,
        batch_id: &str,
        options: BatchResultsOptions,
    ) -> Result<BatchResultsPage> {
        require_operation(settings.provider, Operation::BatchResults)?;
        openrouter::batch::validate_batch_id(batch_id)?;
        let timeout = validate_timeout(options.timeout, http::BATCH_RESULTS_TIMEOUT)?;
        if let Some(cursor) = options.cursor.as_deref() {
            validate_nonblank(cursor)?;
        }
        validate_batch_limit(options.limit)?;
        let prepared = prepare_optional_schema(options.schema.as_ref())?;
        let selected = self.selected_key(*settings)?;
        let key = require_key(selected.as_deref())?;
        openrouter::batch::batch_results(
            self.transport.as_ref(),
            key,
            batch_id,
            prepared.as_ref(),
            timeout,
            options.cursor.as_deref(),
            options.limit,
        )
    }

    pub fn cancel_batch(
        &self,
        settings: &Settings,
        batch_id: &str,
        timeout: Option<Duration>,
    ) -> Result<BatchJob> {
        require_operation(settings.provider, Operation::CancelBatch)?;
        let (key, timeout) =
            self.batch_call_args(*settings, batch_id, timeout, http::CANCEL_BATCH_TIMEOUT)?;
        openrouter::batch::cancel_batch(self.transport.as_ref(), &key, batch_id, timeout)
    }

    pub fn delete_batch(
        &self,
        settings: &Settings,
        batch_id: &str,
        timeout: Option<Duration>,
    ) -> Result<()> {
        require_operation(settings.provider, Operation::DeleteBatch)?;
        let (key, timeout) =
            self.batch_call_args(*settings, batch_id, timeout, http::DELETE_BATCH_TIMEOUT)?;
        openrouter::batch::delete_batch(self.transport.as_ref(), &key, batch_id, timeout)
    }

    fn verify_key(&self, provider: Provider, api_key: &str) -> Result<()> {
        match provider {
            Provider::OpenRouter => {
                openrouter::operations::verify_key(self.transport.as_ref(), api_key)
            }
            Provider::Vercel => vercel::operations::verify_key(self.transport.as_ref(), api_key),
            Provider::Requesty => {
                requesty::operations::verify_key(self.transport.as_ref(), api_key)
            }
        }
    }

    fn batch_call_args(
        &self,
        settings: Settings,
        batch_id: &str,
        timeout: Option<Duration>,
        default_timeout: Duration,
    ) -> Result<(String, Duration)> {
        openrouter::batch::validate_batch_id(batch_id)?;
        let timeout = validate_timeout(timeout, default_timeout)?;
        let selected = self.selected_key(settings)?;
        let key = require_key(selected.as_deref())?;
        Ok((key.to_owned(), timeout))
    }

    fn require_task(&self, name: &str, allow_size: bool) -> Result<&Task> {
        if is_blank(name) {
            return Err(CamlockError::new(ErrorCode::InvalidTask));
        }
        let task = self
            .tasks
            .get(name)
            .ok_or_else(|| CamlockError::new(ErrorCode::UnknownTask))?;
        if !allow_size && matches!(task.model(), ModelPolicy::Level(_)) {
            return Err(CamlockError::new(ErrorCode::InvalidTask));
        }
        Ok(task)
    }

    fn require_store(&self) -> Result<&dyn KeyStore> {
        self.key_store
            .as_deref()
            .ok_or_else(|| CamlockError::new(ErrorCode::StoreUnavailable))
    }

    fn selected_key(&self, settings: Settings) -> Result<Option<String>> {
        if settings.credential_source == CredentialSource::Environment {
            let env_var = providers()
                .iter()
                .find(|info| info.provider == settings.provider)
                .ok_or_else(|| CamlockError::new(ErrorCode::InvalidSettings))?
                .env_var;
            return Ok((self.environment)(env_var));
        }
        let store = self.require_store()?;
        store
            .get_key(settings.provider)
            .map_err(|_| CamlockError::new(ErrorCode::StoreUnavailable))
    }
}

#[derive(Clone, Copy)]
enum Operation {
    KeyStatus,
    Decide,
    Choose,
    Rerank,
    SubmitBatch,
    BatchStatus,
    BatchResults,
    CancelBatch,
    DeleteBatch,
}

const fn require_operation(provider: Provider, operation: Operation) -> Result<()> {
    let supported = match provider {
        Provider::OpenRouter => true,
        Provider::Vercel => matches!(operation, Operation::KeyStatus | Operation::Rerank),
        Provider::Requesty => false,
    };
    if supported {
        Ok(())
    } else {
        Err(CamlockError::new(ErrorCode::InvalidRequest))
    }
}

const fn require_privacy(provider: Provider, privacy: Privacy) -> Result<()> {
    if matches!(provider, Provider::Requesty) && !matches!(privacy, Privacy::Standard) {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn default_env_lookup(name: &str) -> Option<String> {
    // Preserve present non-UTF-8 values as non-ASCII so key validation reports MalformedKey.
    std::env::var_os(name).map(|value| {
        value
            .into_string()
            .unwrap_or_else(|_| "\u{FFFD}".to_owned())
    })
}

const fn validate_timeout(
    timeout: Option<Duration>,
    default_timeout: Duration,
) -> Result<Duration> {
    let value = match timeout {
        Some(duration) => duration,
        None => default_timeout,
    };
    if value.is_zero() {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(value)
}

fn require_key(key: Option<&str>) -> Result<&str> {
    let Some(key) = key else {
        return Err(CamlockError::new(ErrorCode::MissingKey));
    };
    if is_blank(key) {
        return Err(CamlockError::new(ErrorCode::MissingKey));
    }
    if !key.bytes().all(|byte| (0x21..=0x7E).contains(&byte)) {
        return Err(CamlockError::new(ErrorCode::MalformedKey));
    }
    Ok(key)
}

const fn validate_positive_u64(value: Option<u64>) -> Result<Option<u64>> {
    if matches!(value, Some(0)) {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(value)
}

const fn validate_positive_usize(value: Option<usize>) -> Result<()> {
    if matches!(value, Some(0)) {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn validate_nonblank(value: &str) -> Result<()> {
    if is_blank(value) {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

const fn validate_messages(messages: &[Message]) -> Result<()> {
    if messages.is_empty() {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn is_valid_question_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn validate_decision_questions(questions: &BTreeMap<String, String>) -> Result<()> {
    if questions.is_empty()
        || questions
            .iter()
            .any(|(name, instructions)| !is_valid_question_key(name) || is_blank(instructions))
    {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn validate_choice_options(options: &[ChoiceOption]) -> Result<()> {
    if options.len() < 2 {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    let mut seen = HashSet::with_capacity(options.len());
    for option in options {
        validate_nonblank(&option.name)?;
        validate_nonblank(&option.description)?;
        if !seen.insert(option.name.as_str()) {
            return Err(CamlockError::new(ErrorCode::InvalidRequest));
        }
    }
    Ok(())
}

fn validate_nonempty_texts(texts: &[String]) -> Result<()> {
    if texts.is_empty() || texts.iter().any(String::is_empty) {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn validate_embedding_dimensions(dimensions: Option<u32>) -> Result<()> {
    if let Some(size) = dimensions
        && !(1..=65_536).contains(&size)
    {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn validate_batch_limit(limit: Option<u32>) -> Result<()> {
    if let Some(value) = limit
        && !(1..=1000).contains(&value)
    {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    Ok(())
}

fn validate_batch_requests(
    requests: &[BatchRequest],
    default_effort: Option<crate::contracts::ReasoningEffort>,
    default_max_tokens: Option<u64>,
) -> Result<Vec<BatchItem<'_>>> {
    if requests.is_empty() {
        return Err(CamlockError::new(ErrorCode::InvalidRequest));
    }
    let mut seen = HashSet::with_capacity(requests.len());
    let mut validated = Vec::with_capacity(requests.len());
    for item in requests {
        validate_nonblank(&item.id)?;
        if !seen.insert(item.id.as_str()) {
            return Err(CamlockError::new(ErrorCode::InvalidRequest));
        }
        validate_messages(&item.messages)?;
        let max_output_tokens =
            validate_positive_u64(item.max_output_tokens)?.or(default_max_tokens);
        let reasoning_effort = item.reasoning_effort.or(default_effort);
        validated.push(BatchItem {
            id: &item.id,
            messages: &item.messages,
            reasoning_effort,
            max_output_tokens,
        });
    }
    Ok(validated)
}

fn prepare_optional_schema(schema: Option<&Schema>) -> Result<Option<PreparedSchema>> {
    schema.map(prepare_schema).transpose()
}
