import json
import subprocess
import sys
from collections import deque
from collections.abc import Mapping
from dataclasses import dataclass
from decimal import Decimal
from enum import IntEnum
from fractions import Fraction
from math import isfinite
from os import environ
from pathlib import Path
from typing import Any, Self

from jsonschema import Draft202012Validator
from jsonschema.exceptions import SchemaError
from jsonschema_specifications import REGISTRY  # type: ignore[import-untyped]
from referencing import Registry
from referencing.exceptions import Unresolvable
from referencing.jsonschema import DRAFT202012, SchemaRegistry, UnknownDialect

from .errors import CamlockError, ErrorCode

_DRAFT_URI = "https://json-schema.org/draft/2020-12/schema"
_DRAFT_PREFIX = _DRAFT_URI.rsplit("/", 1)[0] + "/"
_OFFLINE_REGISTRY: SchemaRegistry = Registry().with_resources(
    (uri, REGISTRY[uri]) for uri in REGISTRY if uri.startswith(_DRAFT_PREFIX)
)
_MAX_DECIMAL_DIGITS = 4096
_VALIDATION_TIMEOUT = 3.0
_WORKER_IMPORT_ROOTS = (
    str(Path(__file__).resolve().parents[1]),
    *(entry for entry in sys.path if isinstance(entry, str) and Path(entry).is_absolute()),
)
_WORKER_ENTRY = (
    "import json, sys; sys.path[:0] = json.loads(sys.argv[1]); "
    "from camlock._schema import _validation_worker; raise SystemExit(_validation_worker())"
)


@dataclass(frozen=True, slots=True)
class PreparedSchema:
    wire: dict[str, Any]
    validator: Draft202012Validator
    uses_regex: bool


def _finite_float(value: str) -> float:
    number = float(value)
    if not isfinite(number):
        raise ValueError("Expected a finite JSON number.")
    return number


class _ExactDecimal(float):
    # Keep the float type for jsonschema's integer check.
    __slots__ = ("_decimal",)

    _decimal: Decimal

    def __new__(cls, lexeme: str) -> Self:
        if len(lexeme) > _MAX_DECIMAL_DIGITS:
            raise ValueError("JSON decimal exceeds the supported precision.")
        binary = _finite_float(lexeme)
        decimal = Decimal(lexeme)
        exponent = decimal.as_tuple().exponent
        if not isinstance(exponent, int) or abs(exponent) > _MAX_DECIMAL_DIGITS:
            raise ValueError("JSON decimal exceeds the supported exponent range.")
        if binary == 0 and not decimal.is_zero():
            raise ValueError("JSON decimal is outside the native float range.")
        number = super().__new__(cls, binary)
        number._decimal = decimal
        return number

    def is_integer(self) -> bool:
        return self._decimal == self._decimal.to_integral_value()

    def __hash__(self) -> int:
        return hash(self._decimal)

    def __eq__(self, other: object) -> bool:
        if isinstance(other, (int, float)):
            return self._decimal == _exact_operand(other)
        return NotImplemented

    def __ne__(self, other: object) -> bool:
        if isinstance(other, (int, float)):
            return self._decimal != _exact_operand(other)
        return NotImplemented

    def __lt__(self, other: float, /) -> bool:
        if isinstance(other, (int, float)):
            return self._decimal < _exact_operand(other)
        return NotImplemented

    def __le__(self, other: float, /) -> bool:
        if isinstance(other, (int, float)):
            return self._decimal <= _exact_operand(other)
        return NotImplemented

    def __gt__(self, other: float, /) -> bool:
        if isinstance(other, (int, float)):
            return self._decimal > _exact_operand(other)
        return NotImplemented

    def __ge__(self, other: float, /) -> bool:
        if isinstance(other, (int, float)):
            return self._decimal >= _exact_operand(other)
        return NotImplemented

    def __truediv__(self, other: float, /) -> Fraction:  # type: ignore[override]
        return Fraction(self._decimal) / Fraction(_exact_operand(other))

    def __rtruediv__(self, other: float, /) -> Fraction:  # type: ignore[override, misc]
        return Fraction(_exact_operand(other)) / Fraction(self._decimal)

    def __mod__(self, other: float, /) -> Fraction:  # type: ignore[override]
        return Fraction(self._decimal) % Fraction(_exact_operand(other))


def _exact_operand(value: float) -> int | Decimal:
    if isinstance(value, _ExactDecimal):
        return value._decimal
    if isinstance(value, int):
        return value
    return Decimal.from_float(value)


def read_json_object(
    data: str | bytes | bytearray, *, exact: bool = False
) -> dict[str, Any] | None:
    try:
        value = json.loads(
            data,
            parse_float=_ExactDecimal if exact else _finite_float,
            parse_constant=_finite_float,
        )
    except (ValueError, RecursionError, ArithmeticError):
        pass
    else:
        if isinstance(value, dict):
            return value
    return None


def _check_object_keys(schema: dict[str, Any]) -> None:
    seen: set[int] = set()
    pending: list[Any] = [schema]
    while pending:
        value = pending.pop()
        if id(value) in seen:
            continue
        seen.add(id(value))
        if isinstance(value, Mapping):
            if any(not isinstance(key, str) for key in value):
                raise SchemaError("Schema object keys must be strings.")
            pending.extend(value.values())
        elif isinstance(value, (list, tuple)):
            pending.extend(value)


def prepare_schema(schema: Mapping[str, Any]) -> PreparedSchema:
    if not isinstance(schema, Mapping) or schema.get("type") != "object":
        raise CamlockError(ErrorCode.INVALID_SCHEMA)
    try:
        snapshot = dict(schema)
        _check_object_keys(snapshot)
        encoded = json.dumps(snapshot, allow_nan=False, ensure_ascii=False).encode("utf-8")
        exact = json.loads(encoded, parse_float=_ExactDecimal)
        uses_regex = _check_schema_references(exact)
        return PreparedSchema(
            json.loads(encoded),
            Draft202012Validator(exact, registry=_OFFLINE_REGISTRY),
            uses_regex,
        )
    except (
        SchemaError,
        Unresolvable,
        UnknownDialect,
        ValueError,
        TypeError,
        RecursionError,
        AttributeError,
        ArithmeticError,
    ):
        pass
    raise CamlockError(ErrorCode.INVALID_SCHEMA)


def _mentions_regex(schema: dict[str, Any]) -> bool:
    pending: list[Any] = [schema]
    while pending:
        value = pending.pop()
        if isinstance(value, dict):
            if isinstance(value.get("pattern"), str) or value.get("patternProperties"):
                return True
            pending.extend(value.values())
        elif isinstance(value, list):
            pending.extend(value)
    return False


def _check_schema_references(schema: dict[str, Any]) -> bool:
    root = DRAFT202012.create_resource(schema)
    pending = deque([(root, _OFFLINE_REGISTRY.resolver_with_root(root), True)])
    visited: set[int] = set()
    uses_regex = _mentions_regex(schema)
    while pending:
        resource, resolver, check_schema = pending.pop()
        contents = resource.contents
        if not isinstance(contents, dict) or id(contents) in visited:
            continue
        if contents.get("$schema", _DRAFT_URI) not in (_DRAFT_URI, f"{_DRAFT_URI}#"):
            raise SchemaError("Use Draft 2020-12 throughout the schema.")
        if check_schema:
            Draft202012Validator.check_schema(contents)
            uses_regex = uses_regex or _mentions_regex(contents)
        visited.add(id(contents))
        for keyword in ("$ref", "$dynamicRef"):
            if keyword not in contents:
                continue
            resolved = resolver.lookup(contents[keyword])
            target = resolved.contents
            if not isinstance(target, (dict, bool)):
                raise SchemaError("Reference target must be a schema.")
            pending.appendleft((DRAFT202012.create_resource(target), resolved.resolver, True))
        pending.extend(
            (child, resolver.in_subresource(child), False) for child in resource.subresources()
        )
    return uses_regex


def _validate(text: str, validator: Draft202012Validator, status: int | None = None) -> None:
    exact = read_json_object(text, exact=True)
    if exact is None:
        raise CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, status_code=status)
    try:
        valid = validator.is_valid(exact)
    except (Unresolvable, RecursionError, TypeError, ValueError, AttributeError, ArithmeticError):
        pass
    else:
        if valid:
            return
        raise CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, status_code=status)
    raise CamlockError(ErrorCode.INVALID_SCHEMA, status_code=status)


class _WorkerResult(IntEnum):
    VALID = 0
    INVALID_OUTPUT = 2
    INVALID_SCHEMA = 3


def _validation_worker() -> _WorkerResult:
    schema, text = json.load(sys.stdin, parse_float=_ExactDecimal)
    try:
        _validate(text, Draft202012Validator(schema, registry=_OFFLINE_REGISTRY))
    except CamlockError as error:
        if error.code is ErrorCode.INVALID_STRUCTURED_OUTPUT:
            return _WorkerResult.INVALID_OUTPUT
        return _WorkerResult.INVALID_SCHEMA
    return _WorkerResult.VALID


def _validate_with_deadline(text: str, schema: PreparedSchema, status: int) -> None:
    command = [sys.executable, "-I", "-S", "-c", _WORKER_ENTRY, json.dumps(_WORKER_IMPORT_ROOTS)]
    worker_env = (
        {"SYSTEMROOT": environ["SYSTEMROOT"]}
        if sys.platform == "win32" and "SYSTEMROOT" in environ
        else {}
    )
    try:
        outcome = subprocess.run(  # noqa: S603
            command,
            input=json.dumps([schema.wire, text]).encode("ascii"),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            env=worker_env,
            check=False,
            timeout=_VALIDATION_TIMEOUT,
        ).returncode
    except subprocess.TimeoutExpired:
        error = ErrorCode.TIMEOUT
    except OSError:
        error = ErrorCode.VALIDATION_UNAVAILABLE
    else:
        if outcome == _WorkerResult.VALID:
            return
        if outcome == _WorkerResult.INVALID_OUTPUT:
            error = ErrorCode.INVALID_STRUCTURED_OUTPUT
        elif outcome == _WorkerResult.INVALID_SCHEMA:
            error = ErrorCode.INVALID_SCHEMA
        else:
            error = ErrorCode.VALIDATION_UNAVAILABLE
    raise CamlockError(error, status_code=status)


def structured_result(text: str, schema: PreparedSchema, status: int) -> dict[str, Any]:
    parsed = read_json_object(text)
    if parsed is None:
        raise CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, status_code=status)
    if schema.uses_regex:
        _validate_with_deadline(text, schema, status)
    else:
        _validate(text, schema.validator, status)
    return parsed
