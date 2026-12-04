export UV_CACHE_DIR := justfile_directory() / ".cache" / "uv"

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

# Build the sdist, then the wheel from it, and check them as the release workflow does.
[working-directory: "python"]
check-dist:
    rm -rf dist
    uv build --sdist --out-dir dist
    uv build --wheel --out-dir dist dist/camlock-*.tar.gz
    uv run --locked python scripts/package_check.py --dist "$PWD/dist"

[positional-arguments]
release *args:
    @LEFTHOOK=0 curtains --config python/scripts/release.json "$@"
