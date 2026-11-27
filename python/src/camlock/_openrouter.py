import math
import re
from contextlib import nullcontext
from types import MappingProxyType
from typing import Any

import httpx

from ._schema import PreparedSchema, read_json_object, structured_result
from .contracts import Completion, Provider, ReasoningEffort, Usage
from .errors import CamlockError, ErrorCode

_API_URL = "https://openrouter.ai/api/v1"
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
    result, status = _request(http_client, api_key, "GET", "key", _CONNECTION_TIMEOUT)
    data = result.get("data")
    management_key = data.get("is_management_key") if isinstance(data, dict) else None
    if management_key is True:
        raise CamlockError(ErrorCode.MANAGEMENT_KEY, status_code=status)
    if management_key is not False:
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)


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

    model = result.get("model")
    if not isinstance(model, str) or not model.strip() or not isinstance(message, dict):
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


def _cost(value: object) -> float | None:
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    try:
        cost = float(value)
    except OverflowError:
        return None
    return cost if math.isfinite(cost) and cost >= 0 else None


def _usage(result: dict[str, Any]) -> Usage | None:
    usage = result.get("usage")
    if not isinstance(usage, dict):
        return None
    details = usage.get("completion_tokens_details")
    return Usage(
        prompt_tokens=_token_count(usage.get("prompt_tokens")),
        completion_tokens=_token_count(usage.get("completion_tokens")),
        reasoning_tokens=_token_count(
            details.get("reasoning_tokens") if isinstance(details, dict) else None
        ),
        cost=_cost(usage.get("cost")),
    )


def complete(
    http_client: httpx.Client | None,
    api_key: str,
    model: str,
    messages: list[dict[str, str]],
    schema: PreparedSchema | None,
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
        http_client, api_key, "POST", "chat/completions", timeout, payload=payload
    )
    actual_model, text = _completion_fields(result, status)
    parsed = structured_result(text, schema, status) if schema is not None else None
    return Completion(Provider.OPENROUTER, actual_model, text, parsed, _usage(result))
