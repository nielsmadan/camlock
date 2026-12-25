import json
from decimal import Decimal
from pathlib import Path
from typing import Any

import httpx
import pytest
from conftest import (
    SENSITIVE_KEY,
    BrokenStore,
    MemoryStore,
    _fixture_response,
    _no_request,
    _safe_error,
)

from camlock import (
    AccountCreditsStatus,
    CamlockError,
    Client,
    Completion,
    CredentialSource,
    Embeddings,
    ErrorCode,
    Message,
    ModelInfo,
    ModelLevel,
    ModelPricing,
    Privacy,
    Provider,
    RankedDocument,
    Ranking,
    RequestKind,
    Settings,
    Task,
    Usage,
    providers,
)

_FIXTURE = Path(__file__).resolve().parents[2] / "spec" / "fixtures" / "vercel.json"
_CASES = json.loads(_FIXTURE.read_text(encoding="utf-8"))
_ENV_NAME = "AI_GATEWAY_API_KEY"
_OPENROUTER_ENV = "OPENROUTER_API_KEY"
_PROVIDER = Provider.VERCEL
_ENV = Settings(_PROVIDER, CredentialSource.ENVIRONMENT)
_APP = Settings(_PROVIDER, CredentialSource.APP_KEY)
_KEY = SENSITIVE_KEY
_PINNED = "example/pinned-model-v2"
_ACTUAL = "example/serving-model-v2"
_TASKS = (Task("summary", ModelLevel.SMALL), Task("labels", {_PROVIDER: _PINNED}))
_MESSAGES = (Message("system", "Keep it short."), Message("user", "Synthetic prompt"))
_CREDITS_URL = "https://ai-gateway.vercel.sh/v1/credits"
_CHAT_URL = "https://ai-gateway.vercel.sh/v1/chat/completions"
_EMBEDDINGS_URL = "https://ai-gateway.vercel.sh/v1/embeddings"
_RERANK_URL = "https://ai-gateway.vercel.sh/v1/rerank"
_MODELS_URL = "https://ai-gateway.vercel.sh/v1/models"
_CATALOG_MODEL = "example/chat-model"
_EMBED_TEXTS = ["Synthetic prompt one", "Synthetic prompt two"]
_RERANK_QUERY = "Synthetic prompt query"
_RERANK_DOCUMENTS = ["Synthetic prompt one", "Synthetic prompt two", "Synthetic prompt three"]


def _chat_body(text: str = "Synthetic answer") -> dict[str, Any]:
    return {
        "model": _ACTUAL,
        "choices": [{"finish_reason": "stop", "message": {"role": "assistant", "content": text}}],
    }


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


def _assert_timeout(request: httpx.Request, timeout: float) -> None:
    assert request.extensions["timeout"] == {
        name: timeout for name in ("connect", "read", "write", "pool")
    }


def _assert_keyless(request: httpx.Request, timeout: float) -> None:
    assert request.method == "GET"
    assert "Authorization" not in request.headers
    assert "Cookie" not in request.headers
    assert request.content == b""
    assert _KEY not in str(request.url)
    _assert_timeout(request, timeout)


def test_providers_metadata_lists_all_providers() -> None:
    entries = providers()
    assert [entry.provider for entry in entries] == [
        Provider.OPENROUTER,
        Provider.VERCEL,
        Provider.REQUESTY,
    ]
    vercel = entries[1]
    assert vercel.label == "Vercel AI Gateway"
    assert vercel.env_var == _ENV_NAME
    assert vercel.api_key_url == "https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys"


@pytest.mark.parametrize("case", _CASES["key_checks"], ids=lambda case: case["name"])
def test_key_checks(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return _fixture_response(case)

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.test_connection(_ENV)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            client.test_connection(_ENV)

    (request,) = requests
    assert (request.method, str(request.url)) == ("GET", _CREDITS_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    assert request.extensions["timeout"] == {
        name: 10.0 for name in ("connect", "read", "write", "pool")
    }


@pytest.mark.parametrize("case", _CASES["key_status_responses"], ids=lambda case: case["name"])
def test_key_status_responses(case: dict[str, Any]) -> None:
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
            expected = case["expected"]
            status = client.key_status(_ENV)
            assert status.kind == expected["kind"]
            assert status == AccountCreditsStatus(
                provider=_PROVIDER,
                balance=expected["balance"],
                total_used=expected["total_used"],
            )

    (request,) = requests
    assert (request.method, str(request.url)) == ("GET", _CREDITS_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    _assert_timeout(request, 10.0)


@pytest.mark.parametrize("case", _CASES["model_info_responses"], ids=lambda case: case["name"])
def test_model_info_responses(case: dict[str, Any]) -> None:
    arguments = {"model": _CATALOG_MODEL, "privacy": "standard", **case.get("arguments", {})}
    task = Task("catalog", {_PROVIDER: arguments["model"]}, privacy=arguments["privacy"])
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        if "list" not in case["responses"]:
            pytest.fail(f"Unexpected catalog request to {request.url}")
        return _fixture_response(case["responses"]["list"])

    with httpx.Client(
        transport=httpx.MockTransport(send),
        auth=("synthetic-user", _KEY),
        headers={"Authorization": f"Bearer {_KEY}"},
    ) as transport:
        client = Client(
            [task], environ={_ENV_NAME: _KEY}, key_store=BrokenStore(), http_client=transport
        )
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.model_info(_PROVIDER, "catalog")
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            info = client.model_info(_PROVIDER, "catalog")
            assert info == _catalog_info(case["expected"])

    assert len(requests) == len(case["responses"])
    for request in requests:
        assert str(request.url) == _MODELS_URL
        _assert_keyless(request, 10.0)


@pytest.mark.parametrize("case", _CASES["model_list_responses"], ids=lambda case: case["name"])
def test_model_list_responses(case: dict[str, Any]) -> None:
    arguments = {"privacy": "standard", **case["arguments"]}
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        if "list" not in case["responses"]:
            pytest.fail(f"Unexpected catalog request to {request.url}")
        return _fixture_response(case["responses"]["list"])

    with httpx.Client(
        transport=httpx.MockTransport(send),
        auth=("synthetic-user", _KEY),
        headers={"Authorization": f"Bearer {_KEY}"},
    ) as transport:
        client = Client(environ={_ENV_NAME: _KEY}, key_store=BrokenStore(), http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.list_models(_PROVIDER, arguments["kind"], privacy=arguments["privacy"])
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
            assert caught.value.retry_after == case.get("retry_after")
        else:
            result = client.list_models(_PROVIDER, arguments["kind"], privacy=arguments["privacy"])
            assert result == tuple(_catalog_info(expected) for expected in case["expected"])

    assert len(requests) == len(case["responses"])
    for request in requests:
        assert str(request.url) == _MODELS_URL
        _assert_keyless(request, 30.0)


@pytest.mark.parametrize(
    "case", _CASES["http_errors"], ids=lambda case: case.get("name", str(case["status"]))
)
def test_http_errors(case: dict[str, Any]) -> None:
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


@pytest.mark.parametrize("case", _CASES["completion_choices"], ids=lambda case: case["name"])
def test_completion_choices(case: dict[str, Any]) -> None:
    body = {"model": _ACTUAL, "choices": [case["choice"]]}
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=body))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)
    _safe_error(caught.value, ErrorCode(case["error"]), 200)


@pytest.mark.parametrize("case", _CASES["completion_responses"], ids=lambda case: case["name"])
def test_completion_responses(case: dict[str, Any]) -> None:
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: _fixture_response(case))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "summary", _MESSAGES)
    _safe_error(caught.value, ErrorCode(case["error"]), case["status"])


@pytest.mark.parametrize("case", _CASES["request_options"], ids=lambda case: case["name"])
def test_request_options(case: dict[str, Any]) -> None:
    sent: list[dict[str, Any]] = []
    privacy = Privacy(case.get("privacy", "standard"))
    task = Task("summary", ModelLevel.SMALL, privacy=privacy)
    store = MemoryStore({_PROVIDER: _KEY})

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", _CHAT_URL)
        sent.append(json.loads(request.content))
        return httpx.Response(200, json=_chat_body())

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([task], key_store=store, http_client=transport)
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


@pytest.mark.parametrize("case", _CASES["usage"], ids=lambda case: case["name"])
def test_usage(case: dict[str, Any]) -> None:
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


@pytest.mark.parametrize(
    ("privacy", "expected_options"),
    [
        (Privacy.STANDARD, None),
        (Privacy.NO_TRAINING, {"gateway": {"disallowPromptTraining": True}}),
        (Privacy.ZDR, {"gateway": {"zeroDataRetention": True}}),
    ],
)
def test_structured_completion(privacy: Privacy, expected_options: dict[str, Any] | None) -> None:
    case = _CASES["structured"]
    schema = case["schema"]
    task = Task("labels", {_PROVIDER: _PINNED}, privacy=privacy)

    def send(request: httpx.Request) -> httpx.Response:
        payload = json.loads(request.content)
        assert "provider" not in payload
        assert payload.get("providerOptions") == expected_options
        assert payload["response_format"] == {
            "type": "json_schema",
            "json_schema": {"name": "camlock_response", "strict": True, "schema": schema},
        }
        return httpx.Response(200, json=_chat_body(case["valid_text"]))

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        completion = client.complete(_ENV, "labels", _MESSAGES, schema=schema)
    assert completion == Completion(_PROVIDER, _ACTUAL, case["valid_text"], case["expected"])


@pytest.mark.parametrize(
    "case", _CASES["structured"]["invalid_text"], ids=lambda case: case["name"]
)
def test_structured_invalid_text(case: dict[str, str]) -> None:
    with httpx.Client(
        transport=httpx.MockTransport(lambda _: httpx.Response(200, json=_chat_body(case["text"])))
    ) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "labels", _MESSAGES, schema=_CASES["structured"]["schema"])
    _safe_error(caught.value, ErrorCode.INVALID_STRUCTURED_OUTPUT, 200)


@pytest.mark.parametrize("case", _CASES["embedding_responses"], ids=lambda case: case["name"])
def test_embedding_responses(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return _fixture_response(case)

    arguments = case.get("arguments", {})
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(_TASKS, environ={_ENV_NAME: _KEY}, http_client=transport)
        if "error" in case:
            with pytest.raises(CamlockError) as caught:
                client.embed(_ENV, "labels", _EMBED_TEXTS, **arguments)
            _safe_error(caught.value, ErrorCode(case["error"]), case["status"])
        else:
            expected = case["expected"]
            usage = expected["usage"]
            assert client.embed(_ENV, "labels", _EMBED_TEXTS, **arguments) == Embeddings(
                _PROVIDER,
                case["body"]["model"],
                tuple(tuple(vector) for vector in expected["vectors"]),
                expected["dimensions"],
                None if usage is None else Usage(**usage),
            )

    (request,) = requests
    assert (request.method, str(request.url)) == ("POST", _EMBEDDINGS_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    _assert_timeout(request, 60.0)
    assert json.loads(request.content) == {
        "model": _PINNED,
        "input": _EMBED_TEXTS,
        "encoding_format": "base64",
        **arguments,
    }


@pytest.mark.parametrize("case", _CASES["rerank_responses"], ids=lambda case: case["name"])
def test_rerank_responses(case: dict[str, Any]) -> None:
    requests: list[httpx.Request] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append(request)
        return _fixture_response(case)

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
            usage = expected["usage"]
            assert client.rerank(
                _ENV, "labels", query=_RERANK_QUERY, documents=_RERANK_DOCUMENTS, **arguments
            ) == Ranking(
                _PROVIDER,
                expected["model"],
                tuple(RankedDocument(**item) for item in expected["results"]),
                None if usage is None else Usage(**usage),
            )

    (request,) = requests
    assert (request.method, str(request.url)) == ("POST", _RERANK_URL)
    assert request.headers["Authorization"] == f"Bearer {_KEY}"
    _assert_timeout(request, 30.0)
    sent = {
        "model": _PINNED,
        "query": _RERANK_QUERY,
        "documents": _RERANK_DOCUMENTS,
        "return_documents": False,
    }
    if "top_n" in arguments:
        sent["top_n"] = min(arguments["top_n"], len(_RERANK_DOCUMENTS))
    assert json.loads(request.content) == sent


def _call_unsupported(
    client: Client,
    settings: Settings,
    op: str,
    *,
    task: str,
    schema: dict[str, Any] | None = None,
) -> None:
    if op == "decide":
        client.decide(settings, task, state="", questions={})
    elif op == "choose":
        client.choose(settings, task, state="", instructions="", options={})
    elif op == "submit_batch":
        client.submit_batch(settings, task, [], schema=schema)
    elif op == "batch_status":
        client.batch_status(settings, "")
    elif op == "batch_results":
        client.batch_results(settings, "", schema=schema)
    elif op == "cancel_batch":
        client.cancel_batch(settings, "")
    elif op == "delete_batch":
        client.delete_batch(settings, "")
    else:
        pytest.fail(f"Unknown operation {op}")


@pytest.mark.parametrize("case", _CASES["unsupported_operations"], ids=lambda case: case["name"])
def test_unsupported_operations_fail_before_store_schema_or_network(case: dict[str, Any]) -> None:
    op = case["operation"]
    invalid_schema = {"type": "invalid"}
    invalid_settings: Any = None
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(_TASKS, key_store=BrokenStore(), environ={}, http_client=transport)
        with pytest.raises(CamlockError) as invalid:
            _call_unsupported(
                client, invalid_settings, op, task="missing-task", schema=invalid_schema
            )
        _safe_error(invalid.value, ErrorCode.INVALID_SETTINGS)

        with pytest.raises(CamlockError) as caught:
            _call_unsupported(client, _APP, op, task="missing-task", schema=invalid_schema)
    _safe_error(caught.value, ErrorCode(case["error"]))


def test_environment_keys_are_isolated_per_provider() -> None:
    seen: list[tuple[str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        seen.append((str(request.url), request.headers["Authorization"]))
        if "openrouter.ai" in str(request.url):
            return httpx.Response(200, json={"data": {"is_management_key": False}})
        return httpx.Response(200, json={"balance": "1.0"})

    environment = {
        _OPENROUTER_ENV: "synthetic-openrouter-env-key",
        _ENV_NAME: "synthetic-vercel-env-key",
    }
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ=environment, http_client=transport)
        client.test_connection(Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT))
        client.test_connection(_ENV)

    assert seen == [
        ("https://openrouter.ai/api/v1/key", "Bearer synthetic-openrouter-env-key"),
        (_CREDITS_URL, "Bearer synthetic-vercel-env-key"),
    ]


def test_openrouter_only_pinned_task_fails_on_vercel() -> None:
    task = Task("or_only", {Provider.OPENROUTER: "example/openrouter-only"})
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            client.complete(_ENV, "or_only", _MESSAGES)
    _safe_error(caught.value, ErrorCode.INVALID_TASK)


@pytest.mark.parametrize(
    ("privacy", "expected_options"),
    [
        (Privacy.NO_TRAINING, {"gateway": {"disallowPromptTraining": True}}),
        (Privacy.ZDR, {"gateway": {"zeroDataRetention": True}}),
    ],
)
def test_privacy_options_apply_to_embed_and_rerank(
    privacy: Privacy, expected_options: dict[str, Any]
) -> None:
    sent: list[dict[str, Any]] = []

    def send(request: httpx.Request) -> httpx.Response:
        sent.append(json.loads(request.content))
        if str(request.url) == _EMBEDDINGS_URL:
            return httpx.Response(200, json={"model": _ACTUAL, "data": [{"embedding": [0.5]}]})
        return httpx.Response(200, json={"results": [{"index": 0, "relevance_score": 0.5}]})

    task = Task("private", {_PROVIDER: _PINNED}, privacy=privacy)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([task], environ={_ENV_NAME: _KEY}, http_client=transport)
        client.embed(_ENV, "private", ["text"])
        client.rerank(_ENV, "private", query="q", documents=["doc"])

    assert all("provider" not in body for body in sent)
    assert [body["providerOptions"] for body in sent] == [expected_options, expected_options]
