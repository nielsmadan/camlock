from collections.abc import Callable, Iterator
from contextlib import ExitStack, contextmanager
from ctypes import byref, c_char_p, c_int32, c_long, c_void_p
from hashlib import sha256
from importlib import import_module
from types import ModuleType
from typing import Protocol, cast

from .contracts import Provider
from .errors import CamlockError, ErrorCode

_MACOS = ("keyring.backends.macOS", "Keyring")
_WINDOWS = ("keyring.backends.Windows", "WinVaultKeyring")
_NATIVE_BACKENDS = frozenset(
    {
        _MACOS,
        _WINDOWS,
        ("keyring.backends.SecretService", "Keyring"),
        ("keyring.backends.libsecret", "Keyring"),
    }
)


class _Backend(Protocol):
    def get_password(self, service: str, username: str) -> str | None: ...

    def set_password(self, service: str, username: str, password: str) -> None: ...


class _WindowsCredential(Protocol):
    def __getitem__(self, name: str) -> str: ...

    @property
    def value(self) -> str: ...


class _WindowsBackend(Protocol):
    def _read_credential(self, target: str) -> _WindowsCredential | None: ...

    def _set_password(self, target: str, username: str, password: str) -> None: ...


@contextmanager
def _macos_query(
    service: str, username: str
) -> Iterator[tuple[ModuleType, Callable[[int | None], c_void_p], dict[str, c_void_p]]]:
    api = import_module("keyring.backends.macOS.api")
    release = api._found.CFRelease
    release.argtypes = (c_void_p,)
    release.restype = None

    with ExitStack() as resources:

        def own(value: int | None) -> c_void_p:
            if not value:
                raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
            ref = c_void_p(value)
            resources.callback(release, ref)
            return ref

        match = {
            "kSecClass": api.k_("kSecClassGenericPassword"),
            "kSecAttrService": own(api.create_cf(service)),
            "kSecAttrAccount": own(api.create_cf(username)),
        }
        yield api, own, match


def _read_macos_password(service: str, username: str) -> str | None:
    with _macos_query(service, username) as (api, own, match):
        query = own(
            api.create_query(
                **match,
                kSecMatchLimit=api.k_("kSecMatchLimitOne"),
                kSecReturnData=own(api.create_cf(True)),
            )
        )
        result = c_void_p()
        status = api.SecItemCopyMatching(query, byref(result))
        data = own(result.value) if result.value else None
        if status == api.error.item_not_found:
            return None
        api.Error.raise_for_status(status)
        if data is None:
            raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
        return cast(str, api.cfstr_to_str(data))


def _set_macos_password(service: str, username: str, password: str) -> None:
    with _macos_query(service, username) as (api, own, match):
        update = api._sec.SecItemUpdate
        update.argtypes = (c_void_p, c_void_p)
        update.restype = c_int32
        create_data = api._found.CFDataCreate
        create_data.argtypes = (c_void_p, c_char_p, c_long)
        create_data.restype = c_void_p

        encoded = password.encode("utf-8")
        data = own(create_data(None, encoded, len(encoded)))
        query = own(api.create_query(**match))
        changes = own(api.create_query(kSecValueData=data))
        status = update(query, changes)
        if status == api.error.item_not_found:
            item = own(api.create_query(**match, kSecValueData=data))
            status = api.SecItemAdd(item, None)
            if status == -25299:  # errSecDuplicateItem after a concurrent add
                status = update(query, changes)
        api.Error.raise_for_status(status)


def _native_backend() -> _Backend:
    selected = import_module("keyring").get_keyring()
    chainer = import_module("keyring.backends.chainer").ChainerBackend
    candidates = selected.backends if type(selected) is chainer else (selected,)
    for candidate in candidates:
        backend_type = type(candidate)
        module, name = _backend_name(candidate)
        if (module, name) in _NATIVE_BACKENDS and getattr(
            import_module(module), name
        ) is backend_type:
            return cast(_Backend, candidate)
    raise CamlockError(ErrorCode.STORE_UNAVAILABLE)


def _backend_name(backend: _Backend) -> tuple[str, str]:
    backend_type = type(backend)
    return backend_type.__module__, backend_type.__name__


class KeyringStore:
    def __init__(self, app_id: str) -> None:
        if not isinstance(app_id, str) or not app_id.strip():
            raise CamlockError(ErrorCode.INVALID_SETTINGS)
        app_digest = sha256(app_id.encode("utf-8", errors="surrogatepass")).hexdigest()
        self._service = f"camlock:{app_digest}"

    def _windows_target(self, provider: Provider) -> str:
        # WinVaultKeyring keys entries solely by target; keep OpenRouter on the 0.4.0 slot.
        if provider is Provider.OPENROUTER:
            return self._service
        return f"{self._service}:{provider.value}"

    def get_key(self, provider: Provider) -> str | None:
        try:
            backend = _native_backend()
            name = _backend_name(backend)
            if name == _MACOS:
                return _read_macos_password(self._service, provider.value)
            if name == _WINDOWS:
                credential = cast(_WindowsBackend, backend)._read_credential(
                    self._windows_target(provider)
                )
                if credential is None or credential["UserName"] != provider.value:
                    return None
                return credential.value
            return backend.get_password(self._service, provider.value)
        except Exception:  # noqa: BLE001, S110
            pass
        raise CamlockError(ErrorCode.STORE_UNAVAILABLE)

    def set_key(self, provider: Provider, key: str) -> None:
        try:
            backend = _native_backend()
            name = _backend_name(backend)
            if name == _MACOS:
                _set_macos_password(self._service, provider.value, key)
            elif name == _WINDOWS:
                cast(_WindowsBackend, backend)._set_password(
                    self._windows_target(provider), provider.value, key
                )
            else:
                backend.set_password(self._service, provider.value, key)
        except Exception:  # noqa: BLE001, S110
            pass
        else:
            return
        raise CamlockError(ErrorCode.STORE_UNAVAILABLE)
