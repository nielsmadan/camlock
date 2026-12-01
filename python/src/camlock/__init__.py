from ._json import REJECTS_DUPLICATE_JSON_KEYS
from .cli import configure_cli
from .client import Client
from .contracts import (
    Choice,
    Completion,
    ConnectionStatus,
    CredentialSource,
    Decision,
    Embeddings,
    KeyStore,
    Message,
    ModelLevel,
    Provider,
    ProviderInfo,
    RankedDocument,
    Ranking,
    ReasoningEffort,
    Settings,
    Task,
    Usage,
    providers,
)
from .errors import CamlockError, ErrorCode
from .keyring_store import KeyringStore

__all__ = [
    "REJECTS_DUPLICATE_JSON_KEYS",
    "CamlockError",
    "Choice",
    "Client",
    "Completion",
    "ConnectionStatus",
    "CredentialSource",
    "Decision",
    "Embeddings",
    "ErrorCode",
    "KeyStore",
    "KeyringStore",
    "Message",
    "ModelLevel",
    "Provider",
    "ProviderInfo",
    "RankedDocument",
    "Ranking",
    "ReasoningEffort",
    "Settings",
    "Task",
    "Usage",
    "configure_cli",
    "providers",
]
