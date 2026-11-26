#!/usr/bin/env python3

import argparse
import json
import sys
import tomllib
from collections.abc import Sequence
from importlib.util import find_spec
from pathlib import Path
from tempfile import NamedTemporaryFile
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
)

_TASKS = (
    Task("summary", ModelLevel.SMALL),
    Task("label", {Provider.OPENROUTER: "openai/gpt-5.6-terra"}),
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


def _load_settings(path: Path) -> Settings | None:
    try:
        with path.open("rb") as file:
            config = tomllib.load(file)
    except FileNotFoundError:
        return None
    except OSError:
        raise ConfigError("Could not read the Camlock config file.") from None
    except (tomllib.TOMLDecodeError, UnicodeDecodeError, RecursionError):
        raise ConfigError("The Camlock config file is invalid UTF-8 TOML.") from None

    section = config.get("camlock")
    if config.keys() != {"camlock"} or not isinstance(section, dict):
        raise ConfigError("The Camlock config file must contain only a [camlock] table.")
    return Settings.from_mapping(section)


def _save_settings(path: Path, settings: Settings) -> None:
    temporary = None
    try:
        with NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False) as file:
            temporary = Path(file.name)
            file.write("[camlock]\n")
            for name, value in settings.to_mapping().items():
                file.write(f'{name} = "{value}"\n')
        temporary.replace(path)
    finally:
        if temporary is not None:
            temporary.unlink(missing_ok=True)


def _missing_key_message(settings: Settings) -> str:
    if settings.credential_source is CredentialSource.ENVIRONMENT:
        return "Set OPENROUTER_API_KEY for the selected environment source."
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
        if selected != _load_settings(args.config):
            try:
                _save_settings(args.config, selected)
            except OSError:
                raise ConfigError("Could not save the Camlock config file.") from None
        print("OpenRouter accepted the API key. Connection configured.")
        return 0

    if settings is None:
        print("Camlock is unconfigured. Run configure to choose a connection.")
        return 0 if args.command == "status" else 1

    if args.command == "status":
        status = client.status(settings)
        print(f"Provider {settings.provider.value}")
        print(f"Credential source {settings.credential_source.value}")
        print("API key available." if status.key_available else _missing_key_message(settings))
    elif args.command == "test":
        client.test_connection(settings)
        print("OpenRouter accepted the API key.")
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
    parser.add_argument(
        "--config", type=Path, required=True, help="Example-owned TOML settings file"
    )
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("configure", help="Choose and verify a connection")
    commands.add_parser("status", help="Show local connection status")
    commands.add_parser("test", help="Verify the selected API key with OpenRouter")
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
            raise ConfigError("Could not read the Camlock config file.") from None
        settings = _load_settings(args.config)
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
