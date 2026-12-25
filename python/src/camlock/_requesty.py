from collections.abc import Callable
from decimal import Decimal
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, assert_never

import httpx

from ._http import (
    _CONNECTION_TIMEOUT,
    _STATUS_ERRORS,
    _data_list,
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
    response_model,
    usage,
)
from .contracts import (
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

_API_URL = "https://router.requesty.ai/v1"
SUPPORTED_OPERATIONS: frozenset[str] = frozenset(
    {
        "verify_key",
        "model_info",
        "list_models",
        "complete",
        "embed",
    }
)
_REQUESTY_STATUS_ERRORS = MappingProxyType({**_STATUS_ERRORS, 413: ErrorCode.INVALID_REQUEST})
_API_KINDS = MappingProxyType(
    {
        "chat": RequestKind.COMPLETION,
        "embedding": RequestKind.EMBEDDING,
    }
)


class _NegativeZero(int):
    pass


def _parse_catalog_int(raw: str) -> int:
    return _NegativeZero(0) if raw == "-0" else int(raw)


def _parse_catalog_float(raw: str) -> Decimal | float:
    # Check float finiteness first so overflowing literals like 1e309 stay invalid_response.
    number = finite_float(raw)
    try:
        return Decimal(raw)
    except ArithmeticError:
        return number


def _provider_error(status: int, details: object, retry_after: float | None = None) -> CamlockError:
    del details
    code = _REQUESTY_STATUS_ERRORS.get(status, ErrorCode.PROVIDER_ERROR)
    return CamlockError(code, status_code=status, retry_after=retry_after)


def _send(
    http_client: httpx.Client | None,
    api_key: str | None,
    method: str,
    path: str,
    timeout: float,
    *,
    payload: dict[str, Any] | None = None,
    parse_float: Callable[[str], Any] = finite_float,
    parse_int: Callable[[str], Any] = int,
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
        parse_int=parse_int,
    )


def verify_key(http_client: httpx.Client | None, api_key: str) -> None:
    try:
        result, status = _send(http_client, api_key, "GET", "models", _CONNECTION_TIMEOUT)
    except CamlockError as error:
        if error.code is not ErrorCode.FORBIDDEN:
            raise
        forbidden = error
    else:
        _data_list(result, status)
        return
    raise CamlockError(
        ErrorCode.KEY_REJECTED,
        status_code=forbidden.status_code,
        retry_after=forbidden.retry_after,
    )


def key_status(http_client: httpx.Client | None, api_key: str) -> KeyStatus:
    raise CamlockError(ErrorCode.INVALID_REQUEST)


def _requesty_price(value: object) -> Decimal | None:
    if isinstance(value, str):
        return price(value)
    if isinstance(value, Decimal):
        amount = value
    elif type(value) is int:
        amount = Decimal(value)
    else:
        return None
    return (
        amount
        if amount.is_finite() and not amount.is_signed() and -30 <= amount.adjusted() <= 30
        else None
    )


def _pricing(value: object) -> ModelPricing:
    tier: dict[str, Any] = {}
    if isinstance(value, list):
        for item in value:
            if isinstance(item, dict):
                threshold = item.get("prompt_tokens_threshold")
                if type(threshold) is int and threshold == 0:
                    tier = item
                    break
    return ModelPricing(
        prompt=_requesty_price(tier.get("input_price")),
        completion=_requesty_price(tier.get("output_price")),
        request=None,
        input_cache_read=_requesty_price(tier.get("cached_price")),
        input_cache_write=_requesty_price(tier.get("caching_price")),
    )


def _structured(entry: dict[str, Any]) -> bool:
    parameters = entry.get("supported_parameters")
    return entry.get("supports_structured_output") is True or (
        isinstance(parameters, list) and "structured_outputs" in parameters
    )


def _catalog_entry(entry: dict[str, Any], model_id: str) -> ModelInfo:
    context_window = entry.get("context_window")
    model_api = entry.get("api")
    kind = _API_KINDS.get(model_api) if isinstance(model_api, str) else None
    return ModelInfo(
        provider=Provider.REQUESTY,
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
    result, status = _send(
        http_client,
        None,
        "GET",
        "models",
        timeout,
        parse_float=_parse_catalog_float,
        parse_int=_parse_catalog_int,
    )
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
    result, status = _send(
        http_client,
        None,
        "GET",
        "models",
        timeout,
        parse_float=_parse_catalog_float,
        parse_int=_parse_catalog_int,
    )
    models: list[ModelInfo] = []
    for entry in _data_list(result, status):
        model_id = _nonblank_string(entry.get("id")) if isinstance(entry, dict) else None
        if model_id is None:
            continue
        info = _catalog_entry(entry, model_id)
        if kind in info.request_kinds:
            models.append(info)
    return tuple(models)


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
    if privacy is not Privacy.STANDARD:
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    payload = completion_body(model, messages, schema, None, max_tokens)
    if reasoning_effort is not None:
        payload["reasoning_effort"] = (
            "min" if reasoning_effort is ReasoningEffort.MINIMAL else reasoning_effort.value
        )
    result, status = _send(
        http_client, api_key, "POST", "chat/completions", timeout, payload=payload
    )
    return completion_result(
        Provider.REQUESTY, result, schema, status, error_mapper=_provider_error
    )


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
    if privacy is not Privacy.STANDARD:
        raise CamlockError(ErrorCode.INVALID_REQUEST)
    payload: dict[str, Any] = {"model": model, "input": texts, "encoding_format": "base64"}
    if dimensions is not None:
        payload["dimensions"] = dimensions
    if input_type is not None:
        payload["input_type"] = input_type
    result, status = _send(http_client, api_key, "POST", "embeddings", timeout, payload=payload)
    actual_model = response_model(result, status)
    vectors = embedding_vectors(result.get("data"), len(texts), dimensions, status)
    parsed_usage = usage(result, prompt_field="prompt_tokens", completion_field=None)
    return Embeddings(Provider.REQUESTY, actual_model, vectors, len(vectors[0]), parsed_usage)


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
    raise CamlockError(ErrorCode.INVALID_REQUEST)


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
