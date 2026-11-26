import getpass
import json
import os
import runpy
import sys
import tomllib
import warnings
from collections.abc import Callable, Sequence
from io import StringIO
from pathlib import Path
from types import ModuleType
from typing import Protocol, cast

import httpx
import pytest

import camlock.cli as terminal_cli
from camlock import (
    CamlockError,
    Client,
    CredentialSource,
    ErrorCode,
    Provider,
    Settings,
    configure_cli,
)

_EXAMPLE = Path(__file__).resolve().parents[1] / "examples" / "cli.py"
_ENV_NAME = "OPENROUTER_API_KEY"
_ENV = Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT)
_APP = Settings(Provider.OPENROUTER, CredentialSource.APP_KEY)
_ENV_KEY = "synthetic-environment-key"
_APP_KEY = "synthetic-new-app-key"
_OLD_KEY = "synthetic-old-app-key"


class _ExampleMain(Protocol):
    def __call__(self, argv: Sequence[str], *, client: Client) -> int: ...


class _Store:
    def __init__(self) -> None:
        self.key = _OLD_KEY
        self.reads: list[Provider] = []
        self.writes: list[tuple[Provider, str]] = []

    def get_key(self, provider: Provider) -> str:
        self.reads.append(provider)
        return self.key

    def set_key(self, provider: Provider, key: str) -> None:
        self.writes.append((provider, key))
        self.key = key


def _no_request(request: httpx.Request) -> httpx.Response:
    pytest.fail(f"Unexpected request to {request.url}")


def _no_secret(prompt: str) -> str:
    pytest.fail("Unexpected app key prompt")


def _script(*answers: str | type[BaseException]) -> Callable[[str], str]:
    remaining = iter(answers)

    def read(prompt: str) -> str:
        answer = next(remaining)
        if isinstance(answer, str):
            return answer
        raise answer

    return read


def _accept() -> httpx.Response:
    return httpx.Response(200, json={"data": {"is_management_key": False}})


@pytest.mark.parametrize(
    "answers,with_store",
    [
        (("",), True),
        (("other-provider",), True),
        ((EOFError,), True),
        (("openrouter", KeyboardInterrupt), True),
        (("openrouter", ""), True),
        (("openrouter", "no"), False),
        (("openrouter", "no", "no"), True),
        (("openrouter", "no", EOFError), True),
    ],
)
def test_declining_or_canceling_setup_has_no_side_effects(
    answers: tuple[str | type[BaseException], ...], with_store: bool
) -> None:
    store = _Store()
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(
            key_store=store if with_store else None,
            environ={_ENV_NAME: _ENV_KEY},
            http_client=transport,
        )
        assert (
            configure_cli(
                client, read=_script(*answers), read_secret=_no_secret, write=lambda _: None
            )
            is None
        )
    assert store.reads == []
    assert store.writes == []


def test_environment_key_is_verified_only_after_affirmative_input() -> None:
    approved = False
    prompts: list[str] = []
    output: list[str] = []
    store = _Store()

    def read(prompt: str) -> str:
        nonlocal approved
        prompts.append(prompt)
        if _ENV_NAME in prompt:
            approved = True
            return " YES "
        return "openrouter"

    def send(request: httpx.Request) -> httpx.Response:
        assert approved
        assert (request.method, request.url.path) == ("GET", "/api/v1/key")
        assert request.headers["Authorization"] == f"Bearer {_ENV_KEY}"
        return _accept()

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={_ENV_NAME: _ENV_KEY}, key_store=store, http_client=transport)
        assert configure_cli(client, read=read, read_secret=_no_secret, write=output.append) == _ENV

    assert "https://openrouter.ai/settings/keys" in output
    assert "Create a regular API key on your OpenRouter API Keys page." in output
    assert _ENV_NAME in prompts[1]
    assert all(_ENV_KEY not in line for line in output + prompts)
    assert store.reads == []
    assert store.writes == []


def test_selected_environment_key_can_disappear_without_falling_back() -> None:
    environment = {_ENV_NAME: _ENV_KEY}
    store = _Store()

    def read(prompt: str) -> str:
        if _ENV_NAME in prompt:
            del environment[_ENV_NAME]
            return "yes"
        return "openrouter"

    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(environ=environment, key_store=store, http_client=transport)
        with pytest.raises(CamlockError) as caught:
            configure_cli(client, read=read, read_secret=_no_secret, write=lambda _: None)
        assert caught.value.code is ErrorCode.MISSING_KEY
    assert store.reads == []
    assert store.writes == []


def test_no_store_or_environment_returns_setup_guidance() -> None:
    output: list[str] = []
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(environ={}, http_client=transport)
        assert (
            configure_cli(
                client, read=_script("openrouter"), read_secret=_no_secret, write=output.append
            )
            is None
        )
    assert "OPENROUTER_API_KEY is missing or empty." in output


@pytest.mark.parametrize("answer", ["", EOFError, KeyboardInterrupt])
def test_app_key_prompt_can_be_cancelled(answer: str | type[BaseException]) -> None:
    store = _Store()
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        client = Client(environ={}, key_store=store, http_client=transport)
        assert (
            configure_cli(
                client,
                read=_script("openrouter", "yes"),
                read_secret=_script(answer),
                write=lambda _: None,
            )
            is None
        )
    assert store.writes == []


@pytest.mark.parametrize("mode", ["edited_key", "interrupted", "noninteractive"])
def test_windows_hidden_prompt_uses_console_input(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], mode: str
) -> None:
    class InteractiveInput(StringIO):
        def isatty(self) -> bool:
            return True

    chars = iter(f"\b{_APP_KEY}x\b\x00y\xe0z\r" if mode == "edited_key" else "partial\x03")
    console: list[str] = []
    output: list[str] = []
    verified: list[str] = []
    store = _Store()
    msvcrt = ModuleType("msvcrt")
    msvcrt.__dict__.update(getwch=lambda: next(chars), putwch=console.append)
    assert terminal_cli.__file__ is not None

    with monkeypatch.context() as windows:
        windows.setattr(sys, "platform", "win32")
        windows.setitem(sys.modules, "msvcrt", msvcrt)
        configure = runpy.run_path(terminal_cli.__file__, run_name="camlock._windows_cli_test")[
            "configure_cli"
        ]
    monkeypatch.setattr(
        sys, "stdin", StringIO() if mode == "noninteractive" else InteractiveInput()
    )

    def send(request: httpx.Request) -> httpx.Response:
        verified.append(request.headers["Authorization"])
        return _accept()

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={}, key_store=store, http_client=transport)
        selected = configure(client, read=_script("openrouter", "yes"), write=output.append)

    captured = capsys.readouterr()
    assert captured.out == captured.err == ""
    if mode == "edited_key":
        assert selected == _APP
        assert verified == [f"Bearer {_APP_KEY}"]
        assert store.writes == [(Provider.OPENROUTER, _APP_KEY)]
    else:
        assert selected is None
        assert verified == []
        assert store.writes == []
    assert store.reads == []
    if mode == "noninteractive":
        assert console == []
        assert "This terminal cannot hide key input." in output
    else:
        assert "".join(console) == "Dedicated app key (Enter to cancel): \r\n"


@pytest.mark.skipif(os.name != "posix", reason="Requires POSIX terminal controls")
@pytest.mark.parametrize("can_hide", [True, False])
def test_default_reader_checks_terminal_echo_before_reading(
    monkeypatch: pytest.MonkeyPatch, can_hide: bool
) -> None:
    import termios

    output: list[str] = []
    key_checks: list[str] = []
    terminal_output = StringIO()
    actual_set = termios.tcsetattr

    def unavailable(*args: object) -> int:
        raise OSError("No controlling terminal")

    def cannot_hide(fd: int, when: int, attributes: list[object]) -> None:
        warnings.simplefilter("ignore", getpass.GetPassWarning)

    def send(request: httpx.Request) -> httpx.Response:
        key_checks.append(request.headers["Authorization"])
        return _accept()

    master, slave = os.openpty()

    class TerminalInput:
        def fileno(self) -> int:
            return slave

        def readline(self) -> str:
            assert termios.tcgetattr(slave)[3] & termios.ECHO == 0
            return _APP_KEY + "\n"

    try:
        original = termios.tcgetattr(slave)
        original[3] |= termios.ECHO
        actual_set(slave, termios.TCSANOW, original)
        monkeypatch.setattr(os, "open", unavailable)
        monkeypatch.setattr("sys.stdin", TerminalInput())
        monkeypatch.setattr("sys.stderr", terminal_output)
        if not can_hide:
            monkeypatch.setattr(termios, "tcsetattr", cannot_hide)
        with (
            warnings.catch_warnings(),
            httpx.Client(transport=httpx.MockTransport(send)) as transport,
        ):
            client = Client(environ={}, key_store=_Store(), http_client=transport)
            settings = configure_cli(client, read=_script("openrouter", "yes"), write=output.append)
        assert termios.tcgetattr(slave) == original
    finally:
        os.close(slave)
        os.close(master)

    if can_hide:
        assert settings == _APP
        assert key_checks == [f"Bearer {_APP_KEY}"]
        assert terminal_output.getvalue() == "Dedicated app key (Enter to cancel): \n"
    else:
        assert settings is None
        assert "This terminal cannot hide key input." in output
        assert key_checks == []


def test_interrupt_after_app_key_write_propagates() -> None:
    class InterruptedStore(_Store):
        def set_key(self, provider: Provider, key: str) -> None:
            super().set_key(provider, key)
            raise KeyboardInterrupt

    store = InterruptedStore()
    with httpx.Client(transport=httpx.MockTransport(lambda _: _accept())) as transport:
        client = Client(environ={}, key_store=store, http_client=transport)
        with pytest.raises(KeyboardInterrupt):
            configure_cli(client, read=_script("openrouter", "yes"), read_secret=_script(_APP_KEY))

    assert store.key == _APP_KEY


def test_example_reopens_config_and_runs_local_status_and_both_tasks(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    example = runpy.run_path(str(_EXAMPLE))
    main = cast(_ExampleMain, example["main"])
    config = tmp_path / "example.toml"
    argv = ["--config", str(config)]
    label = {"label": {"category": "billing", "reason": "Two charges"}}
    replies = iter(("Synthetic\t summary\r\nLine \x1b[2J\x9b1A", json.dumps(label)))
    requests: list[tuple[str, str]] = []
    environment = {_ENV_NAME: _ENV_KEY}
    store = _Store()

    def send(request: httpx.Request) -> httpx.Response:
        requests.append((request.method, request.url.path))
        assert request.headers["Authorization"] == f"Bearer {environment[_ENV_NAME]}"
        if request.method == "GET":
            return _accept()
        payload = json.loads(request.content)
        if payload.get("response_format") is None:
            assert payload["model"] == "openai/gpt-5.6-luna"
        else:
            assert payload["model"] == "openai/gpt-5.6-terra"
            schema = payload["response_format"]["json_schema"]
            assert schema["strict"] is True
            assert schema["schema"]["additionalProperties"] is False
            nested = schema["schema"]["properties"]["label"]
            assert nested["required"] == ["category", "reason"]
            assert nested["additionalProperties"] is False
        return httpx.Response(
            200,
            json={
                "model": payload["model"],
                "choices": [{"finish_reason": "stop", "message": {"content": next(replies)}}],
            },
        )

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(
            example["_TASKS"], key_store=store, environ=environment, http_client=transport
        )
        assert main([*argv, "status"], client=client) == 0
        assert "Camlock is unconfigured." in capsys.readouterr().out
        monkeypatch.setattr("sys.stdin", StringIO("openrouter\nyes\n"))
        assert main([*argv, "configure"], client=client) == 0
        output = capsys.readouterr().out
        assert f"Use {_ENV_NAME} and test the connection?" in output
        assert _ENV_KEY not in output
        assert tomllib.loads(config.read_text()) == {"camlock": _ENV.to_mapping()}

        reopened = Client(
            example["_TASKS"], key_store=store, environ=environment, http_client=transport
        )
        environment[_ENV_NAME] = "synthetic-replacement-environment-key"
        assert main([*argv, "status"], client=reopened) == 0
        assert "Credential source environment\nAPI key available." in capsys.readouterr().out
        assert requests == [("GET", "/api/v1/key")]
        assert main([*argv, "test"], client=reopened) == 0
        assert capsys.readouterr().out == "OpenRouter accepted the API key.\n"
        assert main([*argv, "complete", "summary"], client=reopened) == 0
        assert capsys.readouterr().out == "Synthetic\t summary\nLine \\x1b[2J\\x9b1A\n"
        assert main([*argv, "complete", "label"], client=reopened) == 0
        assert json.loads(capsys.readouterr().out) == label

        del environment[_ENV_NAME]
        assert main([*argv, "status"], client=reopened) == 0
        assert "Set OPENROUTER_API_KEY" in capsys.readouterr().out
        assert main([*argv, "test"], client=reopened) == 1
        assert "Set OPENROUTER_API_KEY" in capsys.readouterr().err
        environment[_ENV_NAME] = f"{_ENV_KEY} has whitespace"
        assert main([*argv, "test"], client=reopened) == 1
        error = capsys.readouterr().err
        assert "malformed_key" in error
        assert "Set OPENROUTER_API_KEY" in error
        assert _ENV_KEY not in error

    assert requests == [("GET", "/api/v1/key")] * 2 + [("POST", "/api/v1/chat/completions")] * 2
    assert store.reads == []
    assert store.writes == []


@pytest.mark.parametrize(
    "initial,remote_status,expected_exit,expected_message",
    [
        (_APP, 401, 1, "key_rejected"),
        (_APP, 200, 0, "Connection configured."),
        (_ENV, 200, 1, "Could not save the Camlock config file."),
    ],
)
def test_app_key_rotation_and_failed_source_switch_keep_existing_settings(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    initial: Settings,
    remote_status: int,
    expected_exit: int,
    expected_message: str,
) -> None:
    def configure(client: Client) -> Settings | None:
        return configure_cli(client, read_secret=_script(_APP_KEY))

    monkeypatch.setattr("camlock.configure_cli", configure)
    main = cast(_ExampleMain, runpy.run_path(str(_EXAMPLE))["main"])
    config = tmp_path / "example.toml"
    original = (
        f'[camlock]\nprovider = "openrouter"\ncredential_source = "{initial.credential_source}"\n'
    )
    config.write_text(original)
    store = _Store()
    replacements: list[Path] = []
    key_checks: list[str] = []

    def fail_replace(temp: Path, target: Path) -> Path:
        replacements.append(target)
        assert temp.parent == config.parent
        assert tomllib.loads(temp.read_text()) == {"camlock": _APP.to_mapping()}
        raise OSError("Synthetic replacement failure")

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, request.url.path) == ("GET", "/api/v1/key")
        assert store.key == _OLD_KEY
        key_checks.append(request.headers["Authorization"])
        return _accept() if remote_status == 200 else httpx.Response(remote_status, text=_APP_KEY)

    monkeypatch.setattr(Path, "replace", fail_replace)
    monkeypatch.setattr("sys.stdin", StringIO("openrouter\nno\nyes\n"))
    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={_ENV_NAME: _ENV_KEY}, key_store=store, http_client=transport)
        assert main(["--config", str(config), "configure"], client=client) == expected_exit
        output = capsys.readouterr()
        assert expected_message in output.out + output.err
        assert _APP_KEY not in output.out + output.err
        assert main(["--config", str(config), "status"], client=client) == 0
        assert f"Credential source {initial.credential_source}" in capsys.readouterr().out

    assert key_checks == [f"Bearer {_APP_KEY}"]
    assert store.key == (_APP_KEY if remote_status == 200 else _OLD_KEY)
    assert store.writes == ([(Provider.OPENROUTER, _APP_KEY)] if remote_status == 200 else [])
    assert replacements == ([config] if initial == _ENV else [])
    assert config.read_text() == original
    assert list(tmp_path.iterdir()) == [config]


def test_example_switches_sources_through_config_symlink(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    config = tmp_path / "example.toml"
    config.write_text('[camlock]\nprovider = "openrouter"\ncredential_source = "app_key"\n')
    linked_config = tmp_path / "linked.toml"
    try:
        linked_config.symlink_to(config.name)
    except OSError:
        if os.name == "posix":
            raise
        pytest.skip("Symlink creation unavailable")
    main = cast(_ExampleMain, runpy.run_path(str(_EXAMPLE))["main"])
    monkeypatch.setattr("sys.stdin", StringIO("openrouter\nyes\n"))
    with httpx.Client(transport=httpx.MockTransport(lambda _: _accept())) as transport:
        client = Client(environ={_ENV_NAME: _ENV_KEY}, key_store=_Store(), http_client=transport)
        assert main(["--config", str(linked_config), "configure"], client=client) == 0

    assert linked_config.readlink() == Path(config.name)
    assert tomllib.loads(config.read_text()) == {"camlock": _ENV.to_mapping()}


def test_example_rotation_rereads_selector_after_verification(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    def configure(client: Client) -> Settings | None:
        return configure_cli(
            client, read=_script("openrouter", "yes"), read_secret=_script(_APP_KEY)
        )

    monkeypatch.setattr("camlock.configure_cli", configure)
    main = cast(_ExampleMain, runpy.run_path(str(_EXAMPLE))["main"])
    config = tmp_path / "example.toml"
    config.write_text('[camlock]\nprovider = "openrouter"\ncredential_source = "app_key"\n')
    store = _Store()

    def send(request: httpx.Request) -> httpx.Response:
        assert (request.method, request.url.path) == ("GET", "/api/v1/key")
        assert request.headers["Authorization"] == f"Bearer {_APP_KEY}"
        config.write_text('[camlock]\nprovider = "openrouter"\ncredential_source = "environment"\n')
        return _accept()

    with httpx.Client(transport=httpx.MockTransport(send)) as transport:
        client = Client(environ={}, key_store=store, http_client=transport)
        assert main(["--config", str(config), "configure"], client=client) == 0

    assert tomllib.loads(config.read_text()) == {"camlock": _APP.to_mapping()}
    assert store.writes == [(Provider.OPENROUTER, _APP_KEY)]


@pytest.mark.parametrize(
    "content,message",
    [
        (None, "Could not read the Camlock config file."),
        (b"\xff", "The Camlock config file is invalid UTF-8 TOML."),
        (b"[camlock", "The Camlock config file is invalid UTF-8 TOML."),
        (
            b"[camlock]\ncredential_source = " + b"[" * 1200 + b"]" * 1200,
            "The Camlock config file is invalid UTF-8 TOML.",
        ),
        (b"", "The Camlock config file must contain only a [camlock] table."),
        (b"[camlock]\nprovider = 'openrouter'", "invalid_settings"),
    ],
)
def test_example_reports_unreadable_and_invalid_config(
    tmp_path: Path, capsys: pytest.CaptureFixture[str], content: bytes | None, message: str
) -> None:
    config = tmp_path / "example.toml"
    if content is None:
        config.mkdir()
    else:
        config.write_bytes(content)
    main = cast(_ExampleMain, runpy.run_path(str(_EXAMPLE))["main"])
    with httpx.Client(transport=httpx.MockTransport(_no_request)) as transport:
        assert (
            main(
                ["--config", str(config), "status"],
                client=Client(environ={}, http_client=transport),
            )
            == 1
        )
    assert message in capsys.readouterr().err
