import json
from collections.abc import Callable
from math import isfinite
from typing import Any, Final

REJECTS_DUPLICATE_JSON_KEYS: Final[bool] = True


def finite_float(value: str) -> float:
    number = float(value)
    if not isfinite(number):
        raise ValueError("Expected a finite JSON number.")
    return number


def _object_with_unique_keys(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ValueError("Expected unique JSON object keys.")
    return fields


def read_json_object(
    data: str | bytes | bytearray,
    *,
    parse_float: Callable[[str], Any] = finite_float,
    parse_int: Callable[[str], Any] = int,
) -> dict[str, Any] | None:
    try:
        value = json.loads(
            data,
            parse_float=parse_float,
            parse_int=parse_int,
            parse_constant=finite_float,
            object_pairs_hook=_object_with_unique_keys,
        )
    except (ValueError, RecursionError, ArithmeticError):
        pass
    else:
        if isinstance(value, dict):
            return value
    return None
