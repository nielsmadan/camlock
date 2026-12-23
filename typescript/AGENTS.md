# Camlock for TypeScript

Camlock for TypeScript is the `camlock` npm package: ESM only, zero runtime dependencies,
Web-standard APIs only (Node 22.14+, Bun, Deno, edge, browsers). Never include keys, prompts or
raw provider responses in error messages, and keep tests on synthetic `fetch` and in-memory key
stores. Never call live providers or a real credential store from tests.

Behavior matches `../python`, `../swift` and `../spec`; the tests read the shared fixtures from
`../spec/fixtures`, and `fixture-coverage.test.ts` fails until every fixture section has a
driver. Regexes use the in-package ECMA-262 engine with the same dialect as Swift, and
`schema-differential.test.ts` compares the validator with Python on
`../swift/scripts/schema_differential_cases.json`.

Invariants: JSON is parsed strictly and keeps number lexemes (`ExactDecimal`); prices are exact
decimal strings, never numbers; response bytes are UTF-8 only; `dist/*.d.ts` must not reference
DOM or Node types (`just build` greps for them), so `FetchLike` and `AbortSignalLike` are
structural (`FetchRequestInit.signal` is a structural `FetchSignalLike`, and our own
`AbortController.signal` is what reaches `fetch`).

Runtime edge rules in `Client`: lone UTF-16 surrogates in request strings are rejected before key
lookup; a throwing `environment` function counts as an absent key; `status(undefined)` equals
`status(null)`; malformed `ClientOptions` (`fetch`, `keyStore`, `environment`) fail with
`invalid_request`.

`just check` (in `typescript/`) runs format check, lint, type-check, build and tests;
`just check-package` runs `scripts/package_check.mjs` on the packed tarball (`--tarball PATH`
checks a prebuilt one). From the root, use `just check-typescript` and
`just check-package-typescript`. `just setup` at the root runs `npm ci` here and syncs the
Python environment the differential tests use. Only the pinned `package-lock.json` versions are
used; `npm_config_cache` points under `.cache`.

`just release typescript --dry-run` (from the root) previews a release; creating a release
commit or tag, pushing and publishing need explicit user authorization. A pushed
`typescript-vX.Y.Z` tag is the release and is never moved. `.github/workflows/actions.lock` is
regenerated with `gh actions-lock` after workflow changes.
