import sys
from ctypes import POINTER, c_void_p, cast
from dataclasses import dataclass
from hashlib import sha256
from types import ModuleType, SimpleNamespace
from typing import Any
from unittest.mock import Mock

import httpx
import pytest

from camlock import (
    CamlockError,
    Client,
    CredentialSource,
    ErrorCode,
    KeyringStore,
    Provider,
    Settings,
)

_PROVIDER = Provider.OPENROUTER
_KEY = "synthetic-key"


class Backend:
    def __init__(self) -> None:
        self.passwords: dict[tuple[str, str], str] = {}
        self.calls: list[tuple[str, str, str]] = []
        self.broken = False

    def get_password(self, service: str, username: str) -> str | None:
        self.calls.append(("get", service, username))
        if self.broken:
            raise RuntimeError(_KEY)
        return self.passwords.get((service.casefold(), username))

    def set_password(self, service: str, username: str, password: str) -> None:
        self.calls.append(("set", service, username))
        if self.broken:
            raise RuntimeError(password)
        self.passwords[service.casefold(), username] = password


@dataclass(frozen=True)
class _WindowsCredential:
    username: str
    value: str

    def __getitem__(self, name: str) -> str:
        assert name == "UserName"
        return self.username


class WinVaultKeyring(Backend):
    __module__ = "keyring.backends.Windows"

    def __init__(self) -> None:
        super().__init__()
        self.credentials: dict[str, tuple[str, str]] = {}

    def _read_credential(self, target: str) -> _WindowsCredential | None:
        self.calls.append(("get", target, ""))
        if self.broken:
            raise RuntimeError(_KEY)
        entry = self.credentials.get(target.casefold())
        return None if entry is None else _WindowsCredential(entry[0], entry[1])

    def _set_password(self, target: str, username: str, password: str) -> None:
        self.calls.append(("set", target, username))
        if self.broken:
            raise RuntimeError(password)
        self.credentials[target.casefold()] = (username, password)
        self.passwords[target.casefold(), username] = password


class Keyring(Backend):
    __module__ = "keyring.backends.macOS"

    def set_password(self, service: str, username: str, password: str) -> None:
        self.passwords.pop((service, username), None)
        if self.broken:
            raise RuntimeError(password)
        self.passwords[service, username] = password


class ChainerBackend:
    __module__ = "keyring.backends.chainer"

    def __init__(self, backends: list[Backend]) -> None:
        self.backends = backends


def _mock_keyring(monkeypatch: pytest.MonkeyPatch, selected: Backend | ChainerBackend) -> None:
    for name, contents in (
        ("keyring", {"get_keyring": lambda: selected}),
        ("keyring.backends.chainer", {"ChainerBackend": ChainerBackend}),
        ("keyring.backends.Windows", {"WinVaultKeyring": WinVaultKeyring}),
        ("keyring.backends.macOS", {"Keyring": Keyring}),
    ):
        module = ModuleType(name)
        module.__dict__.update(contents)
        monkeypatch.setitem(sys.modules, name, module)


def _assert_store_error(error: CamlockError) -> None:
    assert error.code is ErrorCode.STORE_UNAVAILABLE
    assert error.status_code is None
    assert error.__context__ is None
    assert error.__cause__ is None
    assert _KEY not in str(error)


def test_native_keyring_is_namespaced_by_app_and_provider(monkeypatch: pytest.MonkeyPatch) -> None:
    backend = WinVaultKeyring()
    _mock_keyring(monkeypatch, backend)

    first = KeyringStore("Example.App")
    second = KeyringStore("example.app")
    assert first.get_key(_PROVIDER) is None
    first.set_key(_PROVIDER, _KEY)
    second.set_key(_PROVIDER, "other-app-key")

    assert KeyringStore("Example.App").get_key(_PROVIDER) == _KEY
    assert second.get_key(_PROVIDER) == "other-app-key"
    assert set(backend.passwords.values()) == {_KEY, "other-app-key"}
    assert {username for _, username in backend.passwords} == {"openrouter"}


def test_three_providers_coexist_in_windows_keyring(monkeypatch: pytest.MonkeyPatch) -> None:
    backend = WinVaultKeyring()
    _mock_keyring(monkeypatch, backend)
    legacy_target = f"camlock:{sha256(b'example.app').hexdigest()}"
    backend.credentials[legacy_target] = ("openrouter", "openrouter-synthetic-key")
    store = KeyringStore("example.app")

    store.set_key(Provider.VERCEL, "vercel-synthetic-key")
    store.set_key(Provider.REQUESTY, "requesty-synthetic-key")

    assert store.get_key(Provider.OPENROUTER) == "openrouter-synthetic-key"
    assert store.get_key(Provider.VERCEL) == "vercel-synthetic-key"
    assert store.get_key(Provider.REQUESTY) == "requesty-synthetic-key"
    assert set(backend.credentials) == {
        legacy_target,
        f"{legacy_target}:vercel",
        f"{legacy_target}:requesty",
    }


def test_windows_primary_for_another_username_stays_unavailable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    backend = WinVaultKeyring()
    _mock_keyring(monkeypatch, backend)
    monkeypatch.setattr(
        backend, "_read_credential", lambda _: _WindowsCredential("other-account", _KEY)
    )
    settings = Settings(_PROVIDER, CredentialSource.APP_KEY)

    def unexpected_request(request: httpx.Request) -> httpx.Response:
        pytest.fail(f"Unexpected {request.method} to {request.url}")

    with httpx.Client(transport=httpx.MockTransport(unexpected_request)) as transport:
        client = Client(key_store=KeyringStore("app"), http_client=transport)
        assert client.status(settings).key_available is False
        with pytest.raises(CamlockError) as caught:
            client.test_connection(settings)
    assert caught.value.code is ErrorCode.MISSING_KEY


@pytest.mark.parametrize("concurrent_add", [False, True], ids=["new_item", "concurrent_add"])
def test_macos_failed_native_update_preserves_verified_key(
    monkeypatch: pytest.MonkeyPatch, concurrent_add: bool
) -> None:
    backend = Keyring()
    _mock_keyring(monkeypatch, backend)
    objects: dict[int, object] = {}
    writes: list[str] = []
    released: list[int] = []
    keys: list[str] = []
    broken_read = False

    def allocate(value: object) -> int:
        address = len(objects) + 1
        objects[address] = value
        return address

    def read(ref: c_void_p) -> object:
        assert ref.value is not None
        return objects[ref.value]

    def create_query(**attributes: c_void_p) -> int:
        return allocate({name: read(ref) for name, ref in attributes.items()})

    def save(query: c_void_p, changes: c_void_p | None) -> int:
        attributes = read(query)
        data = attributes if changes is None else read(changes)
        assert isinstance(attributes, dict) and isinstance(data, dict)
        entry = (attributes["kSecAttrService"], attributes["kSecAttrAccount"])
        writes.append("add" if changes is None else "update")
        if changes is not None and entry not in backend.passwords:
            return -25300
        if changes is None and concurrent_add:
            backend.passwords[entry] = "concurrent-synthetic-key"
            return -25299
        if backend.broken:
            return -25308
        backend.passwords[entry] = data["kSecValueData"].decode("utf-8")
        return 0

    def copy_matching(query: c_void_p, output: Any) -> int:
        attributes = read(query)
        assert isinstance(attributes, dict)
        assert attributes["kSecReturnData"] is True
        entry = (attributes["kSecAttrService"], attributes["kSecAttrAccount"])
        key = backend.passwords.get(entry)
        if key is None:
            return -25300
        cast(output, POINTER(c_void_p))[0] = c_void_p(allocate(key))
        return 0

    def decode(data: c_void_p) -> str:
        key = read(data)
        assert isinstance(key, str) and data.value not in released
        if broken_read:
            raise UnicodeError(key)
        return key

    def release(ref: c_void_p) -> None:
        assert ref.value is not None
        released.append(ref.value)

    def check_status(status: int) -> None:
        if status != 0:
            raise RuntimeError(status)

    generic_class = c_void_p(allocate("generic password"))
    api = ModuleType("keyring.backends.macOS.api")
    api.__dict__.update(
        _sec=SimpleNamespace(SecItemUpdate=Mock(side_effect=save)),
        _found=SimpleNamespace(
            CFDataCreate=Mock(side_effect=lambda _, data, size: allocate(data[:size])),
            CFRelease=Mock(side_effect=release),
        ),
        SecItemAdd=save,
        SecItemCopyMatching=copy_matching,
        cfstr_to_str=decode,
        create_cf=allocate,
        create_query=create_query,
        k_=lambda _: generic_class,
        error=SimpleNamespace(item_not_found=-25300),
        Error=SimpleNamespace(raise_for_status=check_status),
    )
    monkeypatch.setitem(sys.modules, api.__name__, api)

    def accept(request: httpx.Request) -> httpx.Response:
        keys.append(request.headers["authorization"])
        return httpx.Response(200, json={"data": {"is_management_key": False}})

    settings = Settings(_PROVIDER, CredentialSource.APP_KEY)
    store = KeyringStore("example.app")
    with httpx.Client(transport=httpx.MockTransport(accept)) as http:
        client = Client(key_store=store, http_client=http)
        assert client.status(settings).key_available is False
        assert client.configure(settings, api_key=_KEY) == settings
        backend.broken = True
        with pytest.raises(CamlockError) as caught:
            client.configure(settings, api_key="new-synthetic-key")
        _assert_store_error(caught.value)
        backend.broken = False
        assert client.status(settings).key_available
        client.test_connection(settings)
        broken_read = True
        with pytest.raises(CamlockError) as caught:
            client.status(settings)
        _assert_store_error(caught.value)

    expected_writes = (
        ["update", "add", "update", "update"]
        if concurrent_add
        else [
            "update",
            "add",
            "update",
        ]
    )
    assert writes == expected_writes
    assert keys == [f"Bearer {_KEY}", "Bearer new-synthetic-key", f"Bearer {_KEY}"]
    expected_releases = sorted(address for address in objects if address != generic_class.value)
    assert sorted(released) == expected_releases


@pytest.mark.parametrize(
    "selected_module", ["keyring.backends.null", "keyring.backends.fail", "keyrings.alt.file"]
)
def test_unapproved_backend_cannot_receive_the_key(
    monkeypatch: pytest.MonkeyPatch, selected_module: str
) -> None:
    backend = type("Keyring", (Backend,), {"__module__": selected_module})()
    _mock_keyring(monkeypatch, backend)
    store = KeyringStore("example.app")

    with pytest.raises(CamlockError) as caught:
        store.set_key(_PROVIDER, _KEY)
    _assert_store_error(caught.value)
    with pytest.raises(CamlockError) as caught:
        store.get_key(_PROVIDER)
    _assert_store_error(caught.value)
    assert backend.calls == []


@pytest.mark.parametrize("class_name", ["DBusKeyring", "DBusKeyringKWallet4"])
def test_kwallet_is_excluded_before_reading_or_writing(
    monkeypatch: pytest.MonkeyPatch, class_name: str
) -> None:
    module = ModuleType("keyring.backends.kwallet")
    backend_class = type(class_name, (Backend,), {"__module__": module.__name__})
    setattr(module, class_name, backend_class)
    monkeypatch.setitem(sys.modules, module.__name__, module)
    backend = backend_class()
    _mock_keyring(monkeypatch, backend)
    store = KeyringStore("example.app")

    with pytest.raises(CamlockError) as caught:
        store.get_key(_PROVIDER)
    _assert_store_error(caught.value)
    with pytest.raises(CamlockError) as caught:
        store.set_key(_PROVIDER, _KEY)
    _assert_store_error(caught.value)
    assert backend.calls == []


def test_chainer_selects_one_native_backend(monkeypatch: pytest.MonkeyPatch) -> None:
    plaintext = Backend()
    first_native = WinVaultKeyring()
    second_native = WinVaultKeyring()
    _mock_keyring(monkeypatch, ChainerBackend([plaintext, first_native, second_native]))
    store = KeyringStore("example.app")

    assert store.get_key(_PROVIDER) is None
    store.set_key(_PROVIDER, _KEY)
    assert store.get_key(_PROVIDER) == _KEY

    ((service, username),) = first_native.passwords
    assert first_native.calls == [
        ("get", service, ""),
        ("set", service, username),
        ("get", service, ""),
    ]
    assert plaintext.calls == second_native.calls == []


def test_chainer_with_only_third_party_backends_is_unavailable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    plaintext = Backend()
    _mock_keyring(monkeypatch, ChainerBackend([plaintext]))

    with pytest.raises(CamlockError) as caught:
        KeyringStore("example.app").set_key(_PROVIDER, _KEY)

    _assert_store_error(caught.value)
    assert plaintext.calls == []


def test_keyring_backend_exceptions_are_safe(monkeypatch: pytest.MonkeyPatch) -> None:
    backend = WinVaultKeyring()
    backend.broken = True
    _mock_keyring(monkeypatch, backend)
    store = KeyringStore("example.app")

    with pytest.raises(CamlockError) as caught:
        store.get_key(_PROVIDER)
    _assert_store_error(caught.value)
    with pytest.raises(CamlockError) as caught:
        store.set_key(_PROVIDER, _KEY)
    _assert_store_error(caught.value)


def test_missing_keyring_extra_is_an_actionable_store_error(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    monkeypatch.setitem(sys.modules, "keyring", None)

    with pytest.raises(CamlockError) as caught:
        KeyringStore("example.app").get_key(_PROVIDER)

    _assert_store_error(caught.value)
