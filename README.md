# Camlock

Camlock gives Python applications named model tasks and explicit OpenRouter
connections. The host application owns settings, tasks, prompts, and schemas.
Camlock verifies the selected key, reports its budget, looks up models in the
provider's public catalog, sends completion, decision, choice, embedding, and
rerank requests, submits asynchronous batch completions, and validates
structured results. Completion and batch
prompts, decision and choice inputs, embedding texts, and rerank queries and
documents go to OpenRouter and the serving provider.

- [Python package](python/README.md)
- [Command-line example](python/examples/README.md)
- [Shared contract and test fixtures](spec/README.md)

From the repository root, use Python 3.11 or newer, uv, Just, and Lefthook.
Run `just setup` once after cloning to sync the environment and install the Git hooks.

```sh
just setup
timeout 300 just check
timeout 300 just check-package
```

`just check` runs Ruff, mypy, and pytest. `just check-package` checks an installed
wheel and a separate wheel built from the extracted sdist. The installed example
and optional credential adapter use synthetic HTTP responses and an in-memory
credential backend. The build and install may download Python dependencies.
`just check-package --dist DIR` checks a prebuilt wheel and sdist instead of building them.

## Releasing

`just release` publishes the Python package with
[Curtaincall](https://github.com/nielsmadan/curtaincall) (`brew install
nielsmadan/tap/curtaincall`). It takes `patch`, `minor`, `major` or an exact version, and
`--dry-run` previews without running anything. Tags are `python-vX.Y.Z`.

Before the first release, add a pending PyPI trusted publisher for project `camlock`,
owner `nielsmadan`, repository `camlock` and workflow `release-python.yml`, with no
environment. The workflow stores no PyPI token.

The tag starts `release-python.yml`. It checks the exact tagged commit with `just check`,
builds the sdist and the wheel from it, runs `just check-package` on those files, and
publishes them to PyPI and then to a GitHub release. If publication fails, fix the workflow
on `main` and rerun it for the existing tag; never move a published tag:

```sh
gh workflow run release-python.yml --ref main -f tag=python-v0.1.0
```

Camlock uses the [MIT License](LICENSE).
