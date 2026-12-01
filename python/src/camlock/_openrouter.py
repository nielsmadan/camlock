import base64
import math
import re
import struct
from collections.abc import Mapping
from contextlib import nullcontext
from types import MappingProxyType
from typing import TYPE_CHECKING, Any

import httpx

from ._json import read_json_object
from .contracts import (
    Choice,
    Completion,
    Decision,
    Embeddings,
    Provider,
    RankedDocument,
    Ranking,
    ReasoningEffort,
    Usage,
)
from .errors import CamlockError, ErrorCode

if TYPE_CHECKING:
    from ._schema import PreparedSchema

_API_URL = "https://openrouter.ai/api"
_CONNECTION_TIMEOUT = 10.0
_MAX_BODY_BYTES = 16 * 1024 * 1024
_STATUS_ERRORS = MappingProxyType(
    {
        400: ErrorCode.INVALID_REQUEST,
        401: ErrorCode.KEY_REJECTED,
        402: ErrorCode.CREDITS_REQUIRED,
        403: ErrorCode.FORBIDDEN,
        408: ErrorCode.TIMEOUT,
        422: ErrorCode.INVALID_REQUEST,
        429: ErrorCode.RATE_LIMITED,
        504: ErrorCode.TIMEOUT,
    }
)
_RETRY_AFTER = re.compile(r"[0-9]+(?:\.[0-9]+)?")
_PROVIDER_ERRORS = MappingProxyType(
    {
        "authentication": ErrorCode.KEY_REJECTED,
        "permission_denied": ErrorCode.FORBIDDEN,
        "payment_required": ErrorCode.CREDITS_REQUIRED,
        "rate_limit_exceeded": ErrorCode.RATE_LIMITED,
        "timeout": ErrorCode.TIMEOUT,
        "invalid_request": ErrorCode.INVALID_REQUEST,
        "content_policy_violation": ErrorCode.CONTENT_FILTERED,
        "refusal": ErrorCode.CONTENT_FILTERED,
    }
)


def _retry_after(response: httpx.Response) -> float | None:
    value = response.headers.get("Retry-After")
    if value is None or not _RETRY_AFTER.fullmatch(value.strip()):
        return None
    seconds = float(value)
    return seconds if math.isfinite(seconds) else None


def _provider_error(status: int, details: object, retry_after: float | None = None) -> CamlockError:
    code = _STATUS_ERRORS.get(status, ErrorCode.PROVIDER_ERROR)
    if isinstance(details, dict):
        numeric_code = details.get("code")
        if type(numeric_code) is int and 200 <= status < 300:
            code = _STATUS_ERRORS.get(numeric_code, code)
        metadata = details.get("metadata")
        if isinstance(metadata, dict):
            error_type = metadata.get("error_type")
            if isinstance(error_type, str):
                code = _PROVIDER_ERRORS.get(error_type, code)
    return CamlockError(code, status_code=status, retry_after=retry_after)


def _read_body(response: httpx.Response) -> bytearray | None:
    encodings = response.headers.get_list("Content-Encoding", split_commas=True)
    if any(encoding.lower() != "identity" for encoding in encodings):
        return None
    body = bytearray()
    for chunk in response.iter_bytes():
        if len(body) + len(chunk) > _MAX_BODY_BYTES:
            return None
        body.extend(chunk)
    return body


def _request(
    http_client: httpx.Client | None,
    api_key: str,
    method: str,
    path: str,
    timeout: float,
    *,
    payload: dict[str, Any] | None = None,
) -> tuple[dict[str, Any], int]:
    try:
        request = httpx.Request(
            method,
            f"{_API_URL}/{path}",
            headers={
                "Authorization": f"Bearer {api_key}",
                "Accept": "application/json",
                "Accept-Encoding": "identity",
            },
            json=payload,
            extensions={"timeout": httpx.Timeout(timeout).as_dict()},
        )
    except (ValueError, TypeError, RecursionError):
        request = None
    if request is None or (http_client is not None and http_client.is_closed):
        raise CamlockError(ErrorCode.INVALID_REQUEST)

    response = None
    body = None
    client_rejected_response = False
    error = ErrorCode.INVALID_RESPONSE
    try:
        transport = (
            httpx.Client(trust_env=False) if http_client is None else nullcontext(http_client)
        )
        with transport as client:
            try:
                response = client.send(request, auth=None, follow_redirects=False, stream=True)
            except httpx.HTTPStatusError as exc:
                response = exc.response
                client_rejected_response = True
            try:
                body = _read_body(response)
            finally:
                response.close()
    except httpx.TimeoutException:
        error = ErrorCode.TIMEOUT
    except OverflowError:
        error = ErrorCode.INVALID_REQUEST
    except (httpx.DecodingError, httpx.StreamError):
        error = ErrorCode.INVALID_RESPONSE
    except httpx.RequestError:
        error = ErrorCode.NETWORK_ERROR

    status = response.status_code if response is not None else None
    result = read_json_object(body) if body is not None else None
    if status is None:
        raise CamlockError(error)
    details = result.get("error") if result is not None else None
    if client_rejected_response or not 200 <= status < 300 or details is not None:
        retry_after = None if 200 <= status < 300 or response is None else _retry_after(response)
        raise _provider_error(status, details, retry_after)
    if result is None:
        raise CamlockError(error, status_code=status)
    return result, status


def verify_key(http_client: httpx.Client | None, api_key: str) -> None:
    result, status = _request(http_client, api_key, "GET", "v1/key", _CONNECTION_TIMEOUT)
    data = result.get("data")
    management_key = data.get("is_management_key") if isinstance(data, dict) else None
    if management_key is True:
        raise CamlockError(ErrorCode.MANAGEMENT_KEY, status_code=status)
    if management_key is not False:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)


def _response_model(result: dict[str, Any], status: int) -> str:
    model = result.get("model")
    if not isinstance(model, str) or not model.strip():
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    return model


def _completion_fields(result: dict[str, Any], status: int) -> tuple[str, str]:
    choices = result.get("choices")
    if (
        not isinstance(choices, list)
        or not choices
        or any(not isinstance(c, dict) for c in choices)
    ):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    for choice in choices:
        if choice.get("error") is not None:
            raise _provider_error(status, choice["error"])

    choice = choices[0]
    finish = choice.get("finish_reason")
    message = choice.get("message")
    if finish == "error":
        raise CamlockError(ErrorCode.PROVIDER_ERROR, status_code=status)
    if finish == "content_filter" or (isinstance(message, dict) and message.get("refusal")):
        raise CamlockError(ErrorCode.CONTENT_FILTERED, status_code=status)
    if finish is not None and not isinstance(finish, str):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    if finish != "stop":
        raise CamlockError(ErrorCode.INCOMPLETE_RESPONSE, status_code=status)

    model = _response_model(result, status)
    if not isinstance(message, dict):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    text = message.get("content")
    if text is not None and not isinstance(text, str):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    if (
        text is None
        or not text.strip()
        or message.get("tool_calls")
        or message.get("function_call")
    ):
        raise CamlockError(ErrorCode.INCOMPLETE_RESPONSE, status_code=status)
    return model, text


def _token_count(value: object) -> int | None:
    return value if type(value) is int and value >= 0 else None


def _finite_float(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    try:
        number = float(value)
    except OverflowError:
        return None
    return number if math.isfinite(number) else None


def _nonnegative_float(value: object) -> float | None:
    number = _finite_float(value)
    return number if number is not None and number >= 0 else None


def _usage(
    result: dict[str, Any], *, prompt_field: str, completion_field: str | None
) -> Usage | None:
    usage = result.get("usage")
    if not isinstance(usage, dict):
        return None
    completion = None
    reasoning = None
    if completion_field is not None:
        completion = _token_count(usage.get(completion_field))
        details = usage.get(f"{completion_field}_details")
        reasoning = _token_count(
            details.get("reasoning_tokens") if isinstance(details, dict) else None
        )
    return Usage(
        prompt_tokens=_token_count(usage.get(prompt_field)),
        completion_tokens=completion,
        reasoning_tokens=reasoning,
        cost=_nonnegative_float(usage.get("cost")),
    )


def complete(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    messages: list[dict[str, str]],
    schema: "PreparedSchema | None",
    timeout: float,
    *,
    reasoning_effort: ReasoningEffort | None = None,
    max_tokens: int | None = None,
) -> Completion:
    payload: dict[str, Any] = {"model": model, "messages": messages, "stream": False}
    if reasoning_effort is not None:
        payload["reasoning"] = {"effort": reasoning_effort.value}
    if max_tokens is not None:
        payload["max_tokens"] = max_tokens
    if schema is not None:
        payload["response_format"] = {
            "type": "json_schema",
            "json_schema": {"name": "camlock_response", "strict": True, "schema": schema.wire},
        }
        payload["provider"] = {"require_parameters": True}
    result, status = _request(
        http_client, api_key, "POST", "v1/chat/completions", timeout, payload=payload
    )
    actual_model, text = _completion_fields(result, status)
    parsed = None
    if schema is not None:
        from ._schema import structured_result

        parsed = structured_result(text, schema, status)
    usage = _usage(result, prompt_field="prompt_tokens", completion_field="completion_tokens")
    return Completion(Provider.OPENROUTER, actual_model, text, parsed, usage)


def _decision_answers(
    answers: object, questions: dict[str, str], status: int
) -> Mapping[str, float]:
    if not isinstance(answers, dict) or answers.keys() != questions.keys():
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    probabilities: dict[str, float] = {}
    for name, answer in answers.items():
        if not isinstance(answer, dict):
            raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
        answer_type = answer.get("type")
        if answer_type == "refusal":
            raise CamlockError(ErrorCode.CONTENT_FILTERED, status_code=status)
        probability = _nonnegative_float(answer.get("noul"))
        if answer_type != "noul" or probability is None or probability > 1:
            raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
        probabilities[name] = probability
    return MappingProxyType(probabilities)


def decide(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    state: str,
    questions: dict[str, str],
    timeout: float,
) -> Decision:
    payload = {
        "model": model,
        "state": state,
        "questions": {
            name: {"type": "noul", "instructions": instructions}
            for name, instructions in questions.items()
        },
    }
    result, status = _request(
        http_client, api_key, "POST", "alpha/decisions", timeout, payload=payload
    )
    actual_model = _response_model(result, status)
    answers = _decision_answers(result.get("answers"), questions, status)
    usage = _usage(result, prompt_field="input_tokens", completion_field="output_tokens")
    return Decision(Provider.OPENROUTER, actual_model, answers, usage)


def _choice_answer(
    answers: object, options: dict[str, str], status: int
) -> tuple[str, Mapping[str, float]]:
    if not isinstance(answers, dict) or answers.keys() != {"choice"}:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    answer = answers["choice"]
    if not isinstance(answer, dict):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    answer_type = answer.get("type")
    if answer_type == "refusal":
        raise CamlockError(ErrorCode.CONTENT_FILTERED, status_code=status)
    winner = answer.get("choice")
    raw = answer.get("probabilities")
    if (
        answer_type != "choice"
        or not isinstance(winner, str)
        or winner not in options
        or not isinstance(raw, dict)
        or raw.keys() != options.keys()
    ):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    probabilities: dict[str, float] = {}
    for name in options:
        probability = _nonnegative_float(raw[name])
        if probability is None or probability > 1:
            raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
        probabilities[name] = probability
    return winner, MappingProxyType(probabilities)


def choose(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    state: str,
    instructions: str,
    options: dict[str, str],
    timeout: float,
) -> Choice:
    payload = {
        "model": model,
        "state": state,
        "questions": {
            "choice": {"type": "choice", "instructions": instructions, "criteria": options}
        },
    }
    result, status = _request(
        http_client, api_key, "POST", "alpha/decisions", timeout, payload=payload
    )
    actual_model = _response_model(result, status)
    winner, probabilities = _choice_answer(result.get("answers"), options, status)
    usage = _usage(result, prompt_field="input_tokens", completion_field="output_tokens")
    return Choice(Provider.OPENROUTER, actual_model, winner, probabilities, usage)


def _vector(value: object, status: int) -> tuple[float, ...]:
    numbers: list[float | None]
    if isinstance(value, str):
        try:
            raw = base64.b64decode(value, validate=True)
            numbers = (
                [_finite_float(item) for item in struct.unpack(f"<{len(raw) // 4}f", raw)]
                if raw
                else []
            )
        except (ValueError, struct.error, OverflowError):
            raw = b""
            numbers = []
        if not raw or len(raw) % 4:
            raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    elif isinstance(value, list):
        numbers = [_finite_float(item) for item in value]
    else:
        numbers = []
    if not numbers or any(number is None for number in numbers):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    return tuple(float(number) for number in numbers if number is not None)


def _embedding_vectors(
    data: object, count: int, dimensions: int | None, status: int
) -> tuple[tuple[float, ...], ...]:
    if not isinstance(data, list) or len(data) != count:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    if any(not isinstance(item, dict) for item in data):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    indices = [item.get("index") for item in data if "index" in item]
    if indices and len(indices) != count:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    if indices and (
        any(type(index) is not int for index in indices) or sorted(indices) != list(range(count))
    ):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    items = sorted(data, key=lambda item: item["index"]) if indices else data
    vectors = tuple(_vector(item.get("embedding"), status) for item in items)
    length = len(vectors[0])
    if any(len(vector) != length for vector in vectors) or dimensions not in (None, length):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    return vectors


def embed(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    texts: list[str],
    timeout: float,
    *,
    dimensions: int | None,
    input_type: str | None,
) -> Embeddings:
    payload: dict[str, Any] = {"model": model, "input": texts, "encoding_format": "base64"}
    if dimensions is not None:
        payload["dimensions"] = dimensions
    if input_type is not None:
        payload["input_type"] = input_type
    result, status = _request(
        http_client, api_key, "POST", "v1/embeddings", timeout, payload=payload
    )
    actual_model = _response_model(result, status)
    vectors = _embedding_vectors(result.get("data"), len(texts), dimensions, status)
    usage = _usage(result, prompt_field="prompt_tokens", completion_field=None)
    return Embeddings(Provider.OPENROUTER, actual_model, vectors, len(vectors[0]), usage)


def _ranked_documents(
    results: object, count: int, limit: int, status: int
) -> tuple[RankedDocument, ...]:
    if not isinstance(results, list) or not 0 < len(results) <= limit:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    ranked: list[RankedDocument] = []
    seen: set[int] = set()
    for item in results:
        index = item.get("index") if isinstance(item, dict) else None
        score = _finite_float(item.get("relevance_score")) if isinstance(item, dict) else None
        if type(index) is not int or not 0 <= index < count or index in seen or score is None:
            raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
        seen.add(index)
        ranked.append(RankedDocument(index, score))
    return tuple(sorted(ranked, key=lambda document: -document.relevance_score))


def rerank(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    query: str,
    documents: list[str],
    timeout: float,
    *,
    top_n: int | None,
) -> Ranking:
    limit = len(documents) if top_n is None else min(top_n, len(documents))
    payload: dict[str, Any] = {"model": model, "query": query, "documents": documents}
    if top_n is not None:
        payload["top_n"] = limit
    result, status = _request(http_client, api_key, "POST", "v1/rerank", timeout, payload=payload)
    actual_model = _response_model(result, status)
    results = _ranked_documents(result.get("results"), len(documents), limit, status)
    usage = _usage(result, prompt_field="total_tokens", completion_field=None)
    return Ranking(Provider.OPENROUTER, actual_model, results, usage)
