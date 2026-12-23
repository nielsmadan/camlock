import base64
import re
import struct
from dataclasses import dataclass
from decimal import Decimal
from typing import TYPE_CHECKING, Any

from ._http import ErrorMapper, _finite_float, _nonnegative_float, _nonnegative_int
from .contracts import Completion, Provider, RankedDocument, ReasoningEffort, Usage
from .errors import CamlockError, ErrorCode

if TYPE_CHECKING:
    from ._schema import PreparedSchema

_PRICE = re.compile(r"[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")


@dataclass(frozen=True, slots=True)
class _BatchItem:
    id: str
    messages: list[dict[str, str]]
    reasoning_effort: ReasoningEffort | None
    max_output_tokens: int | None


def price(value: object) -> Decimal | None:
    if not isinstance(value, str) or _PRICE.fullmatch(value) is None:
        return None
    try:
        amount = Decimal(value)
        valid = amount.is_finite() and amount >= 0 and -30 <= amount.adjusted() <= 30
    except ArithmeticError:
        valid = False
    return amount if valid else None


def response_model(result: dict[str, Any], status: int) -> str:
    model = result.get("model")
    if isinstance(model, str) and model.strip():
        return model
    raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)


def completion_fields(
    result: dict[str, Any], status: int, *, error_mapper: ErrorMapper
) -> tuple[str, str]:
    choices = result.get("choices")
    if (
        not isinstance(choices, list)
        or not choices
        or any(not isinstance(c, dict) for c in choices)
    ):
        raise CamlockError(ErrorCode.INVALID_RESPONSE, status_code=status)
    for choice in choices:
        if choice.get("error") is not None:
            raise error_mapper(status, choice["error"], None)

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

    model = response_model(result, status)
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


def usage(
    result: dict[str, Any], *, prompt_field: str, completion_field: str | None
) -> Usage | None:
    raw = result.get("usage")
    if not isinstance(raw, dict):
        return None
    completion = None
    reasoning = None
    if completion_field is not None:
        completion = _nonnegative_int(raw.get(completion_field))
        details = raw.get(f"{completion_field}_details")
        reasoning = _nonnegative_int(
            details.get("reasoning_tokens") if isinstance(details, dict) else None
        )
    return Usage(
        prompt_tokens=_nonnegative_int(raw.get(prompt_field)),
        completion_tokens=completion,
        reasoning_tokens=reasoning,
        cost=_nonnegative_float(raw.get("cost")),
    )


def completion_body(
    model: str,
    messages: list[dict[str, str]],
    schema: "PreparedSchema | None",
    reasoning_effort: ReasoningEffort | None,
    max_tokens: int | None,
) -> dict[str, Any]:
    body: dict[str, Any] = {"model": model, "messages": messages, "stream": False}
    if reasoning_effort is not None:
        body["reasoning"] = {"effort": reasoning_effort.value}
    if max_tokens is not None:
        body["max_tokens"] = max_tokens
    if schema is not None:
        body["response_format"] = {
            "type": "json_schema",
            "json_schema": {"name": "camlock_response", "strict": True, "schema": schema.wire},
        }
    return body


def completion_result(
    provider: Provider,
    result: dict[str, Any],
    schema: "PreparedSchema | None",
    status: int,
    *,
    error_mapper: ErrorMapper,
) -> Completion:
    actual_model, text = completion_fields(result, status, error_mapper=error_mapper)
    parsed = None
    if schema is not None:
        from ._schema import structured_result

        parsed = structured_result(text, schema, status)
    parsed_usage = usage(result, prompt_field="prompt_tokens", completion_field="completion_tokens")
    return Completion(provider, actual_model, text, parsed, parsed_usage)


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


def embedding_vectors(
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


def ranked_documents(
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
