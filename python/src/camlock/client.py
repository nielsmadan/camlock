import os
import re
from collections.abc import Iterable, Mapping, Sequence
from sys import float_info
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, Protocol

import httpx

from . import _openrouter, _requesty, _vercel
from ._openai_compat import _BatchItem
from .contracts import (
    BatchJob,
    BatchRequest,
    BatchResultsPage,
    Choice,
    Completion,
    ConnectionStatus,
    CredentialSource,
    Decision,
    Embeddings,
    KeyStatus,
    KeyStore,
    Message,
    ModelInfo,
    ModelLevel,
    Privacy,
    Provider,
    Ranking,
    ReasoningEffort,
    RequestKind,
    Settings,
    Task,
    _enum_member,
    build_task_registry,
    providers,
)
from .errors import CamlockError, ErrorCode

if TYPE_CHECKING:
    from ._schema import PreparedSchema

_QUESTION_KEY = re.compile(r"[A-Za-z0-9_-]{1,64}")


class _ProviderAdapter(Protocol):
    SUPPORTED_OPERATIONS: frozenset[str]

    def verify_key(self, http_client: httpx.Client | None, api_key: str) -> None: ...

    def key_status(self, http_client: httpx.Client | None, api_key: str) -> KeyStatus: ...

    def model_info(
        self, http_client: httpx.Client | None, model: str, timeout: float, *, privacy: Privacy
    ) -> ModelInfo: ...

    def list_models(
        self, http_client: httpx.Client | None, kind: RequestKind, privacy: Privacy, timeout: float
    ) -> tuple[ModelInfo, ...]: ...

    def complete(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        model: str,
        messages: list[dict[str, str]],
        schema: "PreparedSchema | None",
        timeout: float,
        *,
        privacy: Privacy,
        reasoning_effort: ReasoningEffort | None = None,
        max_tokens: int | None = None,
    ) -> Completion: ...

    def decide(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        model: str,
        state: str,
        questions: dict[str, str],
        timeout: float,
        *,
        privacy: Privacy,
    ) -> Decision: ...

    def choose(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        model: str,
        state: str,
        instructions: str,
        options: dict[str, str],
        timeout: float,
        *,
        privacy: Privacy,
    ) -> Choice: ...

    def embed(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        model: str,
        texts: list[str],
        timeout: float,
        *,
        privacy: Privacy,
        dimensions: int | None,
        input_type: str | None,
    ) -> Embeddings: ...

    def rerank(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        model: str,
        query: str,
        documents: list[str],
        timeout: float,
        *,
        privacy: Privacy,
        top_n: int | None,
    ) -> Ranking: ...

    def validate_batch_privacy(self, privacy: Privacy) -> None: ...

    def submit_batch(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        model: str,
        items: list[_BatchItem],
        schema: "PreparedSchema | None",
        timeout: float,
        *,
        privacy: Privacy,
    ) -> BatchJob: ...

    def batch_status(
        self, http_client: httpx.Client | None, api_key: str, batch_id: str, timeout: float
    ) -> BatchJob: ...

    def batch_results(
        self,
        http_client: httpx.Client | None,
        api_key: str,
        batch_id: str,
        schema: "PreparedSchema | None",
        timeout: float,
        *,
        cursor: str | None = None,
        limit: int | None = None,
    ) -> BatchResultsPage: ...

    def cancel_batch(
        self, http_client: httpx.Client | None, api_key: str, batch_id: str, timeout: float
    ) -> BatchJob: ...

    def delete_batch(
        self, http_client: httpx.Client | None, api_key: str, batch_id: str, timeout: float
    ) -> None: ...


_ADAPTERS: Mapping[Provider, _ProviderAdapter] = MappingProxyType(
    {
        Provider.OPENROUTER: _openrouter,
        Provider.VERCEL: _vercel,
        Provider.REQUESTY: _requesty,
    }
)
_ENV_VARS = MappingProxyType({info.provider: info.env_var for info in providers()})


def _require_operation(provider: Provider, operation: str) -> None:
    if operation not in _ADAPTERS[provider].SUPPORTED_OPERATIONS:
        raise CamlockError(ErrorCode.INVALID_REQUEST)


def _require_request_privacy(provider: Provider, privacy: Privacy) -> None:
    if provider is Provider.REQUESTY and privacy is not Privacy.STANDARD:
        raise CamlockError(ErrorCode.INVALID_REQUEST)


def _validate_settings(settings: object) -> None:
    if not isinstance(settings, Settings):
        raise CamlockError(ErrorCode.INVALID_SETTINGS)


def _validate_provider(provider: object) -> None:
    if not isinstance(provider, Provider):
        raise CamlockError(ErrorCode.INVALID_REQUEST)


def _request_kind(value: object) -> RequestKind:
    return _enum_member(RequestKind, value, ErrorCode.INVALID_REQUEST)


def _validate_timeout(timeout: object) -> None:
    if (
        isinstance(timeout, bool)
        or not isinstance(timeout, (int, float))
        or not 0 < timeout <= float_info.max
    ):
        raise CamlockError(ErrorCode.INVALID_REQUEST)


def _require_key(key: str | None) -> str:
    if key is None or (isinstance(key, str) and not key.strip()):
        raise CamlockError(ErrorCode.MISSING_KEY)
    if not isinstance(key, str) or not key.isascii() or not key.isprintable() or " " in key:
        raise CamlockError(ErrorCode.MALFORMED_KEY)
    return key


def _reasoning_effort(value: object) -> ReasoningEffort | None:
    if value is None:
        return None
    if isinstance(value, str):
        try:
            return ReasoningEffort(str.__str__(value))
        except ValueError:
            pass
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def _positive_int(value: object) -> int | None:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int) or value < 1:
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return int(value)


def _message_payload(messages: Sequence[Message]) -> list[dict[str, str]]:
    if not isinstance(messages, Sequence) or not messages:
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    snapshot = tuple(messages)
    if any(
        not isinstance(message, Message)
        or message.role not in ("system", "user", "assistant")
        or not isinstance(message.content, str)
        for message in snapshot
    ):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return [{"role": message.role, "content": message.content} for message in snapshot]


def _decision_questions(questions: Mapping[str, str]) -> dict[str, str]:
    if not isinstance(questions, Mapping):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    snapshot = dict(questions)
    if not snapshot or any(
        not isinstance(name, str)
        or _QUESTION_KEY.fullmatch(name) is None
        or not isinstance(instructions, str)
        or not str.strip(instructions)
        for name, instructions in snapshot.items()
    ):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return snapshot


def _nonblank(value: object) -> str:
    if not isinstance(value, str) or not str.strip(value):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return value


def _choice_options(options: Mapping[str, str]) -> dict[str, str]:
    if not isinstance(options, Mapping):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    snapshot = dict(options)
    if len(snapshot) < 2:
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    for name, description in snapshot.items():
        _nonblank(name)
        _nonblank(description)
    return snapshot


def _text_snapshot(texts: Sequence[str]) -> list[str]:
    if not isinstance(texts, Sequence) or isinstance(texts, (str, bytes, bytearray)):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    snapshot = list(texts)
    if not snapshot or any(not isinstance(text, str) or not text for text in snapshot):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return snapshot


def _embedding_dimensions(dimensions: int | None) -> int | None:
    if dimensions is None:
        return None
    if (
        isinstance(dimensions, bool)
        or not isinstance(dimensions, int)
        or not 1 <= dimensions <= 65536
    ):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return int(dimensions)


def _batch_id(batch_id: object) -> str:
    if not isinstance(batch_id, str):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    raw = str.__str__(batch_id)
    if not str.strip(raw) or "/" in raw or raw in (".", ".."):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return raw


def _batch_limit(value: object) -> int | None:
    if value is None:
        return None
    if isinstance(value, bool) or not isinstance(value, int) or not 1 <= value <= 1000:
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    return int(value)


def _batch_cursor(value: object) -> str | None:
    return None if value is None else str.__str__(_nonblank(value))


def _batch_requests(
    requests: Sequence[BatchRequest],
    default_effort: ReasoningEffort | None,
    default_max_tokens: int | None,
) -> list[_BatchItem]:
    if (
        not isinstance(requests, Sequence)
        or isinstance(requests, (str, bytes, bytearray))
        or not requests
    ):
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    snapshot = tuple(requests)
    validated = []
    seen: set[str] = set()
    for item in snapshot:
        if not isinstance(item, BatchRequest):
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        item_id = str.__str__(_nonblank(item.id))
        if item_id in seen:
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        seen.add(item_id)
        validated.append(
            _BatchItem(
                item_id,
                _message_payload(item.messages),
                _reasoning_effort(item.reasoning_effort) or default_effort,
                _positive_int(item.max_output_tokens) or default_max_tokens,
            )
        )
    return validated


def _prepare_schema(schema: Mapping[str, Any] | None) -> "PreparedSchema | None":
    if schema is None:
        return None
    from ._schema import prepare_schema

    return prepare_schema(schema)


class Client:
    def __init__(
        self,
        tasks: Iterable[Task] = (),
        *,
        key_store: KeyStore | None = None,
        environ: Mapping[str, str] | None = None,
        http_client: httpx.Client | None = None,
    ) -> None:
        self._tasks = build_task_registry(tasks)
        self._key_store = key_store
        self._environ = os.environ if environ is None else environ
        self._http_client = http_client

    @property
    def can_save_keys(self) -> bool:
        return self._key_store is not None

    def status(self, settings: Settings | None) -> ConnectionStatus:
        if settings is None:
            return ConnectionStatus(None, False)
        _validate_settings(settings)
        key = self._selected_key(settings)
        return ConnectionStatus(settings, isinstance(key, str) and bool(key.strip()))

    def test_connection(self, settings: Settings, *, api_key: str | None = None) -> None:
        _validate_settings(settings)
        if api_key is not None and settings.credential_source is not CredentialSource.APP_KEY:
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        key = _require_key(self._selected_key(settings) if api_key is None else api_key)
        _ADAPTERS[settings.provider].verify_key(self._http_client, key)

    def key_status(self, settings: Settings) -> KeyStatus:
        _validate_settings(settings)
        _require_operation(settings.provider, "key_status")
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].key_status(self._http_client, key)

    def model_info(self, provider: Provider, task: str, *, timeout: float = 10.0) -> ModelInfo:
        _validate_provider(provider)
        registered = self._require_task(task)
        _validate_timeout(timeout)
        model = registered.resolve_model(provider)
        return _ADAPTERS[provider].model_info(
            self._http_client, model, timeout, privacy=registered.privacy
        )

    def list_models(
        self,
        provider: Provider,
        kind: RequestKind | str,
        *,
        privacy: Privacy | str = Privacy.STANDARD,
        timeout: float = 30.0,
    ) -> tuple[ModelInfo, ...]:
        _validate_provider(provider)
        request_kind = _request_kind(kind)
        level = _enum_member(Privacy, privacy, ErrorCode.INVALID_REQUEST)
        _validate_timeout(timeout)
        return _ADAPTERS[provider].list_models(self._http_client, request_kind, level, timeout)

    def configure(self, settings: Settings, *, api_key: str | None = None) -> Settings:
        _validate_settings(settings)
        if settings.credential_source is CredentialSource.ENVIRONMENT:
            self.test_connection(settings, api_key=api_key)
            return settings

        store = self._require_store()
        key = _require_key(api_key)
        _ADAPTERS[settings.provider].verify_key(self._http_client, key)
        try:
            store.set_key(settings.provider, key)
        except Exception:  # noqa: BLE001, S110
            pass
        else:
            return settings
        raise CamlockError(ErrorCode.STORE_UNAVAILABLE)

    def complete(
        self,
        settings: Settings,
        task: str,
        messages: Sequence[Message],
        *,
        schema: Mapping[str, Any] | None = None,
        timeout: float = 60.0,
        reasoning_effort: ReasoningEffort | str | None = None,
        max_output_tokens: int | None = None,
    ) -> Completion:
        _validate_settings(settings)
        registered = self._require_task(task)
        _validate_timeout(timeout)
        effort = _reasoning_effort(reasoning_effort)
        max_tokens = _positive_int(max_output_tokens)

        model = registered.resolve_model(settings.provider)
        _require_request_privacy(settings.provider, registered.privacy)
        payload = _message_payload(messages)
        prepared = _prepare_schema(schema)
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].complete(
            self._http_client,
            key,
            model,
            payload,
            prepared,
            timeout,
            privacy=registered.privacy,
            reasoning_effort=effort,
            max_tokens=max_tokens,
        )

    def decide(
        self,
        settings: Settings,
        task: str,
        *,
        state: str,
        questions: Mapping[str, str],
        timeout: float = 10.0,
    ) -> Decision:
        _validate_settings(settings)
        _require_operation(settings.provider, "decide")
        registered = self._require_task(task, allow_size=False)
        model = registered.resolve_model(settings.provider)
        _validate_timeout(timeout)
        if not isinstance(state, str):
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        question_snapshot = _decision_questions(questions)
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].decide(
            self._http_client,
            key,
            model,
            state,
            question_snapshot,
            timeout,
            privacy=registered.privacy,
        )

    def choose(
        self,
        settings: Settings,
        task: str,
        *,
        state: str,
        instructions: str,
        options: Mapping[str, str],
        timeout: float = 10.0,
    ) -> Choice:
        _validate_settings(settings)
        _require_operation(settings.provider, "choose")
        registered = self._require_task(task, allow_size=False)
        model = registered.resolve_model(settings.provider)
        _validate_timeout(timeout)
        if not isinstance(state, str):
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        _nonblank(instructions)
        option_snapshot = _choice_options(options)
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].choose(
            self._http_client,
            key,
            model,
            state,
            instructions,
            option_snapshot,
            timeout,
            privacy=registered.privacy,
        )

    def embed(
        self,
        settings: Settings,
        task: str,
        texts: Sequence[str],
        *,
        dimensions: int | None = None,
        input_type: str | None = None,
        timeout: float = 60.0,
    ) -> Embeddings:
        _validate_settings(settings)
        registered = self._require_task(task, allow_size=False)
        model = registered.resolve_model(settings.provider)
        _require_request_privacy(settings.provider, registered.privacy)
        _validate_timeout(timeout)
        text_snapshot = _text_snapshot(texts)
        size = _embedding_dimensions(dimensions)
        if input_type is not None:
            _nonblank(input_type)
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].embed(
            self._http_client,
            key,
            model,
            text_snapshot,
            timeout,
            privacy=registered.privacy,
            dimensions=size,
            input_type=input_type,
        )

    def rerank(
        self,
        settings: Settings,
        task: str,
        *,
        query: str,
        documents: Sequence[str],
        top_n: int | None = None,
        timeout: float = 30.0,
    ) -> Ranking:
        _validate_settings(settings)
        _require_operation(settings.provider, "rerank")
        registered = self._require_task(task, allow_size=False)
        model = registered.resolve_model(settings.provider)
        _validate_timeout(timeout)
        _nonblank(query)
        document_snapshot = _text_snapshot(documents)
        limit = _positive_int(top_n)
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].rerank(
            self._http_client,
            key,
            model,
            query,
            document_snapshot,
            timeout,
            privacy=registered.privacy,
            top_n=limit,
        )

    def submit_batch(
        self,
        settings: Settings,
        task: str,
        requests: Sequence[BatchRequest],
        *,
        schema: Mapping[str, Any] | None = None,
        reasoning_effort: ReasoningEffort | str | None = None,
        max_output_tokens: int | None = None,
        timeout: float = 60.0,
    ) -> BatchJob:
        _validate_settings(settings)
        _require_operation(settings.provider, "submit_batch")
        registered = self._require_task(task)
        _validate_timeout(timeout)
        effort = _reasoning_effort(reasoning_effort)
        max_tokens = _positive_int(max_output_tokens)
        model = registered.resolve_model(settings.provider)
        adapter = _ADAPTERS[settings.provider]
        adapter.validate_batch_privacy(registered.privacy)
        items = _batch_requests(requests, effort, max_tokens)
        prepared = _prepare_schema(schema)
        key = _require_key(self._selected_key(settings))
        return adapter.submit_batch(
            self._http_client,
            key,
            model,
            items,
            prepared,
            timeout,
            privacy=registered.privacy,
        )

    def _batch_call_args(
        self, settings: Settings, batch_id: str, timeout: float
    ) -> tuple[str, str]:
        _validate_settings(settings)
        validated_id = _batch_id(batch_id)
        _validate_timeout(timeout)
        key = _require_key(self._selected_key(settings))
        return key, validated_id

    def batch_status(self, settings: Settings, batch_id: str, *, timeout: float = 10.0) -> BatchJob:
        _validate_settings(settings)
        _require_operation(settings.provider, "batch_status")
        key, validated_id = self._batch_call_args(settings, batch_id, timeout)
        return _ADAPTERS[settings.provider].batch_status(
            self._http_client, key, validated_id, timeout
        )

    def batch_results(
        self,
        settings: Settings,
        batch_id: str,
        *,
        schema: Mapping[str, Any] | None = None,
        cursor: str | None = None,
        limit: int | None = None,
        timeout: float = 60.0,
    ) -> BatchResultsPage:
        _validate_settings(settings)
        _require_operation(settings.provider, "batch_results")
        validated_id = _batch_id(batch_id)
        _validate_timeout(timeout)
        validated_cursor = _batch_cursor(cursor)
        validated_limit = _batch_limit(limit)
        prepared = _prepare_schema(schema)
        key = _require_key(self._selected_key(settings))
        return _ADAPTERS[settings.provider].batch_results(
            self._http_client,
            key,
            validated_id,
            prepared,
            timeout,
            cursor=validated_cursor,
            limit=validated_limit,
        )

    def cancel_batch(self, settings: Settings, batch_id: str, *, timeout: float = 10.0) -> BatchJob:
        _validate_settings(settings)
        _require_operation(settings.provider, "cancel_batch")
        key, validated_id = self._batch_call_args(settings, batch_id, timeout)
        return _ADAPTERS[settings.provider].cancel_batch(
            self._http_client, key, validated_id, timeout
        )

    def delete_batch(self, settings: Settings, batch_id: str, *, timeout: float = 10.0) -> None:
        _validate_settings(settings)
        _require_operation(settings.provider, "delete_batch")
        key, validated_id = self._batch_call_args(settings, batch_id, timeout)
        _ADAPTERS[settings.provider].delete_batch(self._http_client, key, validated_id, timeout)

    def _require_task(self, name: str, *, allow_size: bool = True) -> Task:
        if not isinstance(name, str) or not name.strip():
            raise CamlockError(ErrorCode.INVALID_TASK)
        task = self._tasks.get(name)
        if task is None:
            raise CamlockError(ErrorCode.UNKNOWN_TASK)
        if not allow_size and isinstance(task.model, ModelLevel):
            raise CamlockError(ErrorCode.INVALID_TASK)
        return task

    def _require_store(self) -> KeyStore:
        if self._key_store is None:
            raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
        return self._key_store

    def _selected_key(self, settings: Settings) -> str | None:
        if settings.credential_source is CredentialSource.ENVIRONMENT:
            return self._environ.get(_ENV_VARS[settings.provider])

        store = self._require_store()
        try:
            key = store.get_key(settings.provider)
        except Exception:  # noqa: BLE001, S110
            pass
        else:
            if key is None or isinstance(key, str):
                return key
        raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
