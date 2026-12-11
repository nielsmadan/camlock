# Camlock for TypeScript

The `camlock` npm package is the TypeScript implementation of Camlock: named model tasks and
explicit OpenRouter connections for applications. It has no runtime dependencies and uses only
Web-standard APIs (`fetch`, `AbortController`, `TextDecoder`), so it runs on Node.js 22.14 or
newer, Bun, Deno, edge runtimes and browsers. It ships ESM only.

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
`code` and, when available, the HTTP `status`.

Pass `keyStore` for an app-owned key, `environment` for a variable lookup (an object or a
function; a lookup that throws counts as an absent key, as under Deno without `--allow-env`) and
`fetch` to supply your own transport. A key store is yours to write: Camlock reads and writes no
real credential store. `signal` options take any `AbortSignal`.

## Runtime notes

- Request strings with lone UTF-16 surrogates are rejected with `invalid_request` before any key
  lookup. Malformed `ClientOptions` (`fetch`, `keyStore`, `environment`) are rejected with
  `invalid_request`, and `status(undefined)` behaves like `status(null)`.
- `FetchLike` and `AbortSignalLike` are structural types, so `globalThis.fetch` and a native
  `AbortSignal` are assignable under bare ES2023, DOM and `@types/node` libraries, and the
  published declarations reference neither DOM nor Node types.
- Browsers: Camlock does not set `Accept-Encoding`, which fetch forbids; it requires
  identity-encoded bodies, so a response with a non-identity `Content-Encoding` fails with
  `invalid_response`. `Retry-After` is exposed only if the server allows reading it
  (`Access-Control-Expose-Headers`) across origins. The `timeout` applies per phase: to
  the response headers and to each stream read of the body.
- Response bodies are decoded as UTF-8 only (an optional BOM is stripped) and are limited to
  16 MiB.

## Schema validation

Schemas are validated offline by an in-package Draft 2020-12 validator. `pattern` and
`patternProperties` use an in-package ECMA-262 regex engine with a work budget, so a pathological
pattern fails instead of hanging. The dialect matches the Swift package, not Python's `re`:
`\d`, `\w` and `\b` are ASCII-only, `$` never matches before a trailing newline, `\p{...}` is
accepted and inline flags such as `(?i)` are rejected. See the shared
[contract](../spec/README.md) for the portable subset.

Model prices are exact decimal strings (`ExactDecimal`), never JavaScript numbers, so no digit
is lost.

## Development

From the repository root, `just check-typescript` runs `typescript/Justfile`'s `check`
(format, lint, type-check, build, tests) and `just check-package-typescript` packs the
tarball and checks it with publint, are-the-types-wrong, three `tsconfig` profiles, Node, Bun
and a browser-bundle probe. Run `just setup` once for `npm ci`. The schema differential tests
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
name, then add a Trusted Publisher for it on npmjs.com: owner `nielsmadan`, repository
`camlock`, workflow `release-typescript.yml`, no environment. The workflow stores no npm token.
Retry a failed publication with
`gh workflow run release-typescript.yml --ref main -f tag=typescript-v0.1.0`. Never move a
published tag.
