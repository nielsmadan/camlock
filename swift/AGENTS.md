# Camlock for Swift

Camlock for Swift is a macOS 13+ library with no dependencies. Keep public values
immutable and `Sendable`, never include keys, prompts or raw provider responses in error
messages, and keep tests on synthetic transports and in-memory or injected key stores.
Never read or write the real Keychain or call live providers from tests.

Public names are `ModelTask` and `ConnectionSettings`. Behavior matches `../python` and
`../spec`; the tests read the shared fixtures from `../spec/fixtures`, and
`FixtureCoverageTests` fails until every fixture section has a Swift driver. Regexes use the
in-package ECMA-262 engine, not NSRegularExpression.

Invariants: JSON keys and identifier uniqueness use UTF-8 byte-exact equality (`ExactString`),
`minLength`/`maxLength` count `unicodeScalars`, the 9 Draft 2020-12 meta-schemas are embedded
in `Draft202012MetaSchemas.swift` (no `Bundle.module` dependency), schema preparation and
validation run on a dedicated 8 MiB worker thread off Swift's cooperative pool, and
`KeychainStore` uses `LAContext.interactionNotAllowed` rather than deprecated Keychain UI APIs.

`just check` runs formatting, lint, a warnings-as-errors build and tests. `just
check-package` runs `scripts/package_check.py` with the Python environment
(`just setup` at the root): it tests the extracted archive and builds an external consumer
pinned to a `v0.1.0` snapshot tag. SwiftPM commands run through the root package and keep
output under `.cache`; set `CAMLOCK_SWIFT_DISABLE_SANDBOX=1` under nono.
`SchemaDifferentialTests` skip when `python/.venv` is missing.

CI pins SwiftFormat 0.64.7 and SwiftLint 0.65.1 in
`../.github/actions/setup-swift-tools`; use the same versions locally.
`just release swift --dry-run` (from the root) previews a release; creating a release
commit or tag, pushing and publishing need explicit user authorization. A pushed `vX.Y.Z`
tag is the release and is never moved.
