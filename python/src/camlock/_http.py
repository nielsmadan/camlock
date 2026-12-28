import math
import re
from collections.abc import Callable
from contextlib import nullcontext
from types import MappingProxyType
from typing import Any, TypeAlias
from urllib.parse import quote

import httpx

from ._json import finite_float, read_json_object
from .errors import CamlockError, ErrorCode

ErrorMapper: TypeAlias = Callable[[int, object, float | None], CamlockError]

_CONNECTION_TIMEOUT = 10.0
# Some socket backends require timeout milliseconds to fit a signed 32-bit int.
_MAX_SOCKET_TIMEOUT_SECONDS = 2_147_483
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
_KEY_ERRORS = frozenset({ErrorCode.KEY_REJECTED, ErrorCode.FORBIDDEN, ErrorCode.CREDITS_REQUIRED})


def _retry_after(response: httpx.Response) -> float | None:
    value = response.headers.get("Retry-After")
    if value is None or not _RETRY_AFTER.fullmatch(value.strip()):
        return None
    seconds = float(value)
    return seconds if math.isfinite(seconds) else None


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
    base_url: str,
    api_key: str | None,
    method: str,
    path: str,
    timeout: float,
    *,
    error_mapper: ErrorMapper,
    payload: dict[str, Any] | None = None,
    params: dict[str, str] | None = None,
    parse_float: Callable[[str], Any] = finite_float,
    parse_int: Callable[[str], Any] = int,
    is_embedded_error: Callable[[dict[str, Any]], bool] | None = None,
) -> tuple[dict[str, Any], int]:
    if http_client is None and timeout > _MAX_SOCKET_TIMEOUT_SECONDS:
        raise CamlockError(ErrorCode.INVALID_REQUEST)

    headers = {"Accept": "application/json", "Accept-Encoding": "identity"}
    try:
        if api_key is not None:
            headers["Authorization"] = f"Bearer {api_key}"
        request = httpx.Request(
            method,
            f"{base_url}/{quote(path, safe='/:~')}",
            params=params,
            headers=headers,
            json=payload,
            extensions={"timeout": httpx.Timeout(timeout).as_dict()},
        )
    except (ValueError, TypeError, RecursionError, UnicodeError, httpx.InvalidURL):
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
    result = (
        read_json_object(body, parse_float=parse_float, parse_int=parse_int)
        if body is not None
        else None
    )
    if status is None:
        raise CamlockError(error)
    details = result.get("error") if result is not None else None
    if (
        details is not None
        and is_embedded_error is not None
        and 200 <= status < 300
        and not client_rejected_response
        and result is not None
        and not is_embedded_error(result)
    ):
        details = None
    if client_rejected_response or not 200 <= status < 300 or details is not None:
        retry_after = None if 200 <= status < 300 or response is None else _retry_after(response)
        failure = error_mapper(status, details, retry_after)
        if api_key is None and failure.code in _KEY_ERRORS:
            failure = CamlockError(
                ErrorCode.PROVIDER_ERROR, status_code=status, retry_after=retry_after
            )
        raise failure
    if result is None:
        raise CamlockError(error, status_code=status)
    return result, status


def _nonblank_string(value: object) -> str | None:
    return value if isinstance(value, str) and value.strip() else None


def _nonnegative_int(value: object) -> int | None:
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


def _data_list(result: dict[str, Any], status: int) -> list[Any]:
    data = result.get("data")
    if not isinstance(data, list):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    return data
