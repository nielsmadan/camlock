# Camlock for TypeScript

The `camlock` npm package is the TypeScript implementation of Camlock: named model tasks and
explicit model-provider connections (OpenRouter, Vercel AI Gateway, and Requesty) for applications. It has no
runtime dependencies and uses only Web-standard APIs (`fetch`, `AbortController`, `TextDecoder`),
so it runs on Node.js 22.14 or newer, Bun, Deno, edge runtimes and browsers. It ships ESM only.

## Installation

```sh
npm install camlock
```

The package is versioned independently of the Python and Swift packages. Below 1.0 a minor
release may change the API.

## Usage

```ts
import { Client, CredentialSource, ModelLevel, Provider, Settings, Task } from 'camlock';

const client = new Client([new Task('summary', ModelLevel.SMALL)], {
  environment: process.env,
});
const settings = new Settings(Provider.OPENROUTER, CredentialSource.ENVIRONMENT);
const completion = await client.complete(settings, 'summary', [{ role: 'user', content: 'Hello' }]);
console.log(completion.text);
```

`Settings.fromMapping` and `toMapping` read and write the shared `provider` and
`credential_source` mapping. Structured output takes a Draft 2020-12 JSON Schema as a plain
object. Failures are `CamlockError` values (from `camlock` or `camlock/errors`) with a stable
`code` and, when available, the HTTP `statusCode` and `retryAfter` delay in seconds.

Pass `keyStore` for an app-owned key, `environment` for a variable lookup, or `fetch` to
supply your own transport. Both key store methods can be asynchronous. An environment lookup
can be an object or a function. A lookup that throws counts as an absent key, as under Deno
without `--allow-env`. Pass an `AbortSignal` to cancel an operation. The promise rejects with the
signal's reason. Once `configure` starts saving a verified key, it waits for the store's result.

`Decision.answers` and `Choice.probabilities` are read-only maps. They follow insertion order
for `Map` inputs and `Object.keys` order for records, which enumerates array-index keys first in
ascending order.

## Providers and KeyStatus

- **OpenRouter** (`Provider.OPENROUTER`, `OPENROUTER_API_KEY`, key page
  `https://openrouter.ai/settings/keys`): supports `testConnection`, `keyStatus`, `complete`,
  `decide`, `choose`, `embed`, `rerank`, `submitBatch`, `batchStatus`, `batchResults`,
  `cancelBatch`, `deleteBatch`, `modelInfo`, and `listModels`.
- **Vercel AI Gateway** (`Provider.VERCEL`, `AI_GATEWAY_API_KEY`, key page
  `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys`): supports `testConnection`,
  `keyStatus`, `complete`, `embed`, `rerank`, `modelInfo`, and `listModels`. Calling `decide`,
  `choose`, or any batch method with `Provider.VERCEL` rejects with `invalid_request`.
- **Requesty** (`Provider.REQUESTY`, `REQUESTY_API_KEY`, key page
  `https://app.requesty.ai/api-keys`): supports `testConnection`, `complete` (top-level
  `reasoning_effort` with `'minimal'` mapped to `'min'`, `usage.cost`), `embed`, `modelInfo`, and
  `listModels`. Only `Privacy.STANDARD` is supported on `complete` and `embed`
  (`Privacy.NO_TRAINING` and `Privacy.ZDR` reject with `invalid_request`), and calling
  `keyStatus`, `rerank`, `decide`, `choose`, or any batch method with `Provider.REQUESTY` rejects
  with `invalid_request`.

`keyStatus(settings)` returns the `KeyStatus` discriminated union
(`KeyLimitStatus | AccountCreditsStatus`):

```ts
const status = await client.keyStatus(settings);
if (status.kind === 'key_limit') {
  console.log(status.remaining);
} else {
  console.log(status.balance);
}
```

`KeyLimitStatus` (`kind: 'key_limit'`, OpenRouter) exposes `limit`, `remaining`, `limitReset`,
`usage`, and `expiresAt`. `AccountCreditsStatus` (`kind: 'account_credits'`, Vercel AI Gateway)
exposes `balance` and `totalUsed`. `Provider.REQUESTY` rejects `keyStatus` with `invalid_request`.

## Runtime notes

- Request strings with lone UTF-16 surrogates are rejected with `invalid_request` before any key
  lookup. Malformed `ClientOptions` (`fetch`, `keyStore`, `environment`) are rejected with
  `invalid_request`, and `status(undefined)` behaves like `status(null)`.
- The published declarations work with bare ES2023. `FetchLike` and `AbortSignalLike` accept
  the native `fetch` and `AbortSignal` in projects using DOM or Node types.
- Explicit `maxOutputTokens` and `topN` values must be positive JavaScript safe integers.
- Camlock requests `Accept-Encoding: identity` on transports that honor the header. Browser
  Fetch controls that request header. A successful response with a visible non-identity
  `Content-Encoding` fails with `invalid_response`. Cross-origin servers must expose
  `Retry-After` for Camlock to report it. The `timeout` is in seconds and applies separately to response
  headers and to each body read.
- Response bodies are decoded as UTF-8 only (an optional BOM is stripped) and are limited to
  16 MiB. Custom transports can expose a body stream so Camlock enforces the limit while
  reading. Buffered adapters manage their own allocation limits.

## Schema validation

Camlock loads the offline Draft 2020-12 validator when a call supplies a schema. Pass the
schema to `batchResults` to validate and populate each successful completion's `parsed` field.
Schema validation compares exact JSON numbers. Completion `text` retains the original number
literals, and `parsed` uses JavaScript `number` precision. A result that would produce a
nonfinite number in `parsed` fails with `invalid_structured_output`.
Schema evaluation has a finite work budget. Batch validation also shares a deadline for the
entire page, using the request's `timeout` after receipt of the page.
`pattern` and `patternProperties` use an in-package ECMA-262 regex engine with a work budget.
The dialect matches the Swift package.
`\d`, `\w` and `\b` are ASCII-only, `$` never matches before a trailing newline, `\p{...}` is
accepted and inline flags such as `(?i)` are rejected. See the shared
[contract](../spec/README.md) for the portable subset.

Valid model prices are returned as exact decimal strings. Missing or invalid prices are `null`.

## Development

Development requires npm and Node.js 22.18+ in the 22 line, 24.11+ in the 24 line, or 26 or newer.
From the repository root, `just check-typescript` runs `typescript/Justfile`'s `check`
(format, lint, type-check, build, tests) and `just check-package-typescript` packs the
tarball and checks it with publint, are-the-types-wrong, three `tsconfig` profiles, Node, Bun,
Deno, and a browser-bundle probe. CI and release verification also run the installed probe on
Node 22.14. Run `just setup` once for `npm ci`. The schema differential tests
need the Python environment (`just setup`); CI sets `CAMLOCK_REQUIRE_PYTHON_REF=1`.

## Releasing TypeScript

A TypeScript release is a signed `typescript-vX.Y.Z` tag on `main`, an npm publication and a
GitHub release. From the repository root:

```sh
just release typescript --dry-run
just release typescript
just release typescript 0.1.0
```

Curtaincall considers commits touching `typescript/` and `spec/`, runs both checks, updates
`typescript/CHANGELOG.md`, `package.json` and `package-lock.json`, and pushes `main` with the tag.
[`release-typescript.yml`](../.github/workflows/release-typescript.yml) revalidates the tag,
reruns the checks, publishes the exact checked tarball to npm with provenance from a trusted
publisher, then creates the GitHub release.

Before the first release, publish a `0.0.0` placeholder of `camlock` manually to reserve the
name. Add a Trusted Publisher on npmjs.com with owner `nielsmadan`, repository `camlock`,
workflow `release-typescript.yml` and an empty environment field. Enable direct `npm publish`
under Allowed actions. The first successful publish must complete within two days of setup.
See the [npm trusted publishing instructions](https://docs.npmjs.com/trusted-publishers/).

If the first publication failed, rerun the original tag-triggered workflow with
`gh run rerun <run-id>` so npm can attest the release commit. If the tarball is already on npm,
finish the GitHub release with `gh workflow run release-typescript.yml --ref main -f tag=typescript-v0.1.0`.
Never move a published tag.
