# Camlock for Rust

Camlock for Rust is the `camlock` crate (edition 2024, resolver 3): synchronous API with
`ureq` (`rustls`) behind an injectable `HttpTransport`, zero `unsafe`
(`unsafe_code = "forbid"`), and Clippy pedantic/nursery plus denied `unwrap_used`,
`expect_used`, `panic`, `indexing_slicing`, `todo`, and `unimplemented`. Never include keys,
prompts, or raw provider responses in error messages; `HttpRequest`, `HttpResponse`,
`InMemoryKeyStore`, and `KeyringStore` implement redacted `Debug`. Tests and package QA
must never call live providers or read/write a real OS credential store, and never call
`std::env::set_var` or `std::env::remove_var` (inject `EnvLookup` instead).

Behavior matches `../python`, `../swift`, `../typescript`, and `../spec`; tests read the
shared fixtures from `../spec/fixtures`, and `tests/fixture_coverage.rs` fails until every
fixture group has a driver and the 8 statically unrepresentable `request_options` cases match
the exact allowlist. `tests/schema_differential.rs` and unit tests compare the Draft 2020-12
validator against `../swift/scripts/schema_differential_cases.json` and the Python reference.

Invariants: JSON is parsed iteratively with duplicate-key rejection, depth limit 1000,
4300-digit integer cap, UTF-8/16/32 BOM decoding, and unpaired `\uD800`–`\uDFFF` escape
rejection; `ExactDecimal` validates exact numbers and `ModelPricing` returns decimal strings;
keep `serde_json`'s `preserve_order` feature disabled (avoiding workspace-wide `Map`
pollution — `submit_batch` streams exact `["endpoint", "model", "requests"]` order via
`write_strict_json` to keep schema lexemes lossless); schema preparation and validation run
on an 8 MiB worker thread using Rust's `regex` crate with size/DFA/nest limits (`prepare_schema`
is bounded by step and regex caps, while the 3s wall-clock timeout applies only to structured
output evaluation and batch page budgets); `internal::openrouter`, `internal::vercel`, and `internal::requesty` stay sans-IO so an optional
async client feature can reuse it; `UreqTransport` keeps `gzip`/`brotli`/`charset` disabled,
sets `.proxy(None)` and `.max_redirects(0)`, configures all 6 per-phase timeouts, and enforces
the 16 MiB body cap; `examples/cli` checks `symlink_metadata`, `file_revision`, and
`writable.metadata()` before atomic persistence without adding raw OS syscall crates.

`CARGO_HOME` is set to `../.cache/cargo-home` in `Justfile`, `scripts/package_qa.py`, and
CI workflows. From `rust/`, `just check` runs format check, Clippy, `--no-default-features`
build/tests, default-feature tests, and `--all-features` workspace tests; `just check-package` runs `scripts/package_qa.py`, which runs `cargo fetch --locked`
(stripping `CARGO_NET_OFFLINE`) and then tests a vendored `.crate` with `--offline` (probe in
default and `--features keyring` modes plus standalone `examples/cli`). From the root, use
`CAMLOCK_REQUIRE_PYTHON_REF=1 just check-rust` and `just check-package-rust`.

`just release rust --dry-run` (from the root) previews a release; creating a release commit
or tag, pushing, and publishing require explicit user authorization. A pushed `rust-vX.Y.Z`
tag is the release and is never moved. Run `gh actions-lock` after workflow edits.
