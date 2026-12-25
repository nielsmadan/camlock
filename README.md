# Camlock

Camlock gives Python, Swift, TypeScript, and Rust applications named model tasks and explicit
model-provider connections (OpenRouter, Vercel AI Gateway, and Requesty). The host application owns
settings, tasks, prompts, and schemas. Camlock verifies the selected key, reports key limits or
account credits (`KeyStatus`: `KeyLimitStatus | AccountCreditsStatus`), looks up models in the
provider's public catalog, sends completion and embedding requests (plus rerank on OpenRouter and
Vercel AI Gateway, and decisions, choices, and asynchronous batch completions on OpenRouter), and
validates structured results.
Completion and batch prompts, decision and choice inputs, embedding texts, and rerank queries and
documents go to the configured provider and the serving model provider.

- [Python package](python/README.md)
- [Swift package](swift/README.md)
- [TypeScript package](typescript/README.md)
- [Rust package](rust/README.md)
- [Command-line example](python/examples/README.md)
- [Shared contract and test fixtures](spec/README.md)

## Providers

| Provider | `provider` | Env var | API keys page | `key_status` variant | Supported operations |
| --- | --- | --- | --- | --- | --- |
| OpenRouter | `"openrouter"` | `OPENROUTER_API_KEY` | `https://openrouter.ai/settings/keys` | `KeyLimitStatus` | `test_connection`, `key_status`, `complete`, `decide`, `choose`, `embed`, `rerank`, `submit_batch`, `batch_status`, `batch_results`, `cancel_batch`, `delete_batch`, `model_info`, `list_models` |
| Vercel AI Gateway | `"vercel"` | `AI_GATEWAY_API_KEY` | `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys` | `AccountCreditsStatus` | `test_connection`, `key_status`, `complete`, `embed`, `rerank`, `model_info`, `list_models` |
| Requesty | `"requesty"` | `REQUESTY_API_KEY` | `https://app.requesty.ai/api-keys` | — | `test_connection`, `complete`, `embed`, `model_info`, `list_models` |

On Vercel AI Gateway, `decide`, `choose`, and batch operations (`submit_batch`, `batch_status`,
`batch_results`, `cancel_batch`, `delete_batch`) are rejected with `invalid_request`. On Requesty,
`key_status`, `rerank`, `decide`, `choose`, and batch operations are rejected with `invalid_request`,
and `complete` and `embed` support `Privacy.STANDARD` only (`no_training` and `zdr` are rejected
with `invalid_request`). `KeyStatus` is a tagged union of `KeyLimitStatus` (`limit`, `remaining`,
`limit_reset`, `usage`, `expires_at`) and `AccountCreditsStatus` (`balance`, `total_used`).

## Development

From the repository root, use Python 3.11 or newer, uv, Just, Lefthook, Node.js with npm, and
a stable Rust toolchain with Cargo (`rustfmt` and `clippy`).
For TypeScript development, use Node.js 22.18+ in the 22 line, 24.11+ in the 24 line, or 26 or newer.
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

`just release python` publishes the Python package with
[Curtaincall](https://github.com/nielsmadan/curtaincall) (`brew install
nielsmadan/tap/curtaincall`). It takes `patch`, `minor`, `major` or an exact version, and
`--dry-run` previews without running anything. Tags are `python-vX.Y.Z`.
`just release swift` does the same for Swift with `vX.Y.Z` tags, `just release typescript` for
TypeScript with `typescript-vX.Y.Z` tags, `just release rust` for Rust with `rust-vX.Y.Z` tags,
and `just release all` confirms once, then releases every component with changes (`--dry-run` only previews).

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

## Swift

The Swift package (macOS 13+, Swift 6.2+) lives in `swift/` with its manifest at the
root `Package.swift`. On macOS, `just check-swift` runs formatting, lint, a
warnings-as-errors build and tests, and `just check-package-swift` runs package QA
(needs `just setup`). Set `CAMLOCK_SWIFT_DISABLE_SANDBOX=1` under nono. Swift releases
use `just release swift` and `vX.Y.Z` tags; see [swift/README.md](swift/README.md).

## TypeScript

The `camlock` npm package (Node.js 22.14+, Bun, Deno, edge runtimes and browsers; no runtime
dependencies) lives in `typescript/`. `just setup` runs `npm ci` there. `just check-typescript`
runs format, lint, type-check, build and tests, and `just check-package-typescript` checks the
packed tarball; neither is part of `just check`. Releases use `just release typescript` and
`typescript-vX.Y.Z` tags, publish to npm through a trusted publisher
(workflow `release-typescript.yml`, no token), and need a manually published `0.0.0`
placeholder first; see [typescript/README.md](typescript/README.md).

## Rust

The `camlock` crate (Rust edition 2024; synchronous `ureq` default transport plus injectable
`HttpTransport`, optional `keyring` feature, and `examples/cli`) lives in `rust/`.
`just check-rust` runs formatting, Clippy, and tests across feature combinations, and
`just check-package-rust` fetches locked dependencies and runs package QA against a vendored
`.crate` with `--offline` (including the `camlock-example-cli` binary). Releases use `just release rust` and `rust-vX.Y.Z` tags,
publish to crates.io via `release-rust.yml` (OIDC trusted publishing after an initial manual
or token-authenticated crate creation), and attach the `.crate` to a GitHub release; see
[rust/README.md](rust/README.md).

Camlock uses the [MIT License](LICENSE).
