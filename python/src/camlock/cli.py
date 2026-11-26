import getpass
import io
import os
import sys
from collections.abc import Callable
from threading import Lock
from typing import TextIO

from .client import Client
from .contracts import CredentialSource, Settings, providers

_secret_prompt_lock = Lock()


if sys.platform == "win32":
    import msvcrt

    def _read_terminal_secret(prompt: str) -> str:
        if sys.stdin is None or not sys.stdin.isatty():
            raise getpass.GetPassWarning
        for char in prompt:
            msvcrt.putwch(char)
        key: list[str] = []
        try:
            while True:
                char = msvcrt.getwch()
                if char in ("\r", "\n"):
                    return "".join(key)
                if char == "\x03":
                    raise KeyboardInterrupt
                if char in ("\x00", "\xe0"):
                    msvcrt.getwch()
                elif char == "\b":
                    del key[-1:]
                else:
                    key.append(char)
        finally:
            msvcrt.putwch("\r")
            msvcrt.putwch("\n")

else:

    def _read_unix_secret(prompt: str, terminal: TextIO, output: TextIO) -> str:
        import termios

        try:
            fd = terminal.fileno()
            original = termios.tcgetattr(fd)
        except (AttributeError, ValueError, OSError, termios.error):
            raise getpass.GetPassWarning from None

        hidden = original.copy()
        echo_flags = termios.ECHO | termios.ECHONL
        hidden[3] &= ~echo_flags
        try:
            try:
                termios.tcsetattr(fd, termios.TCSAFLUSH, hidden)
                if termios.tcgetattr(fd)[3] & echo_flags:
                    raise getpass.GetPassWarning
                output.write(prompt)
                output.flush()
                line = terminal.readline()
            finally:
                termios.tcsetattr(fd, termios.TCSAFLUSH, original)
                output.write("\n")
                output.flush()
        except termios.error:
            raise getpass.GetPassWarning from None
        if not line:
            raise EOFError
        return line.removesuffix("\n")

    def _read_terminal_secret(prompt: str) -> str:
        if os.name != "posix":
            raise getpass.GetPassWarning
        try:
            tty = io.FileIO(
                "/dev/tty", "r+", opener=lambda path, flags: os.open(path, flags | os.O_NOCTTY)
            )
        except OSError:
            return _read_unix_secret(prompt, sys.stdin, sys.stderr)
        with tty, io.TextIOWrapper(tty) as terminal:
            return _read_unix_secret(prompt, terminal, terminal)


def _read_secret(prompt: str) -> str:
    with _secret_prompt_lock:
        return _read_terminal_secret(prompt)


def _prompt(read: Callable[[str], str], prompt: str, write: Callable[[str], None]) -> str:
    try:
        return read(prompt)
    except (EOFError, KeyboardInterrupt):
        return ""
    except getpass.GetPassWarning:
        write("This terminal cannot hide key input.")
        return ""


def configure_cli(
    client: Client,
    *,
    read: Callable[[str], str] = input,
    read_secret: Callable[[str], str] = _read_secret,
    write: Callable[[str], None] = print,
) -> Settings | None:
    options = providers()
    for option in options:
        write(f"{option.label} ({option.provider.value})")
        write(option.instructions)
        write(option.api_key_url)

    selected = _prompt(read, "Provider ID (Enter to cancel): ", write).strip().lower()
    if not selected:
        return None
    provider = next((option for option in options if option.provider.value == selected), None)
    if provider is None:
        write("Choose one of the listed provider IDs.")
        return None

    environment = Settings(provider.provider, CredentialSource.ENVIRONMENT)
    if client.status(environment).key_available:
        question = f"Use {provider.env_var} and test the connection? [y/n] "
        answer = _prompt(read, question, write).strip().lower()
        if answer in ("y", "yes"):
            return client.configure(environment)
        if answer not in ("n", "no"):
            return None
    else:
        write(f"{provider.env_var} is missing or empty.")

    if not client.can_save_keys:
        write("Dedicated app keys require an application credential store.")
        return None
    answer = _prompt(read, "Enter and test a dedicated app key? [y/N] ", write)
    if answer.strip().lower() not in ("y", "yes"):
        return None
    key = _prompt(read_secret, "Dedicated app key (Enter to cancel): ", write)
    if not key.strip():
        return None
    return client.configure(Settings(provider.provider, CredentialSource.APP_KEY), api_key=key)
