# Camlock

Camlock gives Python applications named model tasks and explicit OpenRouter
connections. The host application owns settings, tasks, prompts, and schemas.
Camlock verifies the selected key, sends completion requests, and validates
structured results. Completion prompts go to OpenRouter and the serving
provider.

- [Python package](python/README.md)
- [Command-line example](python/examples/README.md)
- [Shared contract and test fixtures](spec/README.md)

From the repository root, use Python 3.11 or newer, uv, and Just.

```sh
timeout 300 just check
timeout 300 just check-package
```

`just check` runs Ruff, mypy, and pytest. `just check-package` checks an installed
wheel and a separate wheel built from the extracted sdist. The installed example
and optional credential adapter use synthetic HTTP responses and an in-memory
credential backend. The build and install may download Python dependencies.

Camlock uses the [MIT License](LICENSE).
