import json
import subprocess
import sys
import threading
import time
from collections import deque
from collections.abc import Mapping
from contextlib import suppress
from dataclasses import dataclass
from decimal import Decimal
from enum import IntEnum
from fractions import Fraction
from os import environ
from pathlib import Path
from queue import Empty, Queue
from typing import Any, Self

from jsonschema import Draft202012Validator
from jsonschema.exceptions import SchemaError
from jsonschema_specifications import REGISTRY  # type: ignore[import-untyped]
from referencing import Registry
from referencing.exceptions import Unresolvable
from referencing.jsonschema import DRAFT202012, SchemaRegistry, UnknownDialect

from ._json import finite_float, read_json_object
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


class _ExactDecimal(float):
    # Keep the float type for jsonschema's integer check.
    __slots__ = ("_decimal",)

    _decimal: Decimal

    def __new__(cls, lexeme: str) -> Self:
        if len(lexeme) > _MAX_DECIMAL_DIGITS:
            raise ValueError("JSON decimal exceeds the supported precision.")
        binary = finite_float(lexeme)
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
    exact = read_json_object(text, parse_float=_ExactDecimal)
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
    if "--batch" in sys.argv:
        return _batch_validation_worker()
    schema, text = json.load(sys.stdin, parse_float=_ExactDecimal)
    try:
        _validate(text, Draft202012Validator(schema, registry=_OFFLINE_REGISTRY))
    except CamlockError as error:
        if error.code is ErrorCode.INVALID_STRUCTURED_OUTPUT:
            return _WorkerResult.INVALID_OUTPUT
        return _WorkerResult.INVALID_SCHEMA
    return _WorkerResult.VALID


def _batch_validation_worker() -> _WorkerResult:
    schema = json.loads(sys.stdin.readline(), parse_float=_ExactDecimal)
    validator = Draft202012Validator(schema, registry=_OFFLINE_REGISTRY)
    for line in sys.stdin:
        result = _WorkerResult.VALID
        try:
            _validate(json.loads(line), validator)
        except CamlockError as error:
            if error.code is ErrorCode.INVALID_STRUCTURED_OUTPUT:
                result = _WorkerResult.INVALID_OUTPUT
            else:
                result = _WorkerResult.INVALID_SCHEMA
        except (ValueError, TypeError, RecursionError):
            result = _WorkerResult.INVALID_SCHEMA
        sys.stdout.write(f"{int(result)}\n")
        sys.stdout.flush()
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


def _worker_env() -> dict[str, str]:
    return (
        {"SYSTEMROOT": environ["SYSTEMROOT"]}
        if sys.platform == "win32" and "SYSTEMROOT" in environ
        else {}
    )


def _read_lines(stream: Any, queue: "Queue[str]") -> None:
    try:
        for raw in iter(stream.readline, b""):
            queue.put(raw.decode("ascii", errors="replace").strip())
    except (OSError, ValueError):
        pass
    queue.put("")


def _write_lines(stream: Any, queue: "Queue[bytes | None]") -> None:
    while True:
        try:
            chunk = queue.get()
        except OSError:
            return
        if chunk is None:
            return
        try:
            stream.write(chunk)
            stream.flush()
        except (OSError, ValueError):
            return


def _close_pipe(pipe: Any) -> None:
    if pipe is None:
        return
    with suppress(OSError):
        pipe.close()


def _close_proc(proc: subprocess.Popen[bytes], *, graceful: bool = False) -> None:
    if graceful:
        _close_pipe(proc.stdin)
        try:
            proc.wait(timeout=1.0)
        except subprocess.TimeoutExpired:
            proc.kill()
            with suppress(subprocess.TimeoutExpired):
                proc.wait(timeout=1.0)
    else:
        proc.kill()
        with suppress(subprocess.TimeoutExpired):
            proc.wait(timeout=1.0)
    _close_pipe(proc.stdin)
    _close_pipe(proc.stdout)


class BatchSchemaValidator:
    def __init__(self, schema: PreparedSchema, *, page_timeout: float) -> None:
        self._schema = schema
        self._deadline = time.monotonic() + page_timeout
        self._budget_hit = False
        self._proc: subprocess.Popen[bytes] | None = None
        self._queue: Queue[str] = Queue()
        self._write_queue: Queue[bytes | None] = Queue()
        self._threads: list[threading.Thread] = []

    def __enter__(self) -> Self:
        return self

    def __exit__(self, *args: object) -> None:
        self._shutdown()

    @property
    def budget_exhausted(self) -> bool:
        return self._budget_hit or time.monotonic() >= self._deadline

    def _shutdown(self) -> None:
        proc = self._proc
        self._proc = None
        if proc is None:
            return
        self._write_queue.put(None)
        _close_proc(proc, graceful=True)
        for thread in self._threads:
            if thread.is_alive():
                thread.join(timeout=0.5)
        self._threads = []

    def check_budget(self, status: int) -> None:
        if self.budget_exhausted:
            raise CamlockError(ErrorCode.TIMEOUT, status_code=status)

    def validate(self, text: str, status: int) -> dict[str, Any]:
        if not self._schema.uses_regex:
            return structured_result(text, self._schema, status)
        remaining = self._deadline - time.monotonic()
        if remaining <= 0:
            raise CamlockError(ErrorCode.TIMEOUT, status_code=status)
        parsed = read_json_object(text)
        if parsed is None:
            raise CamlockError(ErrorCode.INVALID_STRUCTURED_OUTPUT, status_code=status)
        clipped = remaining < _VALIDATION_TIMEOUT
        budget = remaining if clipped else _VALIDATION_TIMEOUT
        self._validate_with_worker(text, status, budget, clipped)
        return parsed

    def _spawn(self) -> subprocess.Popen[bytes]:
        command = [
            sys.executable,
            "-I",
            "-S",
            "-c",
            _WORKER_ENTRY,
            json.dumps(_WORKER_IMPORT_ROOTS),
            "--batch",
        ]
        proc = subprocess.Popen(  # noqa: S603
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env=_worker_env(),
        )
        self._queue = Queue()
        self._write_queue = Queue()
        try:
            reader = threading.Thread(
                target=_read_lines, args=(proc.stdout, self._queue), daemon=True
            )
            reader.start()
            writer = threading.Thread(
                target=_write_lines, args=(proc.stdin, self._write_queue), daemon=True
            )
            writer.start()
        except (OSError, RuntimeError):
            _close_proc(proc)
            raise
        self._threads = [reader, writer]
        self._write_queue.put(json.dumps(self._schema.wire).encode("ascii") + b"\n")
        return proc

    def _kill(self) -> None:
        proc = self._proc
        self._proc = None
        if proc is not None:
            _close_proc(proc)

    def _validate_with_worker(self, text: str, status: int, budget: float, clipped: bool) -> None:
        error: ErrorCode | None = None
        if self._proc is None:
            try:
                self._proc = self._spawn()
            except (OSError, RuntimeError):
                self._proc = None
                error = ErrorCode.VALIDATION_UNAVAILABLE
        outcome: int | None = None
        if error is None and self._proc is not None:
            self._write_queue.put(json.dumps(text).encode("ascii") + b"\n")
            try:
                line = self._queue.get(timeout=budget)
            except Empty:
                self._kill()
                if clipped:
                    self._budget_hit = True
                error = ErrorCode.TIMEOUT
            else:
                if line in ("0", "2", "3"):
                    outcome = int(line)
                else:
                    self._kill()
                    error = ErrorCode.VALIDATION_UNAVAILABLE
        if error is None:
            if outcome == _WorkerResult.VALID:
                return
            if outcome == _WorkerResult.INVALID_OUTPUT:
                error = ErrorCode.INVALID_STRUCTURED_OUTPUT
            elif outcome == _WorkerResult.INVALID_SCHEMA:
                error = ErrorCode.INVALID_SCHEMA
            else:
                error = ErrorCode.VALIDATION_UNAVAILABLE
        raise CamlockError(error, status_code=status)
