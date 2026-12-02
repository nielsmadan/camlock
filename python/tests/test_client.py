import json
import socket
import subprocess
import traceback
from collections.abc import Callable, Iterator, Sequence
from decimal import Decimal
from enum import StrEnum
from pathlib import Path
from typing import Any, cast

import httpx
import pytest

from camlock import (
    CamlockError,
    Choice,
    Client,
    Completion,
    ConnectionStatus,
    CredentialSource,
    Decision,
    Embeddings,
    ErrorCode,
    KeyStatus,
    Message,
    ModelInfo,
    ModelLevel,
    ModelPricing,
    Privacy,
    Provider,
    RankedDocument,
    Ranking,
    ReasoningEffort,
    RequestKind,
    Settings,
    Task,
    Usage,
)

_FIXTURE = Path(__file__).resolve().parents[2] / "spec" / "fixtures" / "openrouter.json"
_CASES = json.loads(_FIXTURE.read_text(encoding="utf-8"))
_ENV_NAME = "OPENROUTER_API_KEY"
_PROVIDER = Provider.OPENROUTER
_ENV = Settings(_PROVIDER, CredentialSource.ENVIRONMENT)
_APP = Settings(_PROVIDER, CredentialSource.APP_KEY)
_KEY = "synthetic-sensitive-key"
_PINNED = "example/pinned-model-v2"
_ACTUAL = "example/serving-model-v2"
_TASKS = (Task("summary", ModelLevel.SMALL), Task("labels", {_PROVIDER: _PINNED}))
_MESSAGES = (Message("system", "Keep it short."), Message("user", "Synthetic prompt"))
_KEY_URL = "https://openrouter.ai/api/v1/key"
_CHAT_URL = "https://openrouter.ai/api/v1/chat/completions"
_DECISIONS_URL = "https://openrouter.ai/api/alpha/decisions"
_EMBEDDINGS_URL = "https://openrouter.ai/api/v1/embeddings"
_RERANK_URL = "https://openrouter.ai/api/v1/rerank"
_MODEL_URL = "https://openrouter.ai/api/v1/model"
_MODELS_URL = "https://openrouter.ai/api/v1/models"
_ZDR_URL = "https://openrouter.ai/api/v1/endpoints/zdr"
_CATALOG_MODEL = "example/chat-model"
_MODALITIES = {
    "completion": "text",
    "decision": "decisions",
    "embedding": "embeddings",
    "rerank": "rerank",
}
_RERANK_QUERY = "Synthetic prompt query"
_RERANK_DOCUMENTS = ["Synthetic prompt one", "Synthetic prompt two", "Synthetic prompt three"]
_DECISION_STATE = "Synthetic prompt"
_EMBED_TEXTS = ["Synthetic prompt one", "Synthetic prompt two"]
_CHOICE_INSTRUCTIONS = "Synthetic prompt: which team owns this?"
_CHOICE_OPTIONS = {
    "account": "Synthetic prompt: sign-in and profile",
    "frontend": "Synthetic prompt: screens and layout",
    "payments": "Synthetic prompt: billing & refunds",
}
_DECISION_QUESTIONS = {
    "needs-review": "Does the record need more review?",
    "seen": "Has a reviewer already read the record?",
}


class MemoryStore:
    def __init__(self, key: str | None = None) -> None:
        self.key = key
        self.actions: list[tuple[str, Provider, str | None]] = []

    def get_key(self, provider: Provider) -> str | None:
        self.actions.append(("get", provider, None))
        return self.key

    def set_key(self, provider: Provider, key: str) -> None:
        self.actions.append(("set", provider, key))
        self.key = key


class BrokenStore:
    def get_key(self, provider: Provider) -> str | None:
        raise OSError(_KEY)

    def set_key(self, provider: Provider, key: str) -> None:
        raise OSError(key)


class BodyStream(httpx.SyncByteStream):
    def __init__(self, *parts: bytes | httpx.RequestError) -> None:
        self.parts = parts
        self.closed = False
        self.reads = 0

    def __iter__(self) -> Iterator[bytes]:
        for part in self.parts:
            self.reads += 1
            if isinstance(part, httpx.RequestError):
                raise part
            yield part

    def close(self) -> None:
        self.closed = True


def _accepted_key() -> httpx.Response:
    return httpx.Response(200, json={"data": {"is_management_key": False}})


def _chat_body(text: str = "Synthetic answer") -> dict[str, Any]:
    return {
        "model": _ACTUAL,
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text}}],
    }


def _safe_error(error: CamlockError, code: ErrorCode, status: int | None = None) -> None:
    assert error.code is code
    assert error.status_code == status
    assert error.__context__ is None
    assert error.__cause__ is None
    trace = "".join(traceback.format_exception(error))
    assert _KEY not in trace
    assert "Synthetic prompt" not in trace


def _no_request(request: httpx.Request) -> httpx.Response:
    pytest.fail(f"Unexpected network request to {request.url}")


def _fixture_response(case: dict[str, Any]) -> httpx.Response:
    return httpx.Response(
        case["status"],
        headers=case.get("headers"),
        json=case.get("body"),
        content=case.get("content"),
    )


@pytest.mark.parametrize("case", _CASES["key_checks"], ids=lambda case: case["name"])
def test_key_check_uses_fixed_endpoint_and_checks_key_type(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return httpx.Response(case["status"], json=case["body"])

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.test_connection(_ENV)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
        else:
            client.test_connection(_ENV)

    assert len(requests) == 1
    request = requests[0]
    assert (request.method, str(request.url)) == ("GET", _KEY_URL)
    assert request.content == b""
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 10.0 for name in ("connect", "read", "write", "pool")
    }


@pytest.mark.parametrize("case", _CASES["key_status_responses"], ids=lambda case: case["name"])
def test_key_status_reads_key_budget(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return _fixture_response(case)

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.key_status(_ENV)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            assert client.key_status(_ENV) == KeyStatus(_PROVIDER, **case["expected"])

    (request,) = requests
    assert (request.method, str(request.url)) == ("GET", _KEY_URL)
    assert request.content == b""
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 10.0 for name in ("connect", "read", "write", "pool")
    }


def test_key_status_uses_selected_app_key() -> None:
    store = MemoryStore(_KEY)

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == f"Bearer {_KEY}"
        return _accepted_key()

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={}, key_store=store, http_client=transport)
        assert client.key_status(_APP) == KeyStatus(_PROVIDER, None, None, None, None, None)

    assert store.actions == [("get", _PROVIDER, None)]


class _HostileKey(str):
    def __format__(self, format_spec: str) -> str:
        raise ValueError(f"leaked {_KEY}")

    def __str__(self) -> str:
        raise ValueError(f"leaked {_KEY}")


def test_key_that_cannot_be_formatted_is_an_invalid_request() -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(environ={}, key_store=MemoryStore(_HostileKey(_KEY)), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.key_status(_APP)

    _safe_error(caught.value, ErrorCode.INVALID_REQUEST)


@pytest.mark.parametrize("settings", [_ENV, _APP])
def test_key_status_requires_the_selected_key_before_transport(settings: Settings) -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(environ={}, key_store=MemoryStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.key_status(settings)

    _safe_error(caught.value, ErrorCode.MISSING_KEY)


def _catalog_info(expected: dict[str, Any]) -> ModelInfo:
    pricing = {
        field: None if value is None else Decimal(value)
        for field, value in expected["pricing"].items()
    }
    return ModelInfo(
        provider=_PROVIDER,
        model=expected["model"],
        name=expected["name"],
        context_length=expected["context_length"],
        pricing=ModelPricing(**pricing),
        request_kinds=frozenset(RequestKind(kind) for kind in expected["request_kinds"]),
        structured_output=expected["structured_output"],
        zdr_available=expected["zdr_available"],
    )


def _catalog_route(request: httpx.Request) -> str:
    path = request.url.path
    if path == "/api/v1/endpoints/zdr":
        return "zdr"
    if path == "/api/v1/models":
        return "list"
    assert path.startswith("/api/v1/model/")
    return "model"


def _keyless_client(send: Callable[[httpx.Request], httpx.Response]) -> httpx.Client:
    return httpx.Client(
        transport=httpx.MockTransport(send),
        auth=("synthetic-user", _KEY),
        headers={"Authorization": f"Bearer {_KEY}"},
        params={"key": _KEY},
        cookies={"session": _KEY},
    )


def _assert_keyless(request: httpx.Request, timeout: float) -> None:
    assert request.method == "GET"
    assert "Authorization" not in request.headers
    assert "Cookie" not in request.headers
    assert request.content == b""
    assert _KEY not in str(request.url)
    assert all(_KEY not in value for _, value in request.headers.items())
    assert request.extensions["timeout"] == {
        name: timeout for name in ("connect", "read", "write", "pool")
    }


def _catalog_requests(
    case: dict[str, Any], call: Callable[[Client], object]
) -> tuple[object, list[tuple[str, httpx.Request]]]:
    requests: list[tuple[str, httpx.Request]] = []

    def send(request: httpx.Request) -> httpx.Response:
        route = _catalog_route(request)
        requests.append((route, request))
        if route not in case["responses"]:
            pytest.fail(f"Unexpected catalog request to {request.url}")
        return _fixture_response({"name": case["name"], **case["responses"][route]})

    result: object = None
    with _keyless_client(send) as transport:
        client = Client(
            [_catalog_task(case)],
            environ={_ENV_NAME: _KEY},
            key_store=BrokenStore(),
            http_client=transport,
        )
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                call(client)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            result = call(client)
    assert sorted(route for route, _ in requests) == sorted(case["responses"])
    return result, requests


def _catalog_task(case: dict[str, Any]) -> Task:
    arguments = {"model": _CATALOG_MODEL, "privacy": "standard", **case.get("arguments", {})}
    return Task("catalog", {_PROVIDER: arguments["model"]}, privacy=arguments["privacy"])


def _assert_prices_are_decimals(info: ModelInfo) -> None:
    for field in ("prompt", "completion", "request", "input_cache_read", "input_cache_write"):
        value = getattr(info.pricing, field)
        assert value is None or type(value) is Decimal


@pytest.mark.parametrize("case", _CASES["model_info_responses"], ids=lambda case: case["name"])
def test_model_info_reads_the_public_catalog_without_a_key(case: dict[str, Any]) -> None:
    model = _catalog_task(case).resolve_model(_PROVIDER)
    result, requests = _catalog_requests(
        case, lambda client: client.model_info(_PROVIDER, "catalog")
    )

    if "error" not in case:
        assert isinstance(result, ModelInfo)
        assert result == _catalog_info(case["expected"])
        _assert_prices_are_decimals(result)
    urls = {"model": f"{_MODEL_URL}/{model}", "zdr": _ZDR_URL}
    for route, request in requests:
        assert str(request.url) == urls[route]
        _assert_keyless(request, 10.0)


@pytest.mark.parametrize("case", _CASES["model_list_responses"], ids=lambda case: case["name"])
def test_list_models_filters_the_public_catalog_without_a_key(case: dict[str, Any]) -> None:
    arguments = {"privacy": "standard", **case["arguments"]}
    result, requests = _catalog_requests(
        case,
        lambda client: client.list_models(
            _PROVIDER, arguments["kind"], privacy=arguments["privacy"]
        ),
    )

    if "error" not in case:
        assert isinstance(result, tuple)
        assert result == tuple(_catalog_info(expected) for expected in case["expected"])
        for info in result:
            _assert_prices_are_decimals(info)
    modality = _MODALITIES[arguments["kind"]]
    urls = {"list": f"{_MODELS_URL}?output_modalities={modality}", "zdr": _ZDR_URL}
    for route, request in requests:
        assert str(request.url) == urls[route]
        _assert_keyless(request, 30.0)


def test_catalog_calls_work_before_setup_and_accept_enums_and_timeouts() -> None:
    requests: list[httpx.Request] = []
    entry = {"id": "openai/gpt-5.6-luna", "endpoints": ["/api/v1/chat/completions"]}

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        route = _catalog_route(request)
        if route == "zdr":
            return httpx.Response(200, json={"data": []})
        return httpx.Response(200, json={"data": [entry] if route == "list" else entry})

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([Task("summary", ModelLevel.SMALL)], environ={}, http_client=transport)
        info = client.model_info(_PROVIDER, "summary", timeout=2.5)
        models = client.list_models(
            _PROVIDER, RequestKind.COMPLETION, privacy=Privacy.STANDARD, timeout=4
        )

    assert info.model == "openai/gpt-5.6-luna"
    assert models == (info,)
    assert [str(request.url) for request in requests] == [
        f"{_MODEL_URL}/openai/gpt-5.6-luna",
        _ZDR_URL,
        f"{_MODELS_URL}?output_modalities=text",
        _ZDR_URL,
    ]
    for request, timeout in zip(requests, (2.5, 2.5, 4, 4), strict=True):
        _assert_keyless(request, timeout)


@pytest.mark.parametrize(
    ("model", "path"),
    [
        ("example/model?x=1", "/api/v1/model/example/model%3Fx%3D1"),
        ("example/model#part", "/api/v1/model/example/model%23part"),
        ("example/100%", "/api/v1/model/example/100%25"),
        ("example/%2e%2e", "/api/v1/model/example/%252e%252e"),
        ("~example/model-latest", "/api/v1/model/~example/model-latest"),
        ("example/model:online", "/api/v1/model/example/model:online"),
        ("example/caf\u00e9 model", "/api/v1/model/example/caf%C3%A9%20model"),
    ],
)
def test_model_info_quotes_the_model_path(model: str, path: str) -> None:
    paths: list[bytes] = []

    def send(request: httpx.Request) -> httpx.Response:
        paths.append(request.url.raw_path)
        if _catalog_route(request) == "zdr":
            return httpx.Response(
                200, json={"data": [{"model_id": model, "safety_retention": False}]}
            )
        return httpx.Response(200, json={"data": {"id": model}})

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([Task("catalog", {_PROVIDER: model})], http_client=transport)
        info = client.model_info(_PROVIDER, "catalog")

    assert info.model == model and info.zdr_available is True
    assert paths == [path.encode(), b"/api/v1/endpoints/zdr"]


@pytest.mark.parametrize(
    ("model", "code"),
    [
        ("..", ErrorCode.INVALID_TASK),
        ("../key", ErrorCode.INVALID_TASK),
        ("example/..", ErrorCode.INVALID_TASK),
        ("a/./b", ErrorCode.INVALID_TASK),
        (".", ErrorCode.INVALID_TASK),
        ("a//b", ErrorCode.INVALID_TASK),
        ("/example/model", ErrorCode.INVALID_TASK),
        ("example/model/", ErrorCode.INVALID_TASK),
        ("example/\udc80", ErrorCode.INVALID_REQUEST),
        ("example/" + "a" * 70000, ErrorCode.INVALID_REQUEST),
    ],
    ids=[
        "parent",
        "parent_prefix",
        "parent_suffix",
        "current",
        "only_current",
        "empty",
        "leading_slash",
        "trailing_slash",
        "lone_surrogate",
        "too_long",
    ],
)
def test_model_info_rejects_unsafe_model_paths_before_transport(
    model: str, code: ErrorCode
) -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client([Task("catalog", {_PROVIDER: model})], http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.model_info(_PROVIDER, "catalog")
    _safe_error(caught.value, code)


class _Kind(StrEnum):
    COMPLETION = "completion"


_INVALID_TIMEOUTS = [0, -1, float("nan"), float("inf"), True, 10**1000]


@pytest.mark.parametrize(
    ("provider", "task", "timeout", "code"),
    [
        ("openrouter", "catalog", 10.0, ErrorCode.INVALID_REQUEST),
        (None, "missing", 0, ErrorCode.INVALID_REQUEST),
        (_PROVIDER, "", 0, ErrorCode.INVALID_TASK),
        (_PROVIDER, 5, 10.0, ErrorCode.INVALID_TASK),
        (_PROVIDER, "missing", 0, ErrorCode.UNKNOWN_TASK),
        *(
            (_PROVIDER, "catalog", timeout, ErrorCode.INVALID_REQUEST)
            for timeout in _INVALID_TIMEOUTS
        ),
        (_PROVIDER, "unsafe", 0, ErrorCode.INVALID_REQUEST),
        (_PROVIDER, "unsafe", 10.0, ErrorCode.INVALID_TASK),
    ],
)
def test_invalid_model_info_arguments_fail_before_key_lookup_or_transport(
    provider: object, task: object, timeout: object, code: ErrorCode
) -> None:
    tasks = [Task("catalog", {_PROVIDER: _CATALOG_MODEL}), Task("unsafe", {_PROVIDER: "../key"})]
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(
            tasks, environ={_ENV_NAME: _KEY}, key_store=BrokenStore(), http_client=transport
        )
        with pytest.raises(CamlockError) as caught:
            client.model_info(
                cast(Provider, provider), cast(str, task), timeout=cast(float, timeout)
            )
    _safe_error(caught.value, code)


@pytest.mark.parametrize(
    ("provider", "kind", "privacy", "timeout"),
    [
        ("openrouter", "completion", "standard", 30.0),
        (_PROVIDER, "chat", "standard", 30.0),
        (_PROVIDER, None, "standard", 30.0),
        (_PROVIDER, 1, "standard", 30.0),
        (_PROVIDER, _Kind.COMPLETION, "standard", 30.0),
        (_PROVIDER, ModelLevel.SMALL, "standard", 30.0),
        (_PROVIDER, "completion", "private", 30.0),
        (_PROVIDER, "completion", True, 30.0),
        (_PROVIDER, "completion", None, 30.0),
        (_PROVIDER, "completion", ModelLevel.STANDARD, 30.0),
        (_PROVIDER, "completion", Privacy.NO_TRAINING, 30.0),
        *((_PROVIDER, "completion", "standard", timeout) for timeout in _INVALID_TIMEOUTS),
    ],
)
def test_invalid_list_models_arguments_fail_before_key_lookup_or_transport(
    provider: object, kind: object, privacy: object, timeout: object
) -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.list_models(
                cast(Provider, provider),
                cast(str, kind),
                privacy=cast(str, privacy),
                timeout=cast(float, timeout),
            )
    _safe_error(caught.value, ErrorCode.INVALID_REQUEST)


def test_local_status_distinguishes_unconfigured_missing_and_unavailable() -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(
            key_store=MemoryStore(), environ={"FALLBACK_API_KEY": _KEY}, http_client=transport
        )
        assert client.can_save_keys is True
        assert client.status(None) == ConnectionStatus(None, False)
        assert client.status(_ENV) == ConnectionStatus(_ENV, False)
        assert client.status(_APP) == ConnectionStatus(_APP, False)

        with pytest.raises(CamlockError) as caught:
            Client(key_store=BrokenStore(), http_client=transport).status(_APP)
        _safe_error(caught.value, ErrorCode.STORE_UNAVAILABLE)

        without_store = Client(http_client=transport)
        assert without_store.can_save_keys is False
        with pytest.raises(CamlockError) as caught:
            without_store.status(_APP)
        _safe_error(caught.value, ErrorCode.STORE_UNAVAILABLE)


def test_environment_selection_reads_the_current_value_for_every_operation() -> None:
    store = MemoryStore("unused-app-key")
    environment = {_ENV_NAME: "environment-first"}
    requests: list[tuple[str, str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((request.method, str(request.url), request.headers["Authorization"]))
        if request.method == "GET":
            return _accepted_key()
        return httpx.Response(200, json=_chat_body())

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, key_store=store, environ=environment, http_client=transport)
        assert client.status(_ENV) == ConnectionStatus(_ENV, True)
        assert client.configure(_ENV) is _ENV
        environment[_ENV_NAME] = "environment-second"
        client.test_connection(_ENV)
        environment[_ENV_NAME] = "environment-third"
        assert client.complete(_ENV, "summary", _MESSAGES).text == "Synthetic answer"
        del environment[_ENV_NAME]
        assert client.status(_ENV) == ConnectionStatus(_ENV, False)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)
        _safe_error(caught.value, ErrorCode.MISSING_KEY)

    assert requests == [
        ("GET", _KEY_URL, "Bearer environment-first"),
        ("GET", _KEY_URL, "Bearer environment-second"),
        ("POST", _CHAT_URL, "Bearer environment-third"),
    ]
    assert store.actions == []


def test_missing_selected_app_key_never_uses_ambient_key() -> None:
    store = MemoryStore()
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=store, environ={_ENV_NAME: _KEY}, http_client=transport)
        assert client.status(_APP) == ConnectionStatus(_APP, False)
        with pytest.raises(CamlockError) as caught:
            client.test_connection(_APP)
        _safe_error(caught.value, ErrorCode.MISSING_KEY)
        with pytest.raises(CamlockError) as caught:
            client.complete(_APP, "summary", _MESSAGES)
        _safe_error(caught.value, ErrorCode.MISSING_KEY)
    assert store.actions == [("get", _PROVIDER, None)] * 3


@pytest.mark.parametrize("settings", [_APP, _ENV])
def test_selected_malformed_key_is_present_but_rejected_locally(settings: Settings) -> None:
    malformed = f"{_KEY} with spaces"
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(
            _TASKS,
            key_store=MemoryStore(malformed if settings is _APP else "synthetic-good-key"),
            environ={_ENV_NAME: malformed if settings is _ENV else "synthetic-good-key"},
            http_client=transport,
        )
        assert client.status(settings) == ConnectionStatus(settings, True)
        with pytest.raises(CamlockError) as caught:
            client.test_connection(settings)
        _safe_error(caught.value, ErrorCode.MALFORMED_KEY)
        with pytest.raises(CamlockError) as caught:
            client.complete(settings, "summary", _MESSAGES)
        _safe_error(caught.value, ErrorCode.MALFORMED_KEY)


def test_app_key_check_does_not_store_and_configure_checks_before_writing() -> None:
    store = MemoryStore("saved-key")
    tested_keys: list[str] = []

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("GET", _KEY_URL)
        tested_keys.append(request.headers["Authorization"])
        assert store.key == "saved-key"
        return _accepted_key()

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(
            key_store=store, environ={_ENV_NAME: "unused-environment-key"}, http_client=transport
        )
        assert client.status(_APP) == ConnectionStatus(_APP, True)
        client.test_connection(_APP)
        client.test_connection(_APP, api_key="explicit-key")
        assert store.key == "saved-key"
        assert client.configure(_APP, api_key="replacement-key") is _APP

    assert tested_keys == ["Bearer saved-key", "Bearer explicit-key", "Bearer replacement-key"]
    assert store.actions == [
        ("get", _PROVIDER, None),
        ("get", _PROVIDER, None),
        ("set", _PROVIDER, "replacement-key"),
    ]
    assert store.key == "replacement-key"


@pytest.mark.parametrize(
    "status,expected", [(401, ErrorCode.KEY_REJECTED), (200, ErrorCode.MANAGEMENT_KEY)]
)
def test_rejected_rotation_preserves_the_saved_key(status: int, expected: ErrorCode) -> None:
    store = MemoryStore("saved-key")

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == f"Bearer {_KEY}"
        return httpx.Response(status, json={"data": {"is_management_key": True}})

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(key_store=store, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.configure(_APP, api_key=_KEY)
        _safe_error(caught.value, expected, status)

    assert store.key == "saved-key"
    assert store.actions == []


def test_bad_configure_arguments_fail_before_transport() -> None:
    store = MemoryStore()
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=store, environ={_ENV_NAME: _KEY}, http_client=transport)
        for operation, arguments, expected in (
            (client.configure, {"settings": _APP}, ErrorCode.MISSING_KEY),
            (client.configure, {"settings": _ENV, "api_key": ""}, ErrorCode.INVALID_REQUEST),
            (
                client.test_connection,
                {"settings": _ENV, "api_key": _KEY},
                ErrorCode.INVALID_REQUEST,
            ),
            (
                client.test_connection,
                {"settings": _APP, "api_key": f"{_KEY}\nsecret"},
                ErrorCode.MALFORMED_KEY,
            ),
            (
                Client(http_client=transport).configure,
                {"settings": _APP, "api_key": _KEY},
                ErrorCode.STORE_UNAVAILABLE,
            ),
        ):
            with pytest.raises(CamlockError) as caught:
                operation(**arguments)
            _safe_error(caught.value, expected)

    assert store.actions == []


def test_explicit_key_check_works_without_a_store() -> None:
    requests: list[tuple[str, str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((request.method, str(request.url), request.headers["Authorization"]))
        return _accepted_key()

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        Client(http_client=transport).test_connection(_APP, api_key=_KEY)
    assert requests == [("GET", _KEY_URL, f"Bearer {_KEY}")]


def test_store_write_error_has_no_backend_details() -> None:
    with httpx.Client(transport=httpx.MockTransport(lambda _: _accepted_key())) as transport:
        client = Client(key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.configure(_APP, api_key=_KEY)
    _safe_error(caught.value, ErrorCode.STORE_UNAVAILABLE)


def test_borrowed_transport_keeps_its_defaults_out_of_camlock_requests() -> None:
    requests: list[tuple[str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((str(request.url), request.headers["Authorization"]))
        return httpx.Response(307, headers={"Location": "https://elsewhere.example/redirect"})

    with httpx.Client(
        transport=httpx.MockTransport(send),
        auth=("different-user", "different-key"),
        follow_redirects=True,
        params={"credential": "different-key"},
    ) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.test_connection(_ENV)
        _safe_error(caught.value, ErrorCode.PROVIDER_ERROR, 307)
        assert transport.is_closed is False

    assert requests == [(_KEY_URL, f"Bearer {_KEY}")]


def test_default_transport_is_closed_after_the_request(monkeypatch: pytest.MonkeyPatch) -> None:
    transport = httpx.Client(transport=httpx.MockTransport(lambda _: _accepted_key()))
    monkeypatch.setattr(httpx, "Client", lambda **_: transport)

    Client(environ={_ENV_NAME: _KEY}).test_connection(_ENV)
    assert transport.is_closed is True


def test_text_completion_uses_the_level_model_and_returns_the_reported_model() -> None:
    text = "  Synthetic answer\r\n\x1b[31m  "

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", _CHAT_URL)
        assert request.headers["Authorization"] == f"Bearer {_KEY}"
        assert request.extensions["timeout"] == {
            name: 3.5 for name in ("connect", "read", "write", "pool")
        }
        assert json.loads(request.content) == {
            "model": "openai/gpt-5.6-luna",
            "stream": False,
            "messages": [
                {"role": "system", "content": "Keep it short."},
                {"role": "user", "content": "Synthetic prompt"},
            ],
        }
        return httpx.Response(200, json=_chat_body(text))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(
            _TASKS,
            key_store=MemoryStore(_KEY),
            environ={_ENV_NAME: "other-key"},
            http_client=transport,
        )
        completion = client.complete(_APP, "summary", _MESSAGES, timeout=3.5)

    assert completion == Completion(_PROVIDER, _ACTUAL, text, None)


@pytest.mark.parametrize("case", _CASES["request_options"], ids=lambda case: case["name"])
def test_request_options_extend_the_completion_payload(case: dict[str, Any]) -> None:
    sent: list[dict[str, Any]] = []

    def send(request: httpx.Request) -> httpx.Response:
        sent.append(json.loads(request.content))
        return httpx.Response(200, json=_chat_body())

    store = MemoryStore(_KEY)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, key_store=store, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.complete(_APP, "summary", _MESSAGES, **case["options"])
            _safe_error(caught.value, ErrorCode(case["error"]))
            assert (sent, store.actions) == ([], [])
            return
        client.complete(_APP, "summary", _MESSAGES, **case["options"])

    assert sent == [
        {
            "model": "openai/gpt-5.6-luna",
            "stream": False,
            "messages": [
                {"role": "system", "content": "Keep it short."},
                {"role": "user", "content": "Synthetic prompt"},
            ],
            **case["payload"],
        }
    ]


def test_reasoning_effort_accepts_the_enum() -> None:
    sent: list[dict[str, Any]] = []

    def send(request: httpx.Request) -> httpx.Response:
        sent.append(json.loads(request.content))
        return httpx.Response(200, json=_chat_body())

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        client.complete(_ENV, "summary", _MESSAGES, reasoning_effort=ReasoningEffort.XHIGH)

    assert [body["reasoning"] for body in sent] == [{"effort": "xhigh"}]


@pytest.mark.parametrize("case", _CASES["usage"], ids=lambda case: case["name"])
def test_completion_usage_is_read_leniently(case: dict[str, Any]) -> None:
    body = _chat_body()
    if "usage" in case:
        body["usage"] = case["usage"]

    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=body))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        completion = client.complete(_ENV, "summary", _MESSAGES)

    expected = case["expected"]
    assert completion.usage == (None if expected is None else Usage(**expected))


@pytest.mark.parametrize("case", _CASES["decision_responses"], ids=lambda case: case["name"])
def test_decision_sends_named_noul_questions_and_validates_answers(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return httpx.Response(
            case["status"],
            headers=case.get("headers"),
            content=case.get("content"),
            json=case.get("body"),
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.decide(_ENV, "labels", state=_DECISION_STATE, questions=_DECISION_QUESTIONS)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            decision = client.decide(
                _ENV, "labels", state=_DECISION_STATE, questions=_DECISION_QUESTIONS
            )
            assert decision == Decision(
                _PROVIDER, case["body"]["model"], case["answers"], Usage(**case["usage"])
            )
            assert all(type(probability) is float for probability in decision.answers.values())

    assert len(requests) == 1
    request = requests[0]
    assert (request.method, str(request.url)) == ("POST", _DECISIONS_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 10.0 for name in ("connect", "read", "write", "pool")
    }
    assert json.loads(request.content) == {
        "model": _PINNED,
        "state": _DECISION_STATE,
        "questions": {
            "needs-review": {"type": "noul", "instructions": _DECISION_QUESTIONS["needs-review"]},
            "seen": {"type": "noul", "instructions": _DECISION_QUESTIONS["seen"]},
        },
    }


def test_decision_uses_selected_app_key_and_custom_timeout() -> None:
    store = MemoryStore("synthetic-app-key")
    questions = {"seen": _DECISION_QUESTIONS["seen"]}

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == "Bearer synthetic-app-key"
        assert request.extensions["timeout"] == {
            name: 2.5 for name in ("connect", "read", "write", "pool")
        }
        return httpx.Response(
            200, json={"model": _ACTUAL, "answers": {"seen": {"type": "noul", "noul": 0.5}}}
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, key_store=store, environ={_ENV_NAME: _KEY}, http_client=transport)
        decision = client.decide(
            _APP, "labels", state=_DECISION_STATE, questions=questions, timeout=2.5
        )
        assert decision == Decision(_PROVIDER, _ACTUAL, {"seen": 0.5})
        store.key = None
        with pytest.raises(CamlockError) as caught:
            client.decide(_APP, "labels", state=_DECISION_STATE, questions=questions)
        _safe_error(caught.value, ErrorCode.MISSING_KEY)
    assert store.actions == [("get", _PROVIDER, None)] * 2


@pytest.mark.parametrize(
    ("overrides", "code"),
    [
        ({"settings": None}, ErrorCode.INVALID_SETTINGS),
        ({"task": " "}, ErrorCode.INVALID_TASK),
        ({"task": "unknown"}, ErrorCode.UNKNOWN_TASK),
        ({"state": []}, ErrorCode.INVALID_REQUEST),
        ({"questions": [("seen", "Is it seen?")]}, ErrorCode.INVALID_REQUEST),
        ({"questions": {}}, ErrorCode.INVALID_REQUEST),
        ({"questions": {7: "Is it seen?"}}, ErrorCode.INVALID_REQUEST),
        ({"questions": {"seen\n": "Is it seen?"}}, ErrorCode.INVALID_REQUEST),
        ({"questions": {"a" * 65: "Is it seen?"}}, ErrorCode.INVALID_REQUEST),
        ({"questions": {"seen": True}}, ErrorCode.INVALID_REQUEST),
        ({"questions": {"seen": " "}}, ErrorCode.INVALID_REQUEST),
        ({"timeout": 0}, ErrorCode.INVALID_REQUEST),
        ({"timeout": True}, ErrorCode.INVALID_REQUEST),
        ({"timeout": float("inf")}, ErrorCode.INVALID_REQUEST),
    ],
)
def test_invalid_decision_arguments_fail_before_key_lookup_or_transport(
    overrides: dict[str, Any], code: ErrorCode
) -> None:
    arguments = {
        "settings": _APP,
        "task": "labels",
        "state": _DECISION_STATE,
        "questions": _DECISION_QUESTIONS,
        **overrides,
    }
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.decide(**arguments)
        _safe_error(caught.value, code)


@pytest.mark.parametrize("case", _CASES["choice_responses"], ids=lambda case: case["name"])
def test_choice_sends_one_choice_question_and_validates_the_answer(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return httpx.Response(
            case["status"],
            headers=case.get("headers"),
            content=case.get("content"),
            json=case.get("body"),
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        arguments: dict[str, Any] = {
            "state": _DECISION_STATE,
            "instructions": _CHOICE_INSTRUCTIONS,
            "options": _CHOICE_OPTIONS,
        }
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.choose(_ENV, "labels", **arguments)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            expected = case["expected"]
            choice = client.choose(_ENV, "labels", **arguments)
            usage = expected["usage"]
            assert choice == Choice(
                _PROVIDER,
                case["body"]["model"],
                expected["winner"],
                expected["probabilities"],
                None if usage is None else Usage(**usage),
            )
            assert list(choice.probabilities) == list(_CHOICE_OPTIONS)
            assert all(type(value) is float for value in choice.probabilities.values())
            with pytest.raises(TypeError):
                choice.probabilities["account"] = 1.0  # type: ignore[index]

    assert len(requests) == 1
    request = requests[0]
    assert (request.method, str(request.url)) == ("POST", _DECISIONS_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 10.0 for name in ("connect", "read", "write", "pool")
    }
    assert json.loads(request.content) == {
        "model": _PINNED,
        "state": _DECISION_STATE,
        "questions": {
            "choice": {
                "type": "choice",
                "instructions": _CHOICE_INSTRUCTIONS,
                "criteria": _CHOICE_OPTIONS,
            }
        },
    }


def test_choice_uses_selected_app_key_and_custom_timeout() -> None:
    store = MemoryStore("synthetic-app-key")
    options = {"yes": "Synthetic prompt yes", "no": "Synthetic prompt no"}

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == "Bearer synthetic-app-key"
        assert request.extensions["timeout"] == {
            name: 2.5 for name in ("connect", "read", "write", "pool")
        }
        return httpx.Response(
            200,
            json={
                "model": _ACTUAL,
                "answers": {
                    "choice": {
                        "type": "choice",
                        "choice": "no",
                        "probabilities": {"yes": 0.25, "no": 0.75},
                    }
                },
            },
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, key_store=store, environ={_ENV_NAME: _KEY}, http_client=transport)
        arguments: dict[str, Any] = {
            "state": _DECISION_STATE,
            "instructions": _CHOICE_INSTRUCTIONS,
            "options": options,
        }
        choice = client.choose(_APP, "labels", timeout=2.5, **arguments)
        assert choice == Choice(_PROVIDER, _ACTUAL, "no", {"yes": 0.25, "no": 0.75})
        store.key = None
        with pytest.raises(CamlockError) as caught:
            client.choose(_APP, "labels", **arguments)
        _safe_error(caught.value, ErrorCode.MISSING_KEY)
    assert store.actions == [("get", _PROVIDER, None)] * 2


@pytest.mark.parametrize(
    ("overrides", "code"),
    [
        ({"settings": None}, ErrorCode.INVALID_SETTINGS),
        ({"task": " "}, ErrorCode.INVALID_TASK),
        ({"task": "unknown"}, ErrorCode.UNKNOWN_TASK),
        ({"task": "summary"}, ErrorCode.INVALID_TASK),
        ({"state": []}, ErrorCode.INVALID_REQUEST),
        ({"instructions": " "}, ErrorCode.INVALID_REQUEST),
        ({"instructions": 7}, ErrorCode.INVALID_REQUEST),
        ({"options": [("a", "A"), ("b", "B")]}, ErrorCode.INVALID_REQUEST),
        ({"options": {}}, ErrorCode.INVALID_REQUEST),
        ({"options": {"a": "Synthetic prompt A"}}, ErrorCode.INVALID_REQUEST),
        ({"options": {7: "A", "b": "B"}}, ErrorCode.INVALID_REQUEST),
        ({"options": {" ": "A", "b": "B"}}, ErrorCode.INVALID_REQUEST),
        ({"options": {"a": True, "b": "B"}}, ErrorCode.INVALID_REQUEST),
        ({"options": {"a": " ", "b": "B"}}, ErrorCode.INVALID_REQUEST),
        ({"timeout": 0}, ErrorCode.INVALID_REQUEST),
        ({"timeout": True}, ErrorCode.INVALID_REQUEST),
        ({"timeout": float("inf")}, ErrorCode.INVALID_REQUEST),
    ],
)
def test_invalid_choice_arguments_fail_before_key_lookup_or_transport(
    overrides: dict[str, Any], code: ErrorCode
) -> None:
    arguments = {
        "settings": _APP,
        "task": "labels",
        "state": _DECISION_STATE,
        "instructions": _CHOICE_INSTRUCTIONS,
        "options": _CHOICE_OPTIONS,
        **overrides,
    }
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.choose(**arguments)
        _safe_error(caught.value, code)


@pytest.mark.parametrize("case", _CASES["embedding_responses"], ids=lambda case: case["name"])
def test_embed_sends_base64_request_and_validates_vectors(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return httpx.Response(
            case["status"],
            headers=case.get("headers"),
            content=case.get("content"),
            json=case.get("body"),
        )

    arguments = case.get("arguments", {})
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.embed(_ENV, "labels", _EMBED_TEXTS, **arguments)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            expected = case["expected"]
            embeddings = client.embed(_ENV, "labels", _EMBED_TEXTS, **arguments)
            usage = expected["usage"]
            assert embeddings == Embeddings(
                _PROVIDER,
                case["body"]["model"],
                tuple(tuple(vector) for vector in expected["vectors"]),
                expected["dimensions"],
                None if usage is None else Usage(**usage),
            )
            assert all(type(value) is float for vector in embeddings.vectors for value in vector)

    assert len(requests) == 1
    request = requests[0]
    assert (request.method, str(request.url)) == ("POST", _EMBEDDINGS_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 60.0 for name in ("connect", "read", "write", "pool")
    }
    assert json.loads(request.content) == {
        "model": _PINNED,
        "input": _EMBED_TEXTS,
        "encoding_format": "base64",
        **arguments,
    }


def test_embed_uses_selected_app_key_and_custom_timeout() -> None:
    store = MemoryStore("synthetic-app-key")

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == "Bearer synthetic-app-key"
        assert request.extensions["timeout"] == {
            name: 2.5 for name in ("connect", "read", "write", "pool")
        }
        return httpx.Response(
            200, json={"model": _ACTUAL, "data": [{"embedding": [0.5, 1.5], "index": 0}]}
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, key_store=store, environ={_ENV_NAME: _KEY}, http_client=transport)
        embeddings = client.embed(_APP, "labels", ("one",), timeout=2.5, dimensions=2)
        assert embeddings == Embeddings(_PROVIDER, _ACTUAL, ((0.5, 1.5),), 2)
        store.key = None
        with pytest.raises(CamlockError) as caught:
            client.embed(_APP, "labels", ["one"])
        _safe_error(caught.value, ErrorCode.MISSING_KEY)
    assert store.actions == [("get", _PROVIDER, None)] * 2


def test_embed_sends_a_snapshot_of_a_sequence_that_changes_when_iterated() -> None:
    class Shifting(Sequence[str]):
        def __init__(self) -> None:
            self.passes = 0

        def __iter__(self) -> Iterator[str]:
            self.passes += 1
            return iter(["one"] if self.passes == 1 else ["one", "two"])

        def __getitem__(self, index: Any) -> Any:
            return "one"

        def __len__(self) -> int:
            return 1

    sent: list[Any] = []

    def send(request: httpx.Request) -> httpx.Response:
        sent.append(json.loads(request.content)["input"])
        return httpx.Response(
            200, json={"model": _ACTUAL, "data": [{"embedding": [0.5, 1.5], "index": 0}]}
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        client.embed(_ENV, "labels", Shifting())
    assert sent == [["one"]]


@pytest.mark.parametrize(
    ("overrides", "code"),
    [
        ({"settings": None}, ErrorCode.INVALID_SETTINGS),
        ({"task": " "}, ErrorCode.INVALID_TASK),
        ({"task": "unknown"}, ErrorCode.UNKNOWN_TASK),
        ({"task": "summary"}, ErrorCode.INVALID_TASK),
        ({"texts": "Synthetic prompt"}, ErrorCode.INVALID_REQUEST),
        ({"texts": b"Synthetic prompt"}, ErrorCode.INVALID_REQUEST),
        ({"texts": {"Synthetic prompt"}}, ErrorCode.INVALID_REQUEST),
        ({"texts": []}, ErrorCode.INVALID_REQUEST),
        ({"texts": [7]}, ErrorCode.INVALID_REQUEST),
        ({"texts": [""]}, ErrorCode.INVALID_REQUEST),
        ({"dimensions": True}, ErrorCode.INVALID_REQUEST),
        ({"dimensions": 0}, ErrorCode.INVALID_REQUEST),
        ({"dimensions": -1}, ErrorCode.INVALID_REQUEST),
        ({"dimensions": 2.0}, ErrorCode.INVALID_REQUEST),
        ({"dimensions": 65537}, ErrorCode.INVALID_REQUEST),
        ({"input_type": " "}, ErrorCode.INVALID_REQUEST),
        ({"input_type": 7}, ErrorCode.INVALID_REQUEST),
        ({"timeout": 0}, ErrorCode.INVALID_REQUEST),
        ({"timeout": True}, ErrorCode.INVALID_REQUEST),
        ({"timeout": float("inf")}, ErrorCode.INVALID_REQUEST),
    ],
)
def test_invalid_embed_arguments_fail_before_key_lookup_or_transport(
    overrides: dict[str, Any], code: ErrorCode
) -> None:
    arguments = {"settings": _APP, "task": "labels", "texts": _EMBED_TEXTS, **overrides}
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.embed(**arguments)
        _safe_error(caught.value, code)


@pytest.mark.parametrize("case", _CASES["rerank_responses"], ids=lambda case: case["name"])
def test_rerank_sends_request_and_sorts_results(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return httpx.Response(
            case["status"],
            headers=case.get("headers"),
            content=case.get("content"),
            json=case.get("body"),
        )

    arguments = case.get("arguments", {})
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.rerank(
                    _ENV, "labels", query=_RERANK_QUERY, documents=_RERANK_DOCUMENTS, **arguments
                )
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            expected = case["expected"]
            ranking = client.rerank(
                _ENV, "labels", query=_RERANK_QUERY, documents=_RERANK_DOCUMENTS, **arguments
            )
            usage = expected["usage"]
            assert ranking == Ranking(
                _PROVIDER,
                case["body"]["model"],
                tuple(RankedDocument(**item) for item in expected["results"]),
                None if usage is None else Usage(**usage),
            )
            assert all(type(item.relevance_score) is float for item in ranking.results)

    assert len(requests) == 1
    request = requests[0]
    assert (request.method, str(request.url)) == ("POST", _RERANK_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 30.0 for name in ("connect", "read", "write", "pool")
    }
    sent = {"model": _PINNED, "query": _RERANK_QUERY, "documents": _RERANK_DOCUMENTS}
    if "top_n" in arguments:
        sent["top_n"] = min(arguments["top_n"], len(_RERANK_DOCUMENTS))
    assert json.loads(request.content) == sent


def test_rerank_uses_selected_app_key_and_custom_timeout() -> None:
    store = MemoryStore("synthetic-app-key")

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == "Bearer synthetic-app-key"
        assert request.extensions["timeout"] == {
            name: 2.5 for name in ("connect", "read", "write", "pool")
        }
        return httpx.Response(
            200, json={"model": _ACTUAL, "results": [{"index": 0, "relevance_score": 0.5}]}
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, key_store=store, environ={_ENV_NAME: _KEY}, http_client=transport)
        ranking = client.rerank(_APP, "labels", query="q", documents=("one",), timeout=2.5)
        assert ranking == Ranking(_PROVIDER, _ACTUAL, (RankedDocument(0, 0.5),))
        store.key = None
        with pytest.raises(CamlockError) as caught:
            client.rerank(_APP, "labels", query="q", documents=["one"])
        _safe_error(caught.value, ErrorCode.MISSING_KEY)
    assert store.actions == [("get", _PROVIDER, None)] * 2


@pytest.mark.parametrize(
    ("overrides", "code"),
    [
        ({"settings": None}, ErrorCode.INVALID_SETTINGS),
        ({"task": " "}, ErrorCode.INVALID_TASK),
        ({"task": "unknown"}, ErrorCode.UNKNOWN_TASK),
        ({"task": "summary"}, ErrorCode.INVALID_TASK),
        ({"query": " "}, ErrorCode.INVALID_REQUEST),
        ({"query": ""}, ErrorCode.INVALID_REQUEST),
        ({"query": 7}, ErrorCode.INVALID_REQUEST),
        ({"documents": "Synthetic prompt"}, ErrorCode.INVALID_REQUEST),
        ({"documents": b"Synthetic prompt"}, ErrorCode.INVALID_REQUEST),
        ({"documents": bytearray(b"Synthetic prompt")}, ErrorCode.INVALID_REQUEST),
        ({"documents": {"Synthetic prompt"}}, ErrorCode.INVALID_REQUEST),
        ({"documents": []}, ErrorCode.INVALID_REQUEST),
        ({"documents": [7]}, ErrorCode.INVALID_REQUEST),
        ({"documents": [""]}, ErrorCode.INVALID_REQUEST),
        ({"top_n": 0}, ErrorCode.INVALID_REQUEST),
        ({"top_n": -1}, ErrorCode.INVALID_REQUEST),
        ({"top_n": True}, ErrorCode.INVALID_REQUEST),
        ({"top_n": 2.0}, ErrorCode.INVALID_REQUEST),
        ({"timeout": 0}, ErrorCode.INVALID_REQUEST),
        ({"timeout": True}, ErrorCode.INVALID_REQUEST),
        ({"timeout": float("inf")}, ErrorCode.INVALID_REQUEST),
    ],
)
def test_invalid_rerank_arguments_fail_before_key_lookup_or_transport(
    overrides: dict[str, Any], code: ErrorCode
) -> None:
    arguments = {
        "settings": _APP,
        "task": "labels",
        "query": _RERANK_QUERY,
        "documents": _RERANK_DOCUMENTS,
        **overrides,
    }
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.rerank(**arguments)
        _safe_error(caught.value, code)


def test_decision_with_a_size_policy_task_fails_before_key_lookup_or_transport() -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.decide(
                _APP, "summary", state=_DECISION_STATE, questions=_DECISION_QUESTIONS, timeout=0
            )
        _safe_error(caught.value, ErrorCode.INVALID_TASK)


def test_decision_timeout_hides_transport_details() -> None:
    def send(request: httpx.Request) -> httpx.Response:
        raise httpx.ReadTimeout(f"{_KEY} {_DECISION_STATE}", request=request)

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.decide(_ENV, "labels", state=_DECISION_STATE, questions=_DECISION_QUESTIONS)
        _safe_error(caught.value, ErrorCode.TIMEOUT)


@pytest.mark.parametrize(
    ("privacy", "expected"),
    [
        (Privacy.STANDARD, {}),
        (Privacy.NO_TRAINING, {"provider": {"data_collection": "deny"}}),
        (Privacy.ZDR, {"provider": {"zdr": True}}),
    ],
)
def test_task_privacy_routes_all_requests(privacy: Privacy, expected: dict[str, Any]) -> None:
    bodies = iter(
        [
            _chat_body(),
            {"model": _ACTUAL, "answers": {"review": {"type": "noul", "noul": 0.5}}},
            {
                "model": _ACTUAL,
                "answers": {
                    "choice": {
                        "type": "choice",
                        "choice": "account",
                        "probabilities": {"account": 0.5, "frontend": 0.25, "payments": 0.25},
                    }
                },
            },
            {"model": _ACTUAL, "data": [{"embedding": [0.5]}]},
            {"model": _ACTUAL, "results": [{"index": 0, "relevance_score": 0.5}]},
        ]
    )
    routing: list[dict[str, Any]] = []

    def send(request: httpx.Request) -> httpx.Response:
        payload = json.loads(request.content)
        routing.append(payload.get("provider"))
        return httpx.Response(200, json=next(bodies))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        task = Task("labels", {_PROVIDER: _PINNED}, privacy=privacy)
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        client.complete(_ENV, "labels", [Message("user", "Synthetic prompt")])
        client.decide(
            _ENV, "labels", state=_DECISION_STATE, questions={"review": "Synthetic prompt"}
        )
        client.choose(
            _ENV,
            "labels",
            state=_DECISION_STATE,
            instructions=_CHOICE_INSTRUCTIONS,
            options=_CHOICE_OPTIONS,
        )
        client.embed(_ENV, "labels", _EMBED_TEXTS[:1])
        client.rerank(_ENV, "labels", query=_RERANK_QUERY, documents=_RERANK_DOCUMENTS)

    assert routing == [expected.get("provider")] * 5


def test_schema_routing_does_not_leak_into_the_next_call() -> None:
    case = _CASES["structured"]
    providers: list[Any] = []

    def send(request: httpx.Request) -> httpx.Response:
        providers.append(json.loads(request.content).get("provider"))
        return httpx.Response(200, json=_chat_body(case["valid_text"]))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        task = Task("labels", {_PROVIDER: _PINNED}, privacy=Privacy.ZDR)
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        client.complete(_ENV, "labels", _MESSAGES[-1:], schema=case["schema"])
        client.complete(_ENV, "labels", _MESSAGES[-1:])

    assert providers == [{"require_parameters": True, "zdr": True}, {"zdr": True}]


def test_size_task_privacy_reaches_the_request() -> None:
    def send(request: httpx.Request) -> httpx.Response:
        assert json.loads(request.content)["provider"] == {"data_collection": "deny"}
        return httpx.Response(200, json=_chat_body())

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        task = Task("labels", ModelLevel.SMALL, privacy=Privacy.NO_TRAINING)
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        client.complete(_ENV, "labels", _MESSAGES[-1:])


@pytest.mark.parametrize(
    "case",
    [c for c in _CASES["http_errors"] if c["error"] == "privacy_unavailable"],
    ids=lambda case: case["name"],
)
def test_privacy_unavailable_applies_to_every_endpoint(case: dict[str, Any]) -> None:
    transport = httpx.MockTransport(lambda _: httpx.Response(case["status"], json=case["body"]))
    with httpx.Client(transport=transport) as http:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=http)
        with pytest.raises(CamlockError) as caught:
            client.embed(_ENV, "labels", _EMBED_TEXTS[:1])

    _safe_error(caught.value, ErrorCode.PRIVACY_UNAVAILABLE, 404)


def test_structured_completion_combines_zdr_and_required_parameters() -> None:
    case = _CASES["structured"]

    def send(request: httpx.Request) -> httpx.Response:
        assert json.loads(request.content)["provider"] == {"require_parameters": True, "zdr": True}
        return httpx.Response(200, json=_chat_body(case["valid_text"]))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        task = Task("labels", {_PROVIDER: _PINNED}, privacy=Privacy.ZDR)
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        result = client.complete(_ENV, "labels", _MESSAGES[-1:], schema=case["schema"])

    assert result.parsed == case["expected"]


def test_borrowed_client_can_reject_a_buffered_success_status() -> None:
    def reject(response: httpx.Response) -> None:
        raise httpx.HTTPStatusError(_KEY, request=response.request, response=response)

    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(202, json=_chat_body("Synthetic answer"))
        ),
        event_hooks={"response": [reject]},
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)
    _safe_error(caught.value, ErrorCode.PROVIDER_ERROR, 202)


@pytest.mark.parametrize(
    "case", _CASES["http_errors"], ids=lambda case: case.get("name", str(case["status"]))
)
def test_http_errors_disclose_only_status(case: dict[str, Any]) -> None:
    def send(request: httpx.Request) -> httpx.Response:
        headers = case.get("headers")
        if "body" in case:
            return httpx.Response(case["status"], json=case["body"], headers=headers)
        return httpx.Response(case["status"], text=_KEY, headers=headers)

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)

    _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
    assert caught.value.retry_after == case.get("retry_after")


def test_retry_after_is_ignored_on_a_successful_status() -> None:
    body = {**_chat_body(), "error": {"code": 429, "message": _KEY}}
    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(200, json=body, headers={"Retry-After": "7"})
        )
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)
    _safe_error(caught.value, ErrorCode.RATE_LIMITED, 200)
    assert caught.value.retry_after is None


@pytest.mark.parametrize(
    ("status", "failure", "expected"),
    [
        (401, httpx.ReadTimeout, ErrorCode.KEY_REJECTED),
        (403, httpx.ReadError, ErrorCode.FORBIDDEN),
        (200, httpx.ReadTimeout, ErrorCode.TIMEOUT),
        (200, httpx.ReadError, ErrorCode.NETWORK_ERROR),
    ],
)
def test_stream_read_failures_preserve_received_status(
    status: int, failure: type[httpx.RequestError], expected: ErrorCode
) -> None:
    stream = BodyStream(b"{", failure(_KEY))
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(status, stream=stream))
    ) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.test_connection(_ENV)
        _safe_error(caught.value, expected, status)
        assert stream.closed
    assert stream.reads == 2


@pytest.mark.parametrize(
    "status,expected", [(200, ErrorCode.INVALID_RESPONSE), (401, ErrorCode.KEY_REJECTED)]
)
def test_unexpected_encoding_is_rejected_before_reading_the_body(
    status: int, expected: ErrorCode
) -> None:
    stream = BodyStream(b"Synthetic compressed bytes")

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Accept-Encoding"] == "identity"
        return httpx.Response(status, headers={"Content-Encoding": "gzip"}, stream=stream)

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.test_connection(_ENV)
        _safe_error(caught.value, expected, status)
        assert stream.closed
    assert stream.reads == 0


@pytest.mark.parametrize(
    ("status", "expected"),
    [(200, None), (200, ErrorCode.INVALID_RESPONSE), (401, ErrorCode.KEY_REJECTED)],
    ids=["at_limit", "over_limit", "unreadable_rejection"],
)
def test_streamed_body_stops_at_the_limit_and_closes(
    monkeypatch: pytest.MonkeyPatch, status: int, expected: ErrorCode | None
) -> None:
    body = b'{"data":{"is_management_key":false}}'
    monkeypatch.setattr("camlock._openrouter._MAX_BODY_BYTES", len(body))
    tail = () if expected is None else (b" ", httpx.ReadError("Body should already be closed"))
    stream = BodyStream(body[:4], body[4:], *tail)
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(status, stream=stream))
    ) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        if expected is None:
            client.test_connection(_ENV)
        else:
            with pytest.raises(CamlockError) as caught:
                client.test_connection(_ENV)
            _safe_error(caught.value, expected, status)
        assert stream.closed
    assert stream.reads == (2 if expected is None else 3)


@pytest.mark.parametrize("case", _CASES["embedded_errors"], ids=lambda case: case["name"])
def test_error_fields_override_apparently_successful_completions(case: dict[str, Any]) -> None:
    body = _chat_body()
    if case["field"] == "top_level":
        body["error"] = case["details"]
    elif case["field"] == "first_choice":
        body["choices"][0]["error"] = case["details"]
    else:
        body["choices"].append({"error": case["details"]})

    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=body))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)

    _safe_error(caught.value, ErrorCode(case["error"]), 200)


@pytest.mark.parametrize("case", _CASES["completion_choices"], ids=lambda case: case["name"])
def test_unsuccessful_choice_shapes(case: dict[str, Any]) -> None:
    body = {"model": _ACTUAL, "choices": [case["choice"]]}

    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=body))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)

    _safe_error(caught.value, ErrorCode(case["error"]), 200)


@pytest.mark.parametrize("case", _CASES["completion_responses"], ids=lambda case: case["name"])
def test_malformed_completion_envelope(case: dict[str, Any]) -> None:
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(case["status"], json=case["body"]))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)
        _safe_error(caught.value, ErrorCode(case["error"]), case["status"])


@pytest.mark.parametrize(
    "error_type,code",
    [(httpx.ConnectError, ErrorCode.NETWORK_ERROR), (httpx.ReadTimeout, ErrorCode.TIMEOUT)],
)
def test_transport_failures_disclose_no_raw_exception(
    error_type: type[httpx.RequestError], code: ErrorCode
) -> None:
    calls: list[str] = []

    def send(request: httpx.Request) -> httpx.Response:
        calls.append(request.method)
        raise error_type(_KEY, request=request)

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)

    _safe_error(caught.value, code)
    assert calls == ["POST"]


def test_invalid_json_in_a_provider_response_is_safe() -> None:
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, text=_KEY))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)

    _safe_error(caught.value, ErrorCode.INVALID_RESPONSE, 200)


def test_structured_completion_uses_the_locked_model_and_caller_schema(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    case = _CASES["structured"]
    schema = case["schema"]
    original = json.loads(json.dumps(schema))

    def unexpected_worker(*args: object) -> None:
        pytest.fail("Ordinary schemas should validate in process")

    monkeypatch.setattr("camlock._schema._validate_with_deadline", unexpected_worker)

    def send(request: httpx.Request) -> httpx.Response:
        payload = json.loads(request.content)
        assert payload["model"] == _PINNED
        assert payload["provider"] == {"require_parameters": True}
        assert payload["response_format"] == {
            "type": "json_schema",
            "json_schema": {"name": "camlock_response", "strict": True, "schema": original},
        }
        return httpx.Response(200, json=_chat_body(case["valid_text"]))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)

    assert completion == Completion(_PROVIDER, _ACTUAL, case["valid_text"], case["expected"])
    assert schema == original


@pytest.mark.parametrize(
    "case", _CASES["structured"]["invalid_text"], ids=lambda case: case["name"]
)
def test_invalid_structured_output_is_rejected_without_repair(case: dict[str, str]) -> None:
    calls: list[str] = []

    def send(request: httpx.Request) -> httpx.Response:
        calls.append(request.method)
        return httpx.Response(200, json=_chat_body(case["text"]))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "labels", _MESSAGES, schema=_CASES["structured"]["schema"])

    _safe_error(caught.value, ErrorCode.INVALID_STRUCTURED_OUTPUT, 200)
    assert calls == ["POST"]


@pytest.mark.parametrize(
    ("constraint", "value", "expected"),
    [
        ({"type": "number", "multipleOf": 0.01}, "0.29", 0.29),
        ({"type": "number", "multipleOf": 0.01}, "0.2900000000000000001", None),
        ({"type": "integer"}, "1.0000000000000000001", None),
        ({"type": "integer"}, "2.00", 2.0),
        ({"type": "number", "maximum": 0.3}, "0.3000000000000000001", None),
        ({"const": [0.29]}, "[0.2900000000000000001]", None),
        ({"type": "number", "multipleOf": 0.01}, str(10**310), 10**310),
        ({"type": "number"}, "1e-9999999999", None),
    ],
    ids=[
        "decimal_multiple",
        "fraction_beyond_rounding",
        "integer_beyond_rounding",
        "integral_decimal",
        "bound_beyond_rounding",
        "exact_nested_const",
        "oversized_quotient",
        "unsupported_exponent",
    ],
)
def test_structured_numbers_are_checked_before_public_float_rounding(
    constraint: dict[str, Any], value: str, expected: float | None
) -> None:
    schema = {"type": "object", "properties": {"value": constraint}}
    text = f'{{"value":{value}}}'
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=_chat_body(text)))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if expected is None:
            with pytest.raises(CamlockError) as caught:
                client.complete(_ENV, "labels", _MESSAGES, schema=schema)
            _safe_error(caught.value, ErrorCode.INVALID_STRUCTURED_OUTPUT, 200)
        else:
            completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)
            assert completion.text == text
            assert completion.parsed is not None
            assert completion.parsed["value"] == expected
            assert type(completion.parsed["value"]) is type(expected)


@pytest.mark.parametrize(
    ("value", "valid"),
    [
        ({"word": "draft", "label_primary": 0.29}, True),
        ({"word": "Draft", "label_primary": 0.29}, False),
        ({"word": "draft", "label_primary": 0.291}, False),
        ({"word": "draft", "unnamed": 0.29}, False),
    ],
    ids=["valid", "string_pattern", "property_pattern", "unmatched_property"],
)
def test_regex_worker_checks_patterns_and_exact_numbers(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path, value: dict[str, Any], valid: bool
) -> None:
    run_worker = subprocess.run
    worker_calls = 0

    def run(command: list[str], **kwargs: Any) -> subprocess.CompletedProcess[bytes]:
        nonlocal worker_calls
        worker_calls += 1
        assert str(tmp_path) not in json.loads(command[-1])
        assert not any(_KEY in part for part in command)
        assert _KEY.encode() not in kwargs["input"]
        assert kwargs["stdout"] == kwargs["stderr"] == subprocess.DEVNULL
        assert _ENV_NAME not in kwargs["env"]
        return run_worker(command, **kwargs)

    monkeypatch.setenv(_ENV_NAME, _KEY)
    monkeypatch.chdir(tmp_path)
    monkeypatch.syspath_prepend("")
    monkeypatch.setattr("camlock._schema.subprocess.run", run)
    schema = {
        "type": "object",
        "properties": {"word": {"type": "string", "pattern": "^[a-z]+$"}},
        "patternProperties": {"^label_": {"type": "number", "multipleOf": 0.01}},
        "additionalProperties": False,
    }
    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(200, json=_chat_body(json.dumps(value)))
        )
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if valid:
            assert client.complete(_ENV, "labels", _MESSAGES, schema=schema).parsed == value
        else:
            with pytest.raises(CamlockError) as caught:
                client.complete(_ENV, "labels", _MESSAGES, schema=schema)
            _safe_error(caught.value, ErrorCode.INVALID_STRUCTURED_OUTPUT, 200)
    assert worker_calls == 1


@pytest.mark.parametrize("referenced", [False, True], ids=["direct", "referenced"])
@pytest.mark.parametrize(
    "target",
    [
        {"properties": {"value": {"pattern": "^word$"}}},
        {"patternProperties": {"^value$": {"type": "string"}}},
    ],
    ids=["pattern", "pattern_properties"],
)
def test_regex_worker_is_terminated_at_its_deadline(
    monkeypatch: pytest.MonkeyPatch, target: dict[str, Any], referenced: bool
) -> None:
    schema = {"type": "object", **target}
    if referenced:
        schema = {"type": "object", "$ref": "#/default", "default": target}
    monkeypatch.setattr("camlock._schema._WORKER_ENTRY", "import time; time.sleep(10)")
    monkeypatch.setattr("camlock._schema._VALIDATION_TIMEOUT", 0.1)
    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(200, json=_chat_body('{"value":"word"}'))
        )
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "labels", _MESSAGES, schema=schema)
        _safe_error(caught.value, ErrorCode.TIMEOUT, 200)


def test_regex_worker_startup_failure_is_distinct_from_invalid_schema(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    schema = {"type": "object", "properties": {"value": {"pattern": "^word$"}}}
    monkeypatch.setattr("camlock._schema._WORKER_ENTRY", "raise SystemExit(1)")
    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(200, json=_chat_body('{"value":"word"}'))
        )
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "labels", _MESSAGES, schema=schema)
    _safe_error(caught.value, ErrorCode.VALIDATION_UNAVAILABLE, 200)


@pytest.mark.parametrize(
    "schema",
    [
        {"type": "object", "$ref": "https://schemas.example/remote.json"},
        {"type": "object", "$ref": "#/$defs/missing"},
        {"type": "object", "properties": {"unused": {"$ref": "#/$defs/missing"}}},
        {"type": "object", "$dynamicRef": "#missing-anchor"},
        {"type": "object", "default": 12, "$ref": "#/default"},
        {"type": "object", "default": {"type": "unknown"}, "$ref": "#/default"},
        {
            "type": "object",
            "$ref": "#/default",
            "default": {
                "$schema": "http://json-schema.org/draft-07/schema#",
                "type": "object",
                "dependencies": {"trigger": {"$ref": "#missing"}},
            },
        },
    ],
)
def test_unresolved_schema_references_fail_before_transport(
    monkeypatch: pytest.MonkeyPatch,
    schema: dict[str, Any],
) -> None:
    def unexpected_retrieval(*args: object, **kwargs: object) -> None:
        pytest.fail("Unexpected remote schema retrieval")

    monkeypatch.setattr("urllib.request.urlopen", unexpected_retrieval)
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "labels", _MESSAGES, schema=schema)

    _safe_error(caught.value, ErrorCode.INVALID_SCHEMA)


def test_schema_preflight_accepts_the_bundled_metaschema(monkeypatch: pytest.MonkeyPatch) -> None:
    schema = {"type": "object", "$ref": "https://json-schema.org/draft/2020-12/schema"}

    def unexpected_retrieval(*args: object, **kwargs: object) -> None:
        pytest.fail("Unexpected remote schema retrieval")

    monkeypatch.setattr("urllib.request.urlopen", unexpected_retrieval)
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=_chat_body("{}")))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)

    assert completion.parsed == {}


def test_schema_preflight_accepts_a_pointer_target_with_a_supported_dialect() -> None:
    schema = {
        "type": "object",
        "$ref": "#/default",
        "default": {
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "properties": {"items": {"prefixItems": [{"type": "string"}]}},
        },
    }
    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(200, json=_chat_body('{"items":["value"]}'))
        )
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)

    assert completion.parsed == {"items": ["value"]}


@pytest.mark.parametrize(
    ("items", "valid"), [(["value", 1.0], True), ([1, 1.0], False), (["value", 1.1], False)]
)
def test_schema_preflight_accepts_an_embedded_resource_with_the_same_dialect(
    items: list[Any], valid: bool
) -> None:
    schema = {
        "$schema": "https://json-schema.org/draft/2020-12/schema#",
        "$id": "https://schemas.example/root",
        "type": "object",
        "$ref": "record",
        "$defs": {
            "record": {
                "$id": "record",
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "properties": {"items": {"prefixItems": [{"type": "string"}, {"type": "integer"}]}},
            }
        },
    }

    def send(request: httpx.Request) -> httpx.Response:
        assert json.loads(request.content)["response_format"]["json_schema"]["schema"] == schema
        return httpx.Response(200, json=_chat_body(json.dumps({"items": items})))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if valid:
            completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)
            assert completion.parsed == {"items": items}
        else:
            with pytest.raises(CamlockError) as caught:
                client.complete(_ENV, "labels", _MESSAGES, schema=schema)
            _safe_error(caught.value, ErrorCode.INVALID_STRUCTURED_OUTPUT, 200)


def test_schema_preflight_accepts_embedded_ids_and_recursive_anchors() -> None:
    schema = {
        "$id": "https://schemas.example/root",
        "type": "object",
        "properties": {"node": {"$ref": "node"}},
        "$defs": {
            "node": {
                "$id": "node",
                "$dynamicAnchor": "branch",
                "type": "object",
                "properties": {"child": {"$dynamicRef": "#branch"}},
            },
        },
        "examples": [{"$ref": "#this-is-example-data"}],
    }
    with httpx.Client(
        transport=httpx.MockTransport(
            lambda _: httpx.Response(200, json=_chat_body('{"node":{"child":{}}}'))
        )
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)

    assert completion.parsed == {"node": {"child": {}}}


@pytest.mark.parametrize(
    "timeout",
    [0, -1, float("nan"), float("inf"), True, 10**1000],
    ids=["zero", "negative", "nan", "infinite", "boolean", "overflow"],
)
def test_invalid_timeouts_fail_before_transport(timeout: float) -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES, timeout=timeout)
    _safe_error(caught.value, ErrorCode.INVALID_REQUEST)


def test_socket_timeout_overflow_is_an_invalid_request(monkeypatch: pytest.MonkeyPatch) -> None:
    def fake_lookup(*args: object, **kwargs: object) -> list[tuple[object, ...]]:
        return [(socket.AF_INET, socket.SOCK_STREAM, socket.IPPROTO_TCP, "", ("127.0.0.1", 443))]

    def unexpected_connection(*args: object) -> None:
        pytest.fail("Unexpected socket connection")

    monkeypatch.setattr(socket, "getaddrinfo", fake_lookup)
    monkeypatch.setattr(socket.socket, "connect", unexpected_connection)
    client = Client(_TASKS, environ={_ENV_NAME: _KEY})

    with pytest.raises(CamlockError) as caught:
        client.complete(_ENV, "summary", _MESSAGES, timeout=1e99)
    _safe_error(caught.value, ErrorCode.INVALID_REQUEST)


@pytest.mark.parametrize(
    "schema",
    [
        {"type": "array"},
        {"type": "object", "required": "name"},
        {"type": "object", "default": float("inf")},
        {"type": "object", "$schema": "http://json-schema.org/draft-07/schema#"},
        {
            "type": "object",
            "$ref": "http://json-schema.org/draft-07/schema#/definitions/schemaArray",
        },
        {"type": "object", "$schema": "https://schemas.example/unknown"},
        {"type": "object", "properties": {1: {"type": "integer"}, "1": {"type": "string"}}},
        {
            "type": "object",
            "$defs": {
                "legacy": {
                    "$id": "legacy",
                    "$schema": "http://json-schema.org/draft-07/schema#",
                    "properties": {"items": {"items": [{"type": "string"}]}},
                }
            },
        },
        {
            "type": "object",
            "$ref": "#/default",
            "default": {
                "$schema": "http://json-schema.org/draft-04/schema#",
                "properties": {"value": {"type": "integer"}},
            },
        },
    ],
)
def test_invalid_schemas_fail_before_store_access_or_transport(schema: dict[str, Any]) -> None:
    store = MemoryStore(_KEY)
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=store, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_APP, "labels", _MESSAGES, schema=schema)
    _safe_error(caught.value, ErrorCode.INVALID_SCHEMA)
    assert store.actions == []


def test_task_settings_and_message_validation_precede_io() -> None:
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), http_client=transport)
        cases: list[tuple[Callable[[], object], ErrorCode]] = [
            (lambda: client.complete(_APP, "absent", _MESSAGES), ErrorCode.UNKNOWN_TASK),
            (lambda: client.complete(_APP, " ", _MESSAGES), ErrorCode.INVALID_TASK),
            (lambda: client.complete(_APP, "summary", ()), ErrorCode.INVALID_REQUEST),
            (
                lambda: client.complete(_APP, "summary", cast(Sequence[Message], ["message"])),
                ErrorCode.INVALID_REQUEST,
            ),
            (
                lambda: client.complete(cast(Settings, None), "summary", _MESSAGES),
                ErrorCode.INVALID_SETTINGS,
            ),
            (
                lambda: Client(iter((_TASKS[0], _TASKS[0])), http_client=transport),
                ErrorCode.INVALID_TASK,
            ),
        ]
        for operation, code in cases:
            with pytest.raises(CamlockError) as caught:
                operation()
            _safe_error(caught.value, code)


def test_client_snapshots_tasks_from_an_iterable() -> None:
    def consume(tasks: list[Task]) -> Iterator[Task]:
        yield from tasks

    tasks = list(_TASKS)
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=_chat_body()))
    ) as transport:
        client = Client(consume(tasks), environ={_ENV_NAME: _KEY}, http_client=transport)
        tasks.clear()
        assert client.complete(_ENV, "summary", _MESSAGES).text == "Synthetic answer"
