#!/usr/bin/env python3

import argparse
import json
import os
import subprocess
import sys
from collections.abc import Sequence
from importlib.util import find_spec
from pathlib import Path
from shutil import copystat
from stat import S_IMODE
from tempfile import NamedTemporaryFile
from typing import NoReturn
from unicodedata import category

from camlock import (
    CamlockError,
    Client,
    CredentialSource,
    ErrorCode,
    KeyringStore,
    Message,
    ModelLevel,
    Provider,
    Settings,
    Task,
    configure_cli,
    providers,
)

_CONNECTION_FIELD = "ai_connection"
_PROVIDER_INFO = {info.provider: info for info in providers()}

_TASKS = (
    Task("summary", ModelLevel.SMALL),
    Task(
        "label",
        {
            Provider.OPENROUTER: "openai/gpt-5.6-terra",
            Provider.VERCEL: "openai/gpt-5.6-terra",
            Provider.REQUESTY: "openai/gpt-5.6-terra",
        },
    ),
)
_SUMMARY = Message(
    "user", "Summarize in one sentence: A rain gauge recorded 12 mm overnight and 3 mm at noon."
)
_LABEL = Message(
    "user",
    "Classify this synthetic support ticket and give a reason: My invoice shows two charges.",
)
_LABEL_SCHEMA = {
    "type": "object",
    "properties": {
        "label": {
            "type": "object",
            "properties": {
                "category": {"type": "string", "enum": ["billing", "technical", "other"]},
                "reason": {"type": "string"},
            },
            "required": ["category", "reason"],
            "additionalProperties": False,
        }
    },
    "required": ["label"],
    "additionalProperties": False,
}


class ConfigError(Exception):
    pass


def _invalid_json_constant(value: str) -> NoReturn:
    raise ValueError(f"Invalid JSON constant {value}")


def _unique_json_fields(pairs: list[tuple[str, object]]) -> dict[str, object]:
    fields = dict(pairs)
    if len(fields) != len(pairs):
        raise ConfigError("The app config file contains duplicate JSON fields.")
    return fields


_CONFIG_DECODER = json.JSONDecoder(
    parse_constant=_invalid_json_constant, object_pairs_hook=_unique_json_fields
)


def _load_config(path: Path) -> tuple[str, dict[str, object], os.stat_result | None]:
    try:
        with path.open(encoding="utf-8", newline="") as file:
            previous = os.fstat(file.fileno())
            contents = file.read()
        config = _CONFIG_DECODER.decode(contents)
    except FileNotFoundError:
        return "{}\n", {}, None
    except OSError:
        raise ConfigError("Could not read the app config file.") from None
    except (ValueError, RecursionError):
        raise ConfigError("The app config file is invalid UTF-8 JSON.") from None
    if not isinstance(config, dict):
        raise ConfigError("The app config file must contain a JSON object.")
    return contents, config, previous


def _connection_settings(config: dict[str, object]) -> Settings | None:
    if _CONNECTION_FIELD not in config:
        return None
    connection = config[_CONNECTION_FIELD]
    if not isinstance(connection, dict):
        raise ConfigError("The AI connection settings must be a JSON object.")
    return Settings.from_mapping(connection)


def _skip_json_space(contents: str, offset: int) -> int:
    while offset < len(contents) and contents[offset] in " \t\r\n":
        offset += 1
    return offset


def _config_with_connection(
    contents: str, config: dict[str, object], connection: dict[str, str]
) -> str:
    replacement = json.dumps(connection)
    if _CONNECTION_FIELD not in config:
        end = contents.rindex("}")
        prefix = contents[:end].rstrip(" \t\r\n")
        comma = "," if config else ""
        return f'{prefix}{comma}\n  "{_CONNECTION_FIELD}": {replacement}\n{contents[end:]}'

    offset = _skip_json_space(contents, 0) + 1
    while True:
        key, key_end = _CONFIG_DECODER.raw_decode(contents, _skip_json_space(contents, offset))
        colon = _skip_json_space(contents, key_end)
        start = _skip_json_space(contents, colon + 1)
        _, end = _CONFIG_DECODER.raw_decode(contents, start)
        if key == _CONNECTION_FIELD:
            return contents[:start] + replacement + contents[end:]
        offset = _skip_json_space(contents, end) + 1


def _file_revision(info: os.stat_result | None) -> tuple[int, ...] | None:
    if info is None:
        return None
    return info.st_dev, info.st_ino, info.st_ctime_ns, info.st_mtime_ns, info.st_size


def _preserve_access(path: Path, temporary: Path, previous: os.stat_result) -> None:
    os.close(os.open(path, os.O_WRONLY))
    if sys.platform == "darwin":
        subprocess.run(  # noqa: S603
            ["/bin/cp", "-p", str(path), str(temporary)],
            check=True,
            capture_output=True,
            timeout=10,
        )
    else:
        if os.name == "posix":
            owner = temporary.stat()
            if (owner.st_uid, owner.st_gid) != (previous.st_uid, previous.st_gid):
                os.chown(temporary, previous.st_uid, previous.st_gid)
        copystat(path, temporary)
    access = temporary.stat()
    if (access.st_uid, access.st_gid, S_IMODE(access.st_mode)) != (
        previous.st_uid,
        previous.st_gid,
        S_IMODE(previous.st_mode),
    ):
        raise OSError("Could not preserve config file permissions.")


def _discard_config_copy(temporary: Path) -> None:
    try:
        temporary.unlink(missing_ok=True)
    except PermissionError:
        if sys.platform != "darwin":
            raise
        # A copied ACL can deny deletion of the temporary file.
        subprocess.run(  # noqa: S603
            ["/bin/chmod", "-N", str(temporary)], check=True, capture_output=True, timeout=10
        )
        temporary.unlink(missing_ok=True)


def _save_config(path: Path, contents: str, previous: os.stat_result | None) -> None:
    temporary = None
    try:
        with NamedTemporaryFile(
            mode="w", encoding="utf-8", newline="", dir=path.parent, delete=False
        ) as file:
            temporary = Path(file.name)
            if previous is not None:
                _preserve_access(path, temporary, previous)
            file.write(contents)
            file.flush()
            file.truncate()
            os.fsync(file.fileno())
        try:
            current = path.stat()
        except FileNotFoundError:
            current = None
        if _file_revision(current) != _file_revision(previous):
            raise ConfigError("The app config file changed during setup. Run configure again.")
        temporary.replace(path)
        temporary = None
    finally:
        if temporary is not None:
            _discard_config_copy(temporary)


def _missing_key_message(settings: Settings) -> str:
    if settings.credential_source is CredentialSource.ENVIRONMENT:
        env_var = _PROVIDER_INFO[settings.provider].env_var
        return f"Set {env_var} for the selected environment source."
    return "Run configure to save a dedicated app key."


def _terminal_text(text: str) -> str:
    return "".join(
        char
        if char in "\n\t" or category(char) not in {"Cc", "Cs"}
        else char.encode("unicode_escape").decode("ascii")
        for char in text.replace("\r\n", "\n")
    )


def _run(
    args: argparse.Namespace,
    client: Client,
    settings: Settings | None,
) -> int:
    if args.command == "configure":
        selected = configure_cli(client)
        if selected is None:
            print("Setup canceled.")
            return 1
        contents, config, previous = _load_config(args.config)
        connection = selected.to_mapping()
        if config.get(_CONNECTION_FIELD) != connection:
            updated = _config_with_connection(contents, config, connection)
            try:
                _save_config(args.config, updated, previous)
            except (OSError, subprocess.SubprocessError):
                raise ConfigError("Could not save the app config file.") from None
        label = _PROVIDER_INFO[selected.provider].label
        print(f"{label} accepted the API key. Connection configured.")
        return 0

    if settings is None:
        print("The AI connection is unconfigured. Run configure to choose a connection.")
        return 0 if args.command == "status" else 1

    if args.command == "status":
        status = client.status(settings)
        print(f"Provider {settings.provider.value}")
        print(f"Credential source {settings.credential_source.value}")
        print("API key available." if status.key_available else _missing_key_message(settings))
    elif args.command == "test":
        client.test_connection(settings)
        print(f"{_PROVIDER_INFO[settings.provider].label} accepted the API key.")
    elif args.task == "summary":
        print(_terminal_text(client.complete(settings, "summary", [_SUMMARY]).text))
    else:
        completion = client.complete(settings, "label", [_LABEL], schema=_LABEL_SCHEMA)
        print(json.dumps(completion.parsed, indent=2))
    return 0


def main(argv: Sequence[str] | None = None, *, client: Client | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Try a Camlock connection and two synthetic tasks."
    )
    parser.add_argument("--config", type=Path, required=True, help="App JSON config file")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("configure", help="Choose and verify a connection")
    commands.add_parser("status", help="Show local connection status")
    commands.add_parser("test", help="Verify the selected API key with the provider")
    complete = commands.add_parser("complete", help="Run a synthetic task")
    complete.add_argument("task", choices=("summary", "label"))
    args = parser.parse_args(argv)

    if client is None:
        store = KeyringStore("camlock-example") if find_spec("keyring") is not None else None
        client = Client(_TASKS, key_store=store)
    settings = None
    try:
        try:
            args.config = args.config.resolve()
        except (OSError, RuntimeError):
            raise ConfigError("Could not read the app config file.") from None
        _, config, _ = _load_config(args.config)
        if args.command != "configure":
            settings = _connection_settings(config)
        return _run(args, client, settings)
    except ConfigError as error:
        print(error, file=sys.stderr)
    except CamlockError as error:
        message = f"{error.code} — {error}"
        if args.command != "configure" and settings is not None:
            if error.code is ErrorCode.MISSING_KEY:
                message = _missing_key_message(settings)
            elif error.code is ErrorCode.MALFORMED_KEY:
                message += f" {_missing_key_message(settings)}"
        print(message, file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
