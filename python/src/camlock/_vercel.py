import math
import re
from collections.abc import Callable
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, assert_never

import httpx

from ._http import (
    _CONNECTION_TIMEOUT,
    _STATUS_ERRORS,
    _data_list,
    _finite_float,
    _nonblank_string,
    _request,
)
from ._json import finite_float
from ._openai_compat import (
    _BatchItem,
    completion_body,
    completion_result,
    embedding_vectors,
    price,
    ranked_documents,
    response_model,
    usage,
)
from .contracts import (
    AccountCreditsStatus,
    BatchJob,
    BatchResultsPage,
    Choice,
    Completion,
    Decision,
    Embeddings,
    KeyStatus,
    ModelInfo,
    ModelPricing,
    Privacy,
    Provider,
    Ranking,
    ReasoningEffort,
    RequestKind,
)
from .errors import CamlockError, ErrorCode

if TYPE_CHECKING:
    from ._schema import PreparedSchema

_API_URL = "https://ai-gateway.vercel.sh/v1"
SUPPORTED_OPERATIONS: frozenset[str] = frozenset(
    {
        "verify_key",
        "key_status",
        "model_info",
        "list_models",
        "complete",
        "embed",
        "rerank",
    }
)
_VERCEL_STATUS_ERRORS = MappingProxyType({**_STATUS_ERRORS, 413: ErrorCode.INVALID_REQUEST})
_TYPE_KINDS = MappingProxyType(
    {
        "language": RequestKind.COMPLETION,
        "embedding": RequestKind.EMBEDDING,
        "reranking": RequestKind.RERANK,
    }
)
_CREDIT_DECIMAL = re.compile(r"-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")


def _provider_error(status: int, details: object, retry_after: float | None = None) -> CamlockError:
    code = _VERCEL_STATUS_ERRORS.get(status, ErrorCode.PROVIDER_ERROR)
    if status == 400 and isinstance(details, dict):
        error_type = details.get("type")
        if isinstance(error_type, str) and error_type == "no_zdr_providers_available":
            code = ErrorCode.PRIVACY_UNAVAILABLE
    elif 200 <= status < 300 and isinstance(details, dict):
        numeric_code = details.get("code")
        if type(numeric_code) is int:
            code = _VERCEL_STATUS_ERRORS.get(numeric_code, code)
    return CamlockError(code, status_code=status, retry_after=retry_after)


def _send(
    http_client: httpx.Client | None,
    api_key: str | None,
    method: str,
    path: str,
    timeout: float,
    *,
    payload: dict[str, Any] | None = None,
    parse_float: Callable[[str], float] = finite_float,
) -> tuple[dict[str, Any], int]:
    return _request(
        http_client,
        _API_URL,
        api_key,
        method,
        path,
        timeout,
        error_mapper=_provider_error,
        payload=payload,
        parse_float=parse_float,
    )


def _credit_number(value: object) -> float | None:
    if isinstance(value, str):
        if _CREDIT_DECIMAL.fullmatch(value) is None:
            return None
        number: float | None = float(value)
    else:
        number = _finite_float(value)
    if number is None or not math.isfinite(number):
        return None
    return 0.0 if number == 0 else number


def _credits_status(http_client: httpx.Client | None, api_key: str) -> AccountCreditsStatus:
    result, status = _send(
        http_client, api_key, "GET", "credits", _CONNECTION_TIMEOUT, parse_float=float
    )
    raw_balance = _credit_number(result.get("balance"))
    raw_used = _credit_number(result.get("total_used"))
    balance = None if raw_balance is None else max(raw_balance, 0.0)
    total_used = raw_used if raw_used is not None and raw_used >= 0 else None
    if balance is None and total_used is None:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    return AccountCreditsStatus(
        provider=Provider.VERCEL,
        balance=balance,
        total_used=total_used,
    )


def verify_key(http_client: httpx.Client | None, api_key: str) -> None:
    _credits_status(http_client, api_key)


def key_status(http_client: httpx.Client | None, api_key: str) -> KeyStatus:
    return _credits_status(http_client, api_key)


def _pricing(value: object) -> ModelPricing:
    pricing = value if isinstance(value, dict) else {}
    return ModelPricing(
        prompt=price(pricing.get("input")),
        completion=price(pricing.get("output")),
        request=None,
        input_cache_read=price(pricing.get("input_cache_read")),
        input_cache_write=price(pricing.get("input_cache_write")),
    )


def _structured(entry: dict[str, Any]) -> bool:
    tags = entry.get("tags")
    parameters = entry.get("supported_parameters")
    return (isinstance(tags, list) and "structured-output" in tags) or (
        isinstance(parameters, list) and "structured_outputs" in parameters
    )


def _catalog_entry(entry: dict[str, Any], model_id: str) -> ModelInfo:
    context_window = entry.get("context_window")
    model_type = entry.get("type")
    kind = _TYPE_KINDS.get(model_type) if isinstance(model_type, str) else None
    return ModelInfo(
        provider=Provider.VERCEL,
        model=model_id,
        name=_nonblank_string(entry.get("name")),
        context_length=(
            context_window if type(context_window) is int and context_window > 0 else None
        ),
        pricing=_pricing(entry.get("pricing")),
        request_kinds=frozenset() if kind is None else frozenset({kind}),
        structured_output=_structured(entry),
        zdr_available=False,
    )


def model_info(
    http_client: httpx.Client | None, model: str, timeout: float, *, privacy: Privacy
) -> ModelInfo:
    del privacy
    result, status = _send(http_client, None, "GET", "models", timeout)
    for entry in _data_list(result, status):
        if isinstance(entry, dict) and entry.get("id") == model:
            return _catalog_entry(entry, model)
    raise CamlockError(ErrorCode.INVALID_TASK)


def list_models(
    http_client: httpx.Client | None, kind: RequestKind, privacy: Privacy, timeout: float
) -> tuple[ModelInfo, ...]:
    match privacy:
        case Privacy.NO_TRAINING:
            raise CamlockError(ErrorCode.INVALID_REQUEST)
        case Privacy.ZDR:
            return ()
        case Privacy.STANDARD:
            pass
        case _:
            assert_never(privacy)
    result, status = _send(http_client, None, "GET", "models", timeout)
    models: list[ModelInfo] = []
    for entry in _data_list(result, status):
        model_id = _nonblank_string(entry.get("id")) if isinstance(entry, dict) else None
        if model_id is None:
            continue
        info = _catalog_entry(entry, model_id)
        if kind in info.request_kinds:
            models.append(info)
    return tuple(models)


def _provider_options(privacy: Privacy) -> dict[str, Any] | None:
    match privacy:
        case Privacy.STANDARD:
            return None
        case Privacy.NO_TRAINING:
            return {"gateway": {"disallowPromptTraining": True}}
        case Privacy.ZDR:
            return {"gateway": {"zeroDataRetention": True}}
        case _:
            assert_never(privacy)


def complete(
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
) -> Completion:
    payload = completion_body(model, messages, schema, reasoning_effort, max_tokens)
    if (options := _provider_options(privacy)) is not None:
        payload["providerOptions"] = options
    result, status = _send(
        http_client, api_key, "POST", "chat/completions", timeout, payload=payload
    )
    return completion_result(Provider.VERCEL, result, schema, status, error_mapper=_provider_error)


def embed(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    texts: list[str],
    timeout: float,
    *,
    privacy: Privacy,
    dimensions: int | None,
    input_type: str | None,
) -> Embeddings:
    payload: dict[str, Any] = {"model": model, "input": texts, "encoding_format": "base64"}
    if dimensions is not None:
        payload["dimensions"] = dimensions
    if input_type is not None:
        payload["input_type"] = input_type
    if (options := _provider_options(privacy)) is not None:
        payload["providerOptions"] = options
    result, status = _send(http_client, api_key, "POST", "embeddings", timeout, payload=payload)
    actual_model = response_model(result, status)
    vectors = embedding_vectors(result.get("data"), len(texts), dimensions, status)
    parsed_usage = usage(result, prompt_field="prompt_tokens", completion_field=None)
    return Embeddings(Provider.VERCEL, actual_model, vectors, len(vectors[0]), parsed_usage)


def rerank(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    query: str,
    documents: list[str],
    timeout: float,
    *,
    privacy: Privacy,
    top_n: int | None,
) -> Ranking:
    limit = len(documents) if top_n is None else min(top_n, len(documents))
    payload: dict[str, Any] = {
        "model": model,
        "query": query,
        "documents": documents,
        "return_documents": False,
    }
    if top_n is not None:
        payload["top_n"] = limit
    if (options := _provider_options(privacy)) is not None:
        payload["providerOptions"] = options
    result, status = _send(http_client, api_key, "POST", "rerank", timeout, payload=payload)
    raw_model = result.get("model")
    actual_model = model if raw_model is None else response_model(result, status)
    results = ranked_documents(result.get("results"), len(documents), limit, status)
    parsed_usage = usage(result, prompt_field="total_tokens", completion_field=None)
    return Ranking(Provider.VERCEL, actual_model, results, parsed_usage)


def decide(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    state: str,
    questions: dict[str, str],
    timeout: float,
    *,
    privacy: Privacy,
) -> Decision:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def choose(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    state: str,
    instructions: str,
    options: dict[str, str],
    timeout: float,
    *,
    privacy: Privacy,
) -> Choice:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def validate_batch_privacy(privacy: Privacy) -> None:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def submit_batch(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    items: list[_BatchItem],
    schema: "PreparedSchema | None",
    timeout: float,
    *,
    privacy: Privacy,
) -> BatchJob:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def batch_status(
    http_client: httpx.Client | None, api_key: str, batch_id: str, timeout: float
) -> BatchJob:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def batch_results(
    http_client: httpx.Client | None,
    api_key: str,
    batch_id: str,
    schema: "PreparedSchema | None",
    timeout: float,
    *,
    cursor: str | None = None,
    limit: int | None = None,
) -> BatchResultsPage:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def cancel_batch(
    http_client: httpx.Client | None, api_key: str, batch_id: str, timeout: float
) -> BatchJob:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def delete_batch(
    http_client: httpx.Client | None, api_key: str, batch_id: str, timeout: float
) -> None:
    raise CamlockError(ErrorCode.INVALID_REQUEST)
