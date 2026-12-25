# Camlock for Rust

The `camlock` crate is the Rust implementation of Camlock: named model tasks and explicit
model-provider connections (OpenRouter, Vercel AI Gateway, and Requesty) for applications. It targets Rust
edition 2024 and provides a synchronous API backed by `ureq` (with `rustls`), plus an optional
`HttpTransport` trait for custom or sans-IO integrations.

## Installation

```sh
cargo add camlock
```

Default features enable `ureq` and `cli` (`configure_cli`). Enable `keyring` for OS
credential storage via `KeyringStore`, or use `default-features = false` for a sans-IO
client with your own `HttpTransport`:

```toml
[dependencies]
camlock = { version = "0.1.0", features = ["keyring"] }
```

On Linux, compiling with `--features keyring` requires `pkg-config` and `libdbus-1-dev`
for the `sync-secret-service` D-Bus backend.

The crate is versioned independently of the Python, Swift, and TypeScript packages. Below
1.0 a minor release may change the API.

## Usage

```rust
use camlock::{
    Client, CompleteOptions, CredentialSource, Message, ModelLevel, ModelPolicy, Provider,
    Settings, Task,
};

let client = Client::new([Task::new("summary", ModelPolicy::Level(ModelLevel::Small))?])?;
let settings = Settings::new(Provider::OpenRouter, CredentialSource::Environment);
let completion = client.complete(
    &settings,
    "summary",
    &[Message::user("Hello")],
    CompleteOptions::default(),
)?;
println!("{}", completion.text);
```

`Settings::from_mapping`, `Settings::from_json`, and `Settings::to_mapping` read and write
the shared `provider` and `credential_source` mapping. Structured output takes a Draft
2020-12 `Schema` (`Schema::from_value` or `Schema::from_json_str`), and
`Completion::deserialize::<T>()` decodes the validated object. Failures are `CamlockError`
values with a stable `code()` and optional `status_code()` and `retry_after()`.

Pass `ClientOptions` to `Client::with_options` to inject a custom `KeyStore`
(`InMemoryKeyStore` or `KeyringStore`), environment lookup (`EnvLookup`), or `HttpTransport`.

## Providers and KeyStatus

- **OpenRouter** (`Provider::OpenRouter`, `OPENROUTER_API_KEY`, key page
  `https://openrouter.ai/settings/keys`): supports `test_connection`, `key_status`, `complete`,
  `decide`, `choose`, `embed`, `rerank`, `submit_batch`, `batch_status`, `batch_results`,
  `cancel_batch`, `delete_batch`, `model_info`, and `list_models`.
- **Vercel AI Gateway** (`Provider::Vercel`, `AI_GATEWAY_API_KEY`, key page
  `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys`): supports `test_connection`,
  `key_status`, `complete`, `embed`, `rerank`, `model_info`, and `list_models`. Calling
  `decide`, `choose`, or any batch method with `Provider::Vercel` returns
  `ErrorCode::InvalidRequest`.
- **Requesty** (`Provider::Requesty`, `REQUESTY_API_KEY`, key page
  `https://app.requesty.ai/api-keys`): supports `test_connection`, `complete` (top-level
  `reasoning_effort` with `ReasoningEffort::Minimal` mapped to `"min"`, `usage.cost`), `embed`,
  `model_info`, and `list_models`. Only `Privacy::Standard` is supported on `complete` and `embed`
  (`Privacy::NoTraining` and `Privacy::Zdr` return `ErrorCode::InvalidRequest`), and calling
  `key_status`, `rerank`, `decide`, `choose`, or any batch method with `Provider::Requesty` returns
  `ErrorCode::InvalidRequest`.

`key_status` returns `KeyStatus` (`#[non_exhaustive]`):

```rust
match client.key_status(&settings)? {
    camlock::KeyStatus::KeyLimit(limit) => println!("{:?}", limit.remaining),
    camlock::KeyStatus::AccountCredits(credits) => println!("{:?}", credits.balance),
    _ => {}
}
```

`KeyStatus::KeyLimit(KeyLimitStatus)` is returned for OpenRouter (`limit`, `remaining`,
`limit_reset`, `usage`, `expires_at`); `KeyStatus::AccountCredits(AccountCreditsStatus)` is
returned for Vercel AI Gateway (`balance`, `total_used`). `Provider::Requesty` returns
`ErrorCode::InvalidRequest` for `key_status`.

## Keyring caveat

`KeyringStore` uses the `keyring` crate (`apple-native`, `windows-native`,
`sync-secret-service` with `crypto-rust`) under service `camlock:<sha256(app_id)>`. On
macOS, `apple-native` uses the legacy file-based login keychain rather than the Data
Protection keychain: unsigned binaries or rebuilds may trigger macOS Keychain ACL prompts,
and headless sessions without an unlocked login keychain return `store_unavailable`.

## Transport compression note

`camlock` keeps `ureq`'s `gzip`, `brotli`, and `charset` features disabled so compressed
responses are rejected at the header check. If another dependency in your workspace enables
`ureq/gzip` or `ureq/brotli` via Cargo feature unification, `ureq` transparently
decompresses responses up to the 16 MiB body cap and strips `Content-Encoding` /
`Content-Length` before returning headers.

## Schema validation

Camlock validates structured output offline against Draft 2020-12 on a dedicated 8 MiB
worker thread. `REJECTS_DUPLICATE_JSON_KEYS` is `true`, and `ModelPricing` fields are
validated exact decimal strings (`Option<String>`). `Completion.parsed` holds finite
`serde_json::Value` numbers. `pattern` and `patternProperties` use Rust's linear-time
`regex` crate with compile size/nesting budgets and a 3-second validation budget; see
[the shared contract](../spec/README.md#rust) for dialect details and the portable subset.

## Development

From the repository root, run `just check-rust` (`cargo fmt --check`, `cargo clippy`, and
tests across `--no-default-features`, default features, and `--all-features`) and
`just check-package-rust` (runs `cargo fetch --locked` with `CARGO_NET_OFFLINE` cleared,
then packages `camlock`, vendors dependencies with `--offline`, and runs the probe crate and
standalone `camlock-example-cli` against the extracted `.crate`).

```sh
just setup
CAMLOCK_REQUIRE_PYTHON_REF=1 just check-rust
just check-package-rust
```

The schema differential tests compare against `../swift/scripts/schema_differential_cases.json`
and against `../python/.venv` when available (or required via `CAMLOCK_REQUIRE_PYTHON_REF=1`).
Cargo uses checkout-local `CARGO_HOME` under `../.cache/cargo-home`.

## Releasing Rust

A Rust release is a signed `rust-vX.Y.Z` tag on `main`, a crates.io publication, and a
GitHub release. From the repository root:

```sh
just release rust --dry-run
just release rust
just release rust 0.1.0
```

Curtaincall considers commits touching `rust/` and `spec/`, runs `just check-rust` and
`just check-package-rust`, updates `rust/CHANGELOG.md`, `rust/Cargo.toml`,
`rust/examples/cli/Cargo.toml`, and `rust/Cargo.lock`, and pushes `main` with the signed
tag. [`release-rust.yml`](../.github/workflows/release-rust.yml) revalidates the tag,
reruns checks on Ubuntu and macOS, publishes the verified `.crate` to crates.io, and
creates the GitHub release.

crates.io Trusted Publishing (OIDC) can only be configured after the crate exists on
crates.io. Before configuring Trusted Publishing, perform the first publish manually with
`cargo publish --manifest-path rust/Cargo.toml -p camlock --locked` or trigger `release-rust.yml` once with a
`CARGO_REGISTRY_TOKEN` secret in the `crates-io` environment; then configure the Trusted
Publisher on crates.io for `nielsmadan/camlock`, workflow `release-rust.yml`, and
environment `crates-io`. Never move a published tag; rerun a failed workflow on the tag or
dispatch `gh workflow run release-rust.yml --ref main -f tag=rust-v0.1.0`.
