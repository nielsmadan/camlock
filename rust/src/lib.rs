#[cfg(feature = "cli")]
mod cli;
mod client;
mod contracts;
mod error;
mod internal;
#[cfg(feature = "keyring")]
mod keyring_store;
mod store;
mod transport;

#[cfg(feature = "cli")]
pub use cli::{CliPromptError, configure_cli, configure_cli_with};
pub use client::{Client, ClientOptions, EnvLookup};

pub use contracts::{
    AccountCreditsStatus, BatchCounts, BatchJob, BatchRequest, BatchResult, BatchResultsOptions,
    BatchResultsPage, BatchStatus, Choice, ChoiceOption, ChooseOptions, CompleteOptions,
    Completion, ConnectionStatus, CredentialSource, DecideOptions, Decision, EmbedOptions,
    Embeddings, KeyLimitStatus, KeyStatus, ListModelsOptions, Message, MessageRole, ModelInfo,
    ModelLevel, ModelPolicy, ModelPricing, OptionProbability, Privacy, Provider, ProviderInfo,
    RankedDocument, Ranking, ReasoningEffort, RequestKind, RerankOptions, Schema, Settings,
    SubmitBatchOptions, Task, Usage, providers,
};
pub use error::{CamlockError, ErrorCode, REJECTS_DUPLICATE_JSON_KEYS, Result};
#[cfg(feature = "keyring")]
pub use keyring_store::KeyringStore;
pub use store::{InMemoryKeyStore, KeyStore, KeyStoreError};
#[cfg(feature = "ureq")]
pub use transport::UreqTransport;
pub use transport::{
    HttpBody, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportError,
};
