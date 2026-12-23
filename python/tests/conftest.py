import traceback
from collections.abc import Mapping
from typing import Any

import httpx
import pytest

from camlock import CamlockError, ErrorCode, Provider

SENSITIVE_KEY = "synthetic-sensitive-key"


class MemoryStore:
    def __init__(self, keys: Mapping[Provider, str | None] | None = None) -> None:
        self.keys: dict[Provider, str | None] = {} if keys is None else dict(keys)
        self.actions: list[tuple[str, Provider, str | None]] = []

    def get_key(self, provider: Provider) -> str | None:
        self.actions.append(("get", provider, None))
        return self.keys.get(provider)

    def set_key(self, provider: Provider, key: str) -> None:
        self.actions.append(("set", provider, key))
        self.keys[provider] = key


class BrokenStore:
    def get_key(self, provider: Provider) -> str | None:
        raise OSError(SENSITIVE_KEY)

    def set_key(self, provider: Provider, key: str) -> None:
        raise OSError(key)


def _safe_error(error: CamlockError, code: ErrorCode, status: int | None = None) -> None:
    assert error.code is code
    assert error.status_code == status
    assert error.__context__ is None
    assert error.__cause__ is None
    trace = "".join(traceback.format_exception(error))
    assert SENSITIVE_KEY not in trace
    assert "Synthetic prompt" not in trace


def _no_request(request: httpx.Request) -> httpx.Response:
    pytest.fail(f"Unexpected network request to {request.url}")


def _fixture_response(case: dict[str, Any]) -> httpx.Response:
    return httpx.Response(
        case["status"],
        headers=case.get("headers"),
        json=case.get("body"),
        content=case.get("content"),
    )
