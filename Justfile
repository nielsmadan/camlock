export UV_CACHE_DIR := justfile_directory() / ".cache" / "uv"

default: check

[working-directory: "python"]
check:
    uv run --locked ruff format --check
    uv run --locked ruff check
    uv run --locked mypy
    uv run --locked pytest

[working-directory: "python"]
check-package:
    uv run --locked python scripts/package_check.py
