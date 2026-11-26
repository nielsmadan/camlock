export UV_CACHE_DIR := justfile_directory() / ".cache" / "uv"
export UV_TOOL_DIR := justfile_directory() / ".cache" / "uv-tools"

default: check

setup:
    cd python && uv sync --locked
    lefthook install

[working-directory: "python"]
format:
    uv run --locked ruff format
    uv run --locked ruff check --fix

[working-directory: "python"]
check-static:
    uv run --locked ruff format --check
    uv run --locked ruff check
    uv run --locked mypy

[working-directory: "python"]
check: check-static
    uv run --locked pytest

[positional-arguments]
[working-directory: "python"]
check-package *args:
    uv run --locked python scripts/package_check.py "$@"

[positional-arguments]
release *args:
    @LEFTHOOK=0 curtains --config python/scripts/release.json "$@"

changelog:
    uvx git-cliff@2.13.1 --config python/cliff.toml --include-path "python/**" --include-path "spec/**" -o python/CHANGELOG.md
