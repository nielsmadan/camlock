import os
import re
from collections.abc import Iterable, Mapping, Sequence
from sys import float_info
from typing import Any

import httpx

from . import _openrouter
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
    Ranking,
    ReasoningEffort,
    Settings,
    Task,
    build_task_registry,
    providers,
)
from .errors import CamlockError, ErrorCode

_QUESTION_KEY = re.compile(r"[A-Za-z0-9_-]{1,64}")


def _validate_settings(settings: object) -> None:
    if not isinstance(settings, Settings):
        raise CamlockError(ErrorCode.INVALID_SETTINGS)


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
        _openrouter.verify_key(self._http_client, key)

    def configure(self, settings: Settings, *, api_key: str | None = None) -> Settings:
        _validate_settings(settings)
        if settings.credential_source is CredentialSource.ENVIRONMENT:
            self.test_connection(settings, api_key=api_key)
            return settings

        store = self._require_store()
        key = _require_key(api_key)
        _openrouter.verify_key(self._http_client, key)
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
        payload = _message_payload(messages)
        prepared = None
        if schema is not None:
            from ._schema import prepare_schema

            prepared = prepare_schema(schema)
        key = _require_key(self._selected_key(settings))
        return _openrouter.complete(
            self._http_client,
            key,
            model,
            payload,
            prepared,
            timeout,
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
        model = self._require_model(settings, task)
        _validate_timeout(timeout)
        if not isinstance(state, str):
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        question_snapshot = _decision_questions(questions)
        key = _require_key(self._selected_key(settings))
        return _openrouter.decide(self._http_client, key, model, state, question_snapshot, timeout)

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
        model = self._require_model(settings, task)
        _validate_timeout(timeout)
        if not isinstance(state, str):
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        _nonblank(instructions)
        option_snapshot = _choice_options(options)
        key = _require_key(self._selected_key(settings))
        return _openrouter.choose(
            self._http_client, key, model, state, instructions, option_snapshot, timeout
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
        model = self._require_model(settings, task)
        _validate_timeout(timeout)
        text_snapshot = _text_snapshot(texts)
        size = _embedding_dimensions(dimensions)
        if input_type is not None:
            _nonblank(input_type)
        key = _require_key(self._selected_key(settings))
        return _openrouter.embed(
            self._http_client,
            key,
            model,
            text_snapshot,
            timeout,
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
        model = self._require_model(settings, task)
        _validate_timeout(timeout)
        _nonblank(query)
        document_snapshot = _text_snapshot(documents)
        limit = _positive_int(top_n)
        key = _require_key(self._selected_key(settings))
        return _openrouter.rerank(
            self._http_client, key, model, query, document_snapshot, timeout, top_n=limit
        )

    def _require_model(self, settings: Settings, name: str) -> str:
        task = self._require_task(name)
        if isinstance(task.model, ModelLevel):
            raise CamlockError(ErrorCode.INVALID_TASK)
        return task.resolve_model(settings.provider)

    def _require_task(self, name: str) -> Task:
        if not isinstance(name, str) or not name.strip():
            raise CamlockError(ErrorCode.INVALID_TASK)
        task = self._tasks.get(name)
        if task is None:
            raise CamlockError(ErrorCode.UNKNOWN_TASK)
        return task

    def _require_store(self) -> KeyStore:
        if self._key_store is None:
            raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
        return self._key_store

    def _selected_key(self, settings: Settings) -> str | None:
        if settings.credential_source is CredentialSource.ENVIRONMENT:
            return self._environ.get(providers()[0].env_var)

        store = self._require_store()
        try:
            key = store.get_key(settings.provider)
        except Exception:  # noqa: BLE001, S110
            pass
        else:
            if key is None or isinstance(key, str):
                return key
        raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
