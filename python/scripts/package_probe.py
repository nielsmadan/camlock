import base64
import json
import os
import runpy
import struct
import subprocess
import sys
from collections.abc import Iterator
from contextlib import contextmanager, nullcontext, redirect_stdout
from decimal import Decimal
from functools import partial
from hashlib import sha256
from importlib import import_module
from importlib.metadata import distribution
from importlib.util import find_spec
from io import StringIO
from pathlib import Path
from types import ModuleType, SimpleNamespace
from typing import Any, assert_type
from unittest.mock import patch

import httpx

import camlock
from camlock import (
    AccountCreditsStatus,
    BatchCounts,
    BatchJob,
    BatchRequest,
    BatchResult,
    BatchResultsPage,
    BatchStatus,
    CamlockError,
    Choice,
    Client,
    ConnectionStatus,
    CredentialSource,
    Decision,
    Embeddings,
    ErrorCode,
    KeyLimitStatus,
    KeyringStore,
    KeyStatus,
    KeyStore,
    Message,
    ModelInfo,
    ModelLevel,
    Privacy,
    Provider,
    RankedDocument,
    Ranking,
    RequestKind,
    Settings,
    Task,
    Usage,
)

ENV_KEY = "synthetic-environment-key"
VERCEL_ENV_KEY = "synthetic-vercel-environment-key"
REQUESTY_ENV_KEY = "synthetic-requesty-environment-key"
APP_KEY = "synthetic-dedicated-key"
KEY_URL = "https://openrouter.ai/api/v1/key"
CHAT_URL = "https://openrouter.ai/api/v1/chat/completions"
VERCEL_CREDITS_URL = "https://ai-gateway.vercel.sh/v1/credits"
VERCEL_CHAT_URL = "https://ai-gateway.vercel.sh/v1/chat/completions"
REQUESTY_MODELS_URL = "https://router.requesty.ai/v1/models"
REQUESTY_CHAT_URL = "https://router.requesty.ai/v1/chat/completions"
DECISIONS_URL = "https://openrouter.ai/api/alpha/decisions"
EMBEDDINGS_URL = "https://openrouter.ai/api/v1/embeddings"
RERANK_URL = "https://openrouter.ai/api/v1/rerank"
MODEL_URL = "https://openrouter.ai/api/v1/model"
MODELS_URL = "https://openrouter.ai/api/v1/models"
ZDR_URL = "https://openrouter.ai/api/v1/endpoints/zdr"
LABEL = {"label": {"category": "billing", "reason": "Duplicate charge"}}
EXAMPLE = "example_cli.py"
APP_CONFIG = {"ai": "codex", "appearance": {"theme": "dark"}}


def check_install(*, with_keyring: bool) -> None:
    installed = distribution("camlock")
    module = Path(camlock.__file__).resolve()
    assert module.is_relative_to(Path(sys.prefix).resolve())
    installed_module = installed.locate_file("camlock/__init__.py")
    assert isinstance(installed_module, Path) and module == installed_module.resolve()
    assert module.with_name("py.typed").is_file()
    assert assert_type(camlock.REJECTS_DUPLICATE_JSON_KEYS, bool) is True
    assert any(
        path.as_posix().endswith(".dist-info/licenses/LICENSE") for path in installed.files or ()
    )
    assert (find_spec("keyring") is not None) == with_keyring


def run_example(config: Path, *args: str, stdin: str = "") -> str:
    with (
        redirect_stdout(StringIO()) as output,
        patch.object(sys, "argv", [EXAMPLE, "--config", str(config), *args]),
        patch.object(sys, "stdin", StringIO(stdin)),
    ):
        try:
            runpy.run_path(EXAMPLE, run_name="__main__")
        except SystemExit as exit:
            assert exit.code == 0, output.getvalue()
        else:
            raise AssertionError("Example did not exit through its script entry point.")
    return output.getvalue()


def check_settings(config: Path, source: CredentialSource) -> Settings:
    settings = Settings(Provider.OPENROUTER, source)
    contents = json.loads(config.read_text(encoding="utf-8"))
    assert contents == {**APP_CONFIG, "ai_connection": settings.to_mapping()}
    return settings


def check_example() -> None:
    requests: list[tuple[str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((request.method, str(request.url)))
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        if request.method == "GET":
            assert str(request.url) == KEY_URL
            return httpx.Response(200, json={"data": {"is_management_key": False}})
        assert (request.method, str(request.url)) == ("POST", CHAT_URL)
        payload = json.loads(request.content)
        if payload["model"] == "openai/gpt-5.6-luna":
            content = "Synthetic summary."
        else:
            assert payload["model"] == "openai/gpt-5.6-terra"
            json_schema = payload["response_format"]["json_schema"]
            assert json_schema["strict"] is True
            schema = json_schema["schema"]
            assert schema["required"] == ["label"]
            assert schema["additionalProperties"] is False
            label_schema = schema["properties"]["label"]
            assert label_schema["required"] == ["category", "reason"]
            assert label_schema["additionalProperties"] is False
            content = json.dumps(LABEL)
        return httpx.Response(
            200,
            json={
                "model": payload["model"],
                "choices": [{"finish_reason": "stop", "message": {"content": content}}],
            },
        )

    config = Path("example.json")
    config.unlink(missing_ok=True)
    client_factory = partial(httpx.Client, transport=httpx.MockTransport(send))
    with patch.object(httpx, "Client", side_effect=client_factory):
        assert "The AI connection is unconfigured." in run_example(config, "status")
        run_example(config, "configure", stdin="openrouter\nyes\n")
        settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
        assert json.loads(config.read_text(encoding="utf-8")) == {
            "ai_connection": settings.to_mapping()
        }
        config.write_text(json.dumps(APP_CONFIG), encoding="utf-8")
        output = run_example(config, "configure", stdin="openrouter\nyes\n")
        assert "Use OPENROUTER_API_KEY and test the connection?" in output
        assert "OpenRouter accepted the API key. Connection configured." in output
        check_settings(config, CredentialSource.ENVIRONMENT)
        assert run_example(config, "status").splitlines() == [
            "Provider openrouter",
            "Credential source environment",
            "API key available.",
        ]
        assert run_example(config, "test").strip() == "OpenRouter accepted the API key."
        assert run_example(config, "complete", "summary").strip() == "Synthetic summary."
        assert json.loads(run_example(config, "complete", "label")) == LABEL

    assert requests == [("GET", KEY_URL)] * 3 + [("POST", CHAT_URL)] * 2


def check_decision() -> None:
    model = "example/decision-model"
    state = "The invoice is past due."
    instructions = "Is the invoice overdue?"

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", DECISIONS_URL)
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        assert json.loads(request.content) == {
            "model": model,
            "state": state,
            "questions": {"overdue": {"type": "noul", "instructions": instructions}},
        }
        return httpx.Response(
            200,
            json={
                "model": "example/serving-decision-model",
                "answers": {"overdue": {"type": "noul", "noul": 0.93}},
                "usage": {"input_tokens": 10, "output_tokens": 0, "cost": 0.0001},
            },
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([Task("review", {Provider.OPENROUTER: model})], http_client=transport)
        decision = assert_type(
            client.decide(settings, "review", state=state, questions={"overdue": instructions}),
            Decision,
        )
    assert decision.model == "example/serving-decision-model"
    assert assert_type(decision.answers["overdue"], float) == 0.93
    assert decision.usage == Usage(10, 0, None, 0.0001)
    assert "camlock._schema" not in sys.modules
    assert "jsonschema" not in sys.modules


def check_choice() -> None:
    model = "example/decision-model"
    state = "The invoice is past due."
    instructions = "Which team owns this?"
    options = {"billing": "Money questions", "support": "Everything else"}

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", DECISIONS_URL)
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        assert json.loads(request.content) == {
            "model": model,
            "state": state,
            "questions": {
                "choice": {"type": "choice", "instructions": instructions, "criteria": options}
            },
        }
        return httpx.Response(
            200,
            json={
                "model": "example/serving-decision-model",
                "answers": {
                    "choice": {
                        "type": "choice",
                        "choice": "billing",
                        "probabilities": {"support": 0.25, "billing": 0.75},
                    }
                },
                "usage": {"input_tokens": 10, "output_tokens": 2, "cost": 0.0001},
            },
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([Task("route", {Provider.OPENROUTER: model})], http_client=transport)
        choice = assert_type(
            client.choose(
                settings, "route", state=state, instructions=instructions, options=options
            ),
            Choice,
        )
    assert choice.model == "example/serving-decision-model"
    assert choice.winner == "billing"
    assert assert_type(choice.probabilities["billing"], float) == 0.75
    assert list(choice.probabilities) == ["billing", "support"]
    assert choice.usage == Usage(10, 2, None, 0.0001)
    assert "camlock._schema" not in sys.modules
    assert "jsonschema" not in sys.modules


def check_embedding() -> None:
    model = "example/embedding-model"
    texts = ["first", "second"]
    vectors = [[0.5, -0.25], [1.0, 2.0]]

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", EMBEDDINGS_URL)
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        assert json.loads(request.content) == {
            "model": model,
            "input": texts,
            "encoding_format": "base64",
            "dimensions": 2,
        }
        return httpx.Response(
            200,
            json={
                "model": "example/serving-embedding-model",
                "data": [
                    {
                        "index": index,
                        "embedding": base64.b64encode(struct.pack("<2f", *vector)).decode(),
                    }
                    for index, vector in enumerate(vectors)
                ],
                "usage": {"prompt_tokens": 6, "total_tokens": 6, "cost": 0.0001},
            },
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([Task("embed", {Provider.OPENROUTER: model})], http_client=transport)
        embeddings = assert_type(client.embed(settings, "embed", texts, dimensions=2), Embeddings)
    assert embeddings.model == "example/serving-embedding-model"
    assert embeddings.dimensions == 2
    assert assert_type(embeddings.vectors[0][0], float) == 0.5
    assert embeddings.vectors == ((0.5, -0.25), (1.0, 2.0))
    assert embeddings.usage == Usage(6, None, None, 0.0001)
    assert "camlock._schema" not in sys.modules
    assert "jsonschema" not in sys.modules


def check_rerank() -> None:
    model = "example/rerank-model"
    documents = ["first", "second", "third"]

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", RERANK_URL)
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        assert json.loads(request.content) == {
            "model": model,
            "query": "query",
            "documents": documents,
            "top_n": 2,
        }
        return httpx.Response(
            200,
            json={
                "model": "example/serving-rerank-model",
                "results": [
                    {"index": 0, "relevance_score": 0.25},
                    {"index": 2, "relevance_score": 0.75},
                ],
                "usage": {"total_tokens": 9, "cost": 0.0001},
            },
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([Task("rank", {Provider.OPENROUTER: model})], http_client=transport)
        ranking = assert_type(
            client.rerank(settings, "rank", query="query", documents=documents, top_n=2),
            Ranking,
        )
    assert ranking.model == "example/serving-rerank-model"
    assert assert_type(ranking.results[0], RankedDocument) == RankedDocument(2, 0.75)
    assert ranking.results[1].index == 0
    assert ranking.usage == Usage(9, None, None, 0.0001)
    assert "camlock._schema" not in sys.modules
    assert "jsonschema" not in sys.modules


def check_privacy() -> None:
    model = "example/decision-model"
    task = Task("private-review", {Provider.OPENROUTER: model}, privacy=Privacy.ZDR)
    assert assert_type(task.privacy, Privacy) is Privacy.ZDR

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", DECISIONS_URL)
        assert json.loads(request.content) == {
            "model": model,
            "state": "Synthetic prompt",
            "questions": {"review": {"type": "noul", "instructions": "Synthetic prompt"}},
            "provider": {"zdr": True},
        }
        return httpx.Response(
            200, json={"model": model, "answers": {"review": {"type": "noul", "noul": 0.5}}}
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([task], http_client=transport)
        decision = client.decide(
            settings, task.name, state="Synthetic prompt", questions={"review": "Synthetic prompt"}
        )
    assert decision.answers == {"review": 0.5}


def check_key_status() -> None:
    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("GET", KEY_URL)
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        return httpx.Response(
            200,
            json={
                "data": {
                    "is_management_key": False,
                    "limit": 5,
                    "limit_remaining": 3.82,
                    "limit_reset": "daily",
                    "usage": 145.5,
                }
            },
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        status = assert_type(Client(http_client=transport).key_status(settings), KeyStatus)
    assert isinstance(status, KeyLimitStatus)
    assert status == KeyLimitStatus(Provider.OPENROUTER, 5.0, 3.82, "daily", 145.5, None)


def check_vercel() -> None:
    requests: list[tuple[str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((request.method, str(request.url)))
        assert request.headers["Authorization"] == f"Bearer {VERCEL_ENV_KEY}"
        if request.method == "GET":
            assert str(request.url) == VERCEL_CREDITS_URL
            return httpx.Response(200, json={"balance": "12.50", "total_used": "3.25"})
        assert (request.method, str(request.url)) == ("POST", VERCEL_CHAT_URL)
        payload = json.loads(request.content)
        content = (
            "Vercel summary." if payload["model"] == "openai/gpt-5.6-luna" else json.dumps(LABEL)
        )
        return httpx.Response(
            200,
            json={
                "model": payload["model"],
                "choices": [{"finish_reason": "stop", "message": {"content": content}}],
            },
        )

    config = Path("vercel.json")
    config.write_text(json.dumps(APP_CONFIG), encoding="utf-8")
    client_factory = partial(httpx.Client, transport=httpx.MockTransport(send))
    with patch.object(httpx, "Client", side_effect=client_factory):
        output = run_example(config, "configure", stdin="vercel\nyes\n")
        assert "Use AI_GATEWAY_API_KEY and test the connection?" in output
        assert "Vercel AI Gateway accepted the API key. Connection configured." in output
        vercel_settings = Settings(Provider.VERCEL, CredentialSource.ENVIRONMENT)
        assert json.loads(config.read_text(encoding="utf-8")) == {
            **APP_CONFIG,
            "ai_connection": vercel_settings.to_mapping(),
        }
        assert run_example(config, "status").splitlines() == [
            "Provider vercel",
            "Credential source environment",
            "API key available.",
        ]
        assert run_example(config, "test").strip() == "Vercel AI Gateway accepted the API key."
        assert run_example(config, "complete", "summary").strip() == "Vercel summary."
        assert json.loads(run_example(config, "complete", "label")) == LABEL

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        status = assert_type(Client(http_client=transport).key_status(vercel_settings), KeyStatus)
    assert isinstance(status, AccountCreditsStatus)
    assert status == AccountCreditsStatus(Provider.VERCEL, 12.5, 3.25)
    assert requests == [("GET", VERCEL_CREDITS_URL)] * 2 + [("POST", VERCEL_CHAT_URL)] * 2 + [
        ("GET", VERCEL_CREDITS_URL)
    ]


def check_requesty() -> None:
    requests: list[tuple[str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((request.method, str(request.url)))
        assert request.headers["Authorization"] == f"Bearer {REQUESTY_ENV_KEY}"
        if request.method == "GET":
            assert str(request.url) == REQUESTY_MODELS_URL
            return httpx.Response(200, json={"data": [{"id": "openai/gpt-5.6-luna"}]})
        assert (request.method, str(request.url)) == ("POST", REQUESTY_CHAT_URL)
        payload = json.loads(request.content)
        content = (
            "Requesty summary." if payload["model"] == "openai/gpt-5.6-luna" else json.dumps(LABEL)
        )
        return httpx.Response(
            200,
            json={
                "model": payload["model"],
                "choices": [{"finish_reason": "stop", "message": {"content": content}}],
            },
        )

    config = Path("requesty.json")
    config.write_text(json.dumps(APP_CONFIG), encoding="utf-8")
    client_factory = partial(httpx.Client, transport=httpx.MockTransport(send))
    with patch.object(httpx, "Client", side_effect=client_factory):
        output = run_example(config, "configure", stdin="requesty\nyes\n")
        assert "Use REQUESTY_API_KEY and test the connection?" in output
        assert "Requesty accepted the API key. Connection configured." in output
        requesty_settings = Settings(Provider.REQUESTY, CredentialSource.ENVIRONMENT)
        assert json.loads(config.read_text(encoding="utf-8")) == {
            **APP_CONFIG,
            "ai_connection": requesty_settings.to_mapping(),
        }
        assert run_example(config, "status").splitlines() == [
            "Provider requesty",
            "Credential source environment",
            "API key available.",
        ]
        assert run_example(config, "test").strip() == "Requesty accepted the API key."
        assert run_example(config, "complete", "summary").strip() == "Requesty summary."
        assert json.loads(run_example(config, "complete", "label")) == LABEL

    assert requests == [("GET", REQUESTY_MODELS_URL)] * 2 + [("POST", REQUESTY_CHAT_URL)] * 2


def check_catalog() -> None:
    model = "example/embedding-model"
    entry = {
        "id": model,
        "name": "Example: Embedding Model",
        "context_length": 8192,
        "pricing": {"prompt": "0.00000002", "completion": "0"},
        "supported_parameters": [],
        "endpoints": ["/api/v1/embeddings"],
    }
    responses = {
        f"{MODEL_URL}/{model}": {"data": entry},
        f"{MODELS_URL}?output_modalities=embeddings": {
            "data": [entry, {**entry, "id": "example/retained-model"}]
        },
        ZDR_URL: {
            "data": [
                {"model_id": model, "safety_retention": False},
                {"model_id": "example/retained-model", "safety_retention": True},
            ]
        },
    }
    urls: list[str] = []

    def send(request: httpx.Request) -> httpx.Response:
        urls.append(str(request.url))
        assert request.method == "GET"
        assert "Authorization" not in request.headers
        return httpx.Response(200, json=responses[str(request.url)])

    task = Task("search-index", {Provider.OPENROUTER: model}, privacy=Privacy.ZDR)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client([task], http_client=transport)
        info = assert_type(client.model_info(Provider.OPENROUTER, task.name), ModelInfo)
        models = client.list_models(Provider.OPENROUTER, RequestKind.EMBEDDING, privacy=Privacy.ZDR)
    assert_type(models, tuple[ModelInfo, ...])
    assert assert_type(info.pricing.prompt, Decimal | None) == Decimal("0.00000002")
    assert info.request_kinds == {RequestKind.EMBEDDING}
    assert info.zdr_available is True and info.structured_output is False
    assert models == (info,)
    assert urls == [
        f"{MODEL_URL}/{model}",
        ZDR_URL,
        f"{MODELS_URL}?output_modalities=embeddings",
        ZDR_URL,
    ]
    assert "camlock._schema" not in sys.modules


def check_schema_worker() -> None:
    schema = {"type": "object", "properties": {"label": {"pattern": "^[a-z]+$"}}}
    result = {"label": "billing"}

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("POST", CHAT_URL)
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        return httpx.Response(
            200,
            json={
                "model": "example/model",
                "choices": [{"finish_reason": "stop", "message": {"content": json.dumps(result)}}],
            },
        )

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with (
        httpx.Client(transport=httpx.MockTransport(send)) as transport,
        patch("camlock._schema.subprocess.run", wraps=subprocess.run) as run_worker,
    ):
        client = Client([Task("label", ModelLevel.SMALL)], http_client=transport)
        assert (
            client.complete(settings, "label", [Message("user", "Label")], schema=schema).parsed
            == result
        )
        assert run_worker.call_count == 1


def check_batch() -> None:
    model = "example/batch-model"
    batch_id = "batch_probe"
    valid_text = json.dumps({"label": {"category": "billing", "reason": "Duplicate charge"}})
    schema = {
        "type": "object",
        "properties": {
            "label": {
                "type": "object",
                "properties": {"category": {"type": "string"}, "reason": {"type": "string"}},
                "required": ["category", "reason"],
                "additionalProperties": False,
            }
        },
        "required": ["label"],
        "additionalProperties": False,
    }
    steps: list[tuple[str, str]] = []

    def send(request: httpx.Request) -> httpx.Response:
        assert request.headers["Authorization"] == f"Bearer {ENV_KEY}"
        steps.append((request.method, request.url.path))
        if request.method == "POST" and request.url.path == "/api/v1/batches":
            payload = json.loads(request.content)
            assert list(payload) == ["endpoint", "model", "requests"]
            assert payload["endpoint"] == "/v1/chat/completions"
            assert payload["model"] == model
            assert "provider" not in payload
            (entry,) = payload["requests"]
            assert entry["custom_id"] == "invoice-1"
            assert entry["body"]["response_format"]["json_schema"]["schema"] == schema
            return httpx.Response(202, json={"id": batch_id, "status": "validating"})
        if request.method == "GET" and request.url.path == f"/api/v1/batches/{batch_id}":
            return httpx.Response(
                200,
                json={
                    "id": batch_id,
                    "status": "completed",
                    "model": model,
                    "request_counts": {"total": 1, "completed": 1, "failed": 0},
                    "created_at": 1700000000,
                    "finalized_at": 1700000100,
                },
            )
        if request.method == "GET" and request.url.path == f"/api/v1/batches/{batch_id}/results":
            assert request.url.params.get("cursor") == "cursor-1"
            assert request.url.params.get("limit") == "100"
            return httpx.Response(
                200,
                json={
                    "data": [
                        {
                            "custom_id": "invoice-1",
                            "response": {
                                "status_code": 200,
                                "body": {
                                    "model": "example/serving-batch-model",
                                    "choices": [
                                        {
                                            "finish_reason": "stop",
                                            "message": {
                                                "role": "assistant",
                                                "content": valid_text,
                                            },
                                        }
                                    ],
                                    "usage": {
                                        "prompt_tokens": 12,
                                        "completion_tokens": 7,
                                        "cost": 0.0002,
                                    },
                                },
                            },
                            "error": None,
                        },
                        {
                            "custom_id": "invoice-2",
                            "response": None,
                            "error": {"code": 500, "message": "synthetic provider failure"},
                        },
                    ],
                    "has_more": False,
                    "next_cursor": None,
                },
            )
        if request.method == "POST" and request.url.path == f"/api/v1/batches/{batch_id}/cancel":
            return httpx.Response(200, json={"id": batch_id, "status": "cancelling"})
        if request.method == "DELETE" and request.url.path == f"/api/v1/batches/{batch_id}":
            return httpx.Response(
                200,
                json={
                    "id": batch_id,
                    "object": "batch",
                    "deletion": {
                        "openrouter": "deleted",
                        "upstream": {"provider": "OpenAI", "status": "unsupported"},
                    },
                },
            )
        raise AssertionError(f"Unexpected batch request to {request.url}")

    settings = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(
            [Task("invoice-labels", {Provider.OPENROUTER: model})], http_client=transport
        )
        job = assert_type(
            client.submit_batch(
                settings,
                "invoice-labels",
                [BatchRequest("invoice-1", [Message("user", "Synthetic prompt")])],
                schema=schema,
            ),
            BatchJob,
        )
        assert job.status is BatchStatus.PENDING
        assert assert_type(job.id, str) == batch_id
        status = assert_type(client.batch_status(settings, batch_id), BatchJob)
        assert status.status is BatchStatus.COMPLETED
        assert status.status.is_terminal
        assert assert_type(status.counts, BatchCounts | None) is not None
        assert status.counts is not None and status.counts.total == 1
        page = assert_type(
            client.batch_results(settings, batch_id, schema=schema, cursor="cursor-1", limit=100),
            BatchResultsPage,
        )
        assert page.has_more is False
        first, second = page.results
        assert assert_type(first, BatchResult).id == "invoice-1"
        assert first.error is None
        assert first.completion is not None
        assert first.completion.parsed == LABEL
        assert first.completion.model == "example/serving-batch-model"
        assert first.completion.usage == Usage(12, 7, None, 0.0002)
        assert second.completion is None
        assert second.error is ErrorCode.PROVIDER_ERROR
        cancelling = assert_type(client.cancel_batch(settings, batch_id), BatchJob)
        assert cancelling.status is BatchStatus.CANCELLING
        assert not cancelling.status.is_terminal
        client.delete_batch(settings, batch_id)
    assert steps == [
        ("POST", "/api/v1/batches"),
        ("GET", f"/api/v1/batches/{batch_id}"),
        ("GET", f"/api/v1/batches/{batch_id}/results"),
        ("POST", f"/api/v1/batches/{batch_id}/cancel"),
        ("DELETE", f"/api/v1/batches/{batch_id}"),
    ]


def check_keyring() -> None:
    authorizations: list[str] = []

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, str(request.url)) == ("GET", KEY_URL)
        authorizations.append(request.headers["Authorization"])
        return httpx.Response(200, json={"data": {"is_management_key": False}})

    config = Path("dedicated.json")
    config.write_text(json.dumps(APP_CONFIG), encoding="utf-8")
    client_factory = partial(httpx.Client, transport=httpx.MockTransport(send))
    with (
        patch.object(httpx, "Client", side_effect=client_factory),
        patch("camlock.cli._read_terminal_secret", return_value=APP_KEY) as read_secret,
    ):
        output = run_example(config, "configure", stdin="openrouter\nno\nyes\n")
        assert "OpenRouter accepted the API key. Connection configured." in output
        read_secret.assert_called_once_with("Dedicated app key (Enter to cancel): ")
        settings = check_settings(config, CredentialSource.APP_KEY)
        assert run_example(config, "status").splitlines() == [
            "Provider openrouter",
            "Credential source app_key",
            "API key available.",
        ]
        assert run_example(config, "test").strip() == "OpenRouter accepted the API key."

    assert authorizations == [f"Bearer {APP_KEY}"] * 2
    store: KeyStore = KeyringStore("camlock-example")
    assert store.get_key(Provider.OPENROUTER) == APP_KEY
    assert assert_type(Client(key_store=store).status(settings), ConnectionStatus).key_available


def check_windows_credential_slot() -> None:
    class MissingCredential(Exception):
        winerror = 1168
        funcname = "CredRead"

    app_id = "windows-synthetic-app"
    target = f"camlock:{sha256(app_id.encode()).hexdigest()}"
    vercel_target = f"{target}:vercel"
    alias = f"openrouter@{target}"
    vault: dict[str, tuple[str, str]] = {
        target: ("openrouter", "synthetic-primary"),
        alias: ("openrouter", "synthetic-stale"),
    }
    reads: list[str] = []
    writes: list[str] = []
    authorizations: list[str] = []
    failed_candidate = "synthetic-failed-rotation"
    vercel_key = "synthetic-vercel-key"
    broken = False

    def read(*, Type: int, TargetName: str) -> dict[str, str | bytes]:
        assert Type == 1
        reads.append(TargetName)
        if TargetName not in vault:
            raise MissingCredential
        username, secret = vault[TargetName]
        return {"UserName": username, "CredentialBlob": secret.encode("utf-16")}

    def write(credential: dict[str, Any], flags: int) -> None:
        assert credential["Type"] == 1 and flags == 0
        writes.append(credential["TargetName"])
        if broken:
            raise OSError("Synthetic write failure")
        vault[credential["TargetName"]] = (credential["UserName"], credential["CredentialBlob"])

    def verify(request: httpx.Request) -> httpx.Response:
        authorizations.append(request.headers["Authorization"])
        if str(request.url) == VERCEL_CREDITS_URL:
            return httpx.Response(200, json={"balance": "1.0"})
        assert (request.method, str(request.url)) == ("GET", KEY_URL)
        return httpx.Response(200, json={"data": {"is_management_key": False}})

    windows = import_module("keyring.backends.Windows")
    keyring = import_module("keyring")
    native = SimpleNamespace(
        CredRead=read, CredWrite=write, CRED_TYPE_GENERIC=1, CRED_PERSIST_ENTERPRISE=3
    )
    with (
        patch.object(windows, "win32cred", native, create=True),
        patch.object(windows, "pywintypes", SimpleNamespace(error=MissingCredential), create=True),
        patch.object(keyring, "get_keyring", return_value=windows.WinVaultKeyring()),
        httpx.Client(transport=httpx.MockTransport(verify)) as transport,
    ):
        store = KeyringStore(app_id)
        settings = Settings(Provider.OPENROUTER, CredentialSource.APP_KEY)
        vercel_settings = Settings(Provider.VERCEL, CredentialSource.APP_KEY)
        client = Client(key_store=store, http_client=transport)
        assert store.get_key(Provider.OPENROUTER) == "synthetic-primary"
        assert client.configure(settings, api_key=APP_KEY) == settings
        assert client.configure(vercel_settings, api_key=vercel_key) == vercel_settings
        assert store.get_key(Provider.OPENROUTER) == APP_KEY
        assert store.get_key(Provider.VERCEL) == vercel_key
        assert vault == {
            target: ("openrouter", APP_KEY),
            vercel_target: ("vercel", vercel_key),
            alias: ("openrouter", "synthetic-stale"),
        }
        broken = True
        try:
            client.configure(settings, api_key=failed_candidate)
        except CamlockError as error:
            assert error.code is ErrorCode.STORE_UNAVAILABLE
        else:
            raise AssertionError("Expected a credential write failure.")
        assert store.get_key(Provider.OPENROUTER) == APP_KEY
        del vault[target]
        assert client.status(settings) == ConnectionStatus(settings, False)
        try:
            client.test_connection(settings)
        except CamlockError as missing:
            assert missing.code is ErrorCode.MISSING_KEY
        else:
            raise AssertionError("Expected the selected credential to be missing.")

    assert writes == [target, vercel_target, target]
    assert reads == [target, target, vercel_target, target, target, target]
    assert authorizations == [
        f"Bearer {APP_KEY}",
        f"Bearer {vercel_key}",
        f"Bearer {failed_candidate}",
    ]


@contextmanager
def fake_keyring() -> Iterator[None]:
    module = ModuleType("keyring.backends.SecretService")
    keyring = import_module("keyring")
    passwords: dict[tuple[str, str], str] = {}

    class Keyring:
        def get_password(self, service: str, username: str) -> str | None:
            return passwords.get((service, username))

        def set_password(self, service: str, username: str, password: str) -> None:
            passwords[service, username] = password

    Keyring.__module__ = module.__name__
    module.Keyring = Keyring  # type: ignore[attr-defined]

    with (
        patch.dict(sys.modules, {module.__name__: module}),
        patch.object(keyring, "get_keyring", return_value=Keyring()),
    ):
        yield


def main() -> None:
    name = sys.argv[1]
    with_keyring = name == "from-sdist"
    check_install(with_keyring=with_keyring)
    with (
        patch.dict(
            os.environ,
            {
                "OPENROUTER_API_KEY": ENV_KEY,
                "AI_GATEWAY_API_KEY": VERCEL_ENV_KEY,
                "REQUESTY_API_KEY": REQUESTY_ENV_KEY,
            },
        ),
        fake_keyring() if with_keyring else nullcontext(),
    ):
        check_decision()
        check_choice()
        check_embedding()
        check_rerank()
        check_privacy()
        check_key_status()
        check_catalog()
        check_example()
        check_vercel()
        check_requesty()
        check_schema_worker()
        check_batch()
        if with_keyring:
            check_keyring()
            check_windows_credential_slot()
    print(f"Installed package smoke passed: {name}")


if __name__ == "__main__":
    main()
