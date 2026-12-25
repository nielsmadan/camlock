from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from decimal import Decimal
from enum import Enum, StrEnum
from types import MappingProxyType
from typing import Any, Literal, Protocol, Self, TypeAlias, TypeVar

from .errors import CamlockError, ErrorCode


class Provider(StrEnum):
    OPENROUTER = "openrouter"
    VERCEL = "vercel"
    REQUESTY = "requesty"


class CredentialSource(StrEnum):
    APP_KEY = "app_key"
    ENVIRONMENT = "environment"


@dataclass(frozen=True, slots=True)
class Settings:
    provider: Provider
    credential_source: CredentialSource

    def __post_init__(self) -> None:
        if not isinstance(self.provider, Provider) or not isinstance(
            self.credential_source, CredentialSource
        ):
            raise CamlockError(ErrorCode.INVALID_SETTINGS)

    @classmethod
    def from_mapping(cls, values: Mapping[str, object]) -> Self:
        if not isinstance(values, Mapping) or values.keys() != {"provider", "credential_source"}:
            raise CamlockError(ErrorCode.INVALID_SETTINGS)
        provider = values.get("provider")
        source = values.get("credential_source")
        if not isinstance(provider, str) or not isinstance(source, str):
            raise CamlockError(ErrorCode.INVALID_SETTINGS)
        try:
            selected_provider = Provider(provider)
            selected_source = CredentialSource(source)
        except ValueError:
            pass
        else:
            return cls(selected_provider, selected_source)
        raise CamlockError(ErrorCode.INVALID_SETTINGS)

    def to_mapping(self) -> dict[str, str]:
        return {"provider": self.provider.value, "credential_source": self.credential_source.value}


@dataclass(frozen=True, slots=True)
class ProviderInfo:
    provider: Provider
    label: str
    api_key_url: str
    env_var: str
    instructions: str


_PROVIDERS = (
    ProviderInfo(
        provider=Provider.OPENROUTER,
        label="OpenRouter",
        api_key_url="https://openrouter.ai/settings/keys",
        env_var="OPENROUTER_API_KEY",
        instructions="Create a regular API key on your OpenRouter API Keys page.",
    ),
    ProviderInfo(
        provider=Provider.VERCEL,
        label="Vercel AI Gateway",
        api_key_url="https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys",
        env_var="AI_GATEWAY_API_KEY",
        instructions="Create an API key on your Vercel AI Gateway API Keys page.",
    ),
    ProviderInfo(
        provider=Provider.REQUESTY,
        label="Requesty",
        api_key_url="https://app.requesty.ai/api-keys",
        env_var="REQUESTY_API_KEY",
        instructions="Create an inference API key on your Requesty API Keys page.",
    ),
)


def providers() -> tuple[ProviderInfo, ...]:
    return _PROVIDERS


class ModelLevel(StrEnum):
    SMALL = "small"
    STANDARD = "standard"
    LARGE = "large"


_MODEL_LEVEL_NAMES = frozenset(level.value for level in ModelLevel)
_DEFAULT_MODELS = MappingProxyType(
    {
        (Provider.OPENROUTER, ModelLevel.SMALL): "openai/gpt-5.6-luna",
        (Provider.OPENROUTER, ModelLevel.STANDARD): "openai/gpt-5.6-terra",
        (Provider.OPENROUTER, ModelLevel.LARGE): "openai/gpt-5.6-sol",
        (Provider.VERCEL, ModelLevel.SMALL): "openai/gpt-5.6-luna",
        (Provider.VERCEL, ModelLevel.STANDARD): "openai/gpt-5.6-terra",
        (Provider.VERCEL, ModelLevel.LARGE): "openai/gpt-5.6-sol",
        (Provider.REQUESTY, ModelLevel.SMALL): "openai/gpt-5.6-luna",
        (Provider.REQUESTY, ModelLevel.STANDARD): "openai/gpt-5.6-terra",
        (Provider.REQUESTY, ModelLevel.LARGE): "openai/gpt-5.6-sol",
    }
)


class Privacy(StrEnum):
    STANDARD = "standard"
    NO_TRAINING = "no_training"
    ZDR = "zdr"


_E = TypeVar("_E", bound=StrEnum)


def _enum_member(enum_type: type[_E], value: object, error: ErrorCode) -> _E:
    if isinstance(value, str) and (isinstance(value, enum_type) or not isinstance(value, Enum)):
        try:
            return enum_type(str.__str__(value))
        except ValueError:
            pass
    raise CamlockError(error)


@dataclass(frozen=True, slots=True)
class Task:
    name: str
    model: ModelLevel | Mapping[Provider, str]
    privacy: Privacy = Privacy.STANDARD

    def __post_init__(self) -> None:
        if not isinstance(self.name, str) or not str.strip(self.name):
            raise CamlockError(ErrorCode.INVALID_TASK)
        object.__setattr__(self, "name", str.__str__(self.name))
        object.__setattr__(
            self, "privacy", _enum_member(Privacy, self.privacy, ErrorCode.INVALID_TASK)
        )
        if isinstance(self.model, ModelLevel):
            return
        if not isinstance(self.model, Mapping):
            raise CamlockError(ErrorCode.INVALID_TASK)
        models = dict(self.model)
        if not models or any(
            not isinstance(provider, Provider)
            or not isinstance(model_id, str)
            or str.__str__(model_id) in _MODEL_LEVEL_NAMES
            or not str.strip(model_id)
            for provider, model_id in models.items()
        ):
            raise CamlockError(ErrorCode.INVALID_TASK)
        object.__setattr__(
            self,
            "model",
            MappingProxyType(
                {provider: str.__str__(model_id) for provider, model_id in models.items()}
            ),
        )

    def __hash__(self) -> int:
        model = self.model if isinstance(self.model, ModelLevel) else frozenset(self.model.items())
        return hash((self.name, model, self.privacy))

    def resolve_model(self, provider: Provider) -> str:
        if not isinstance(provider, Provider):
            raise CamlockError(ErrorCode.INVALID_TASK)
        if isinstance(self.model, ModelLevel):
            model_id = _DEFAULT_MODELS.get((provider, self.model))
        else:
            model_id = self.model.get(provider)
        if model_id is None:
            raise CamlockError(ErrorCode.INVALID_TASK)
        return model_id


def build_task_registry(tasks: Iterable[Task]) -> dict[str, Task]:
    registry: dict[str, Task] = {}
    for task in tasks:
        if not isinstance(task, Task) or task.name in registry:
            raise CamlockError(ErrorCode.INVALID_TASK)
        registry[task.name] = task
    return registry


class ReasoningEffort(StrEnum):
    NONE = "none"
    MINIMAL = "minimal"
    LOW = "low"
    MEDIUM = "medium"
    HIGH = "high"
    XHIGH = "xhigh"
    MAX = "max"


class RequestKind(StrEnum):
    COMPLETION = "completion"
    DECISION = "decision"
    EMBEDDING = "embedding"
    RERANK = "rerank"


@dataclass(frozen=True, slots=True)
class Message:
    role: Literal["system", "user", "assistant"]
    content: str


@dataclass(frozen=True, slots=True)
class Usage:
    prompt_tokens: int | None
    completion_tokens: int | None
    reasoning_tokens: int | None
    cost: float | None


@dataclass(frozen=True, slots=True)
class Completion:
    provider: Provider
    model: str
    text: str
    parsed: dict[str, Any] | None
    usage: Usage | None = None


@dataclass(frozen=True, slots=True)
class Decision:
    provider: Provider
    model: str
    answers: Mapping[str, float]
    usage: Usage | None = None


@dataclass(frozen=True, slots=True)
class Choice:
    provider: Provider
    model: str
    winner: str
    probabilities: Mapping[str, float]
    usage: Usage | None = None


@dataclass(frozen=True, slots=True)
class Embeddings:
    provider: Provider
    model: str
    vectors: tuple[tuple[float, ...], ...]
    dimensions: int
    usage: Usage | None = None


@dataclass(frozen=True, slots=True)
class RankedDocument:
    index: int
    relevance_score: float


@dataclass(frozen=True, slots=True)
class Ranking:
    provider: Provider
    model: str
    results: tuple[RankedDocument, ...]
    usage: Usage | None = None


class BatchStatus(StrEnum):
    PENDING = "pending"
    IN_PROGRESS = "in_progress"
    CANCELLING = "cancelling"
    COMPLETED = "completed"
    FAILED = "failed"
    EXPIRED = "expired"
    CANCELLED = "cancelled"

    @property
    def is_terminal(self) -> bool:
        return self in (
            BatchStatus.COMPLETED,
            BatchStatus.FAILED,
            BatchStatus.EXPIRED,
            BatchStatus.CANCELLED,
        )


@dataclass(frozen=True, slots=True)
class BatchRequest:
    id: str
    messages: Sequence[Message]
    reasoning_effort: ReasoningEffort | str | None = None
    max_output_tokens: int | None = None


@dataclass(frozen=True, slots=True)
class BatchCounts:
    total: int
    completed: int
    failed: int


@dataclass(frozen=True, slots=True)
class BatchJob:
    provider: Provider
    id: str
    status: BatchStatus
    model: str | None
    counts: BatchCounts | None
    created_at: int | None
    expires_at: int | None
    finalized_at: int | None
    usage: Usage | None = None


@dataclass(frozen=True, slots=True)
class BatchResult:
    id: str
    completion: Completion | None
    error: ErrorCode | None
    status_code: int | None = None


@dataclass(frozen=True, slots=True)
class BatchResultsPage:
    provider: Provider
    batch_id: str
    results: tuple[BatchResult, ...]
    has_more: bool
    next_cursor: str | None


@dataclass(frozen=True, slots=True)
class ConnectionStatus:
    settings: Settings | None
    key_available: bool


@dataclass(frozen=True, slots=True)
class KeyLimitStatus:
    provider: Provider
    limit: float | None
    remaining: float | None
    limit_reset: str | None
    usage: float | None
    expires_at: str | None
    kind: Literal["key_limit"] = "key_limit"


@dataclass(frozen=True, slots=True)
class AccountCreditsStatus:
    provider: Provider
    balance: float | None
    total_used: float | None
    kind: Literal["account_credits"] = "account_credits"


KeyStatus: TypeAlias = KeyLimitStatus | AccountCreditsStatus


@dataclass(frozen=True, slots=True)
class ModelPricing:
    prompt: Decimal | None
    completion: Decimal | None
    request: Decimal | None
    input_cache_read: Decimal | None
    input_cache_write: Decimal | None


@dataclass(frozen=True, slots=True)
class ModelInfo:
    provider: Provider
    model: str
    name: str | None
    context_length: int | None
    pricing: ModelPricing
    request_kinds: frozenset[RequestKind]
    structured_output: bool
    zdr_available: bool


class KeyStore(Protocol):
    def get_key(self, provider: Provider) -> str | None: ...

    def set_key(self, provider: Provider, key: str) -> None: ...
