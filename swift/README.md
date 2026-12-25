# Camlock for Swift

The `Camlock` library product is the Swift implementation of Camlock: named model
tasks and explicit model-provider connections (OpenRouter, Vercel AI Gateway, and Requesty) for macOS 13+
applications, built with Swift 6.2 or later and no package dependencies.

## Installation

```swift
dependencies: [
    .package(url: "https://github.com/nielsmadan/camlock", .upToNextMinor(from: "0.1.0")),
],
targets: [
    .target(name: "App", dependencies: [.product(name: "Camlock", package: "camlock")]),
]
```

Swift releases are the repository's `vX.Y.Z` tags and are versioned independently of
the Python package. Below 1.0 a minor release may change the API.

## Usage

```swift
import Camlock

let tasks = [try ModelTask(name: "summary", model: .level(.small))]
let client = try Client(tasks: tasks, keyStore: try KeychainStore(appID: "com.example.app"))
let settings = ConnectionSettings(provider: .openrouter, credentialSource: .environment)
let completion = try await client.complete(
    settings, task: "summary", messages: [Message(role: .user, content: "Hello")]
)
```

`ConnectionSettings` is `Codable` and also reads the shared mapping with
`ConnectionSettings.fromMapping(_:)`; it accepts exactly the `provider` and
`credential_source` string keys. `ModelTask` names a task and its model policy.
Structured output takes a Draft 2020-12 JSON Schema as a `JSONObject`; `JSONObject(json:)`
reads one from JSON text or `Data` with the strict parser and `jsonData()` serializes it.
`Completion.decode(_:)` decodes the validated result into a `Decodable` type, and
`JSONValue`'s `objectValue`, `arrayValue`, `stringValue`, `numberValue` and `boolValue` read
nested values of `Completion.parsed`.

`ModelPricing` holds prices as `Foundation.Decimal`, which keeps 38 significant digits: a
longer price string rounds half-up to 38 digits, where the Python package keeps every digit.

## Providers and KeyStatus

- **OpenRouter** (`Provider.openrouter`, `OPENROUTER_API_KEY`, key page
  `https://openrouter.ai/settings/keys`): supports `testConnection`, `keyStatus`, `complete`,
  `decide`, `choose`, `embed`, `rerank`, `submitBatch`, `batchStatus`, `batchResults`,
  `cancelBatch`, `deleteBatch`, `modelInfo`, and `listModels`.
- **Vercel AI Gateway** (`Provider.vercel`, `AI_GATEWAY_API_KEY`, key page
  `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys`): supports `testConnection`,
  `keyStatus`, `complete`, `embed`, `rerank`, `modelInfo`, and `listModels`. Calling `decide`,
  `choose`, or any batch method on `.vercel` throws `CamlockError.invalidRequest`.
- **Requesty** (`Provider.requesty`, `REQUESTY_API_KEY`, key page
  `https://app.requesty.ai/api-keys`): supports `testConnection`, `complete` (top-level
  `reasoning_effort` with `.minimal` mapped to `"min"`, `usage.cost`), `embed`, `modelInfo`, and
  `listModels`. Only `Privacy.standard` is supported on `complete` and `embed` (`.noTraining` and
  `.zdr` throw `CamlockError.invalidRequest`), and calling `keyStatus`, `rerank`, `decide`,
  `choose`, or any batch method on `.requesty` throws `CamlockError.invalidRequest`.

`keyStatus(_:)` returns the `KeyStatus` enum:

```swift
switch try await client.keyStatus(settings) {
case let .keyLimit(limit):
    print(limit.remaining as Any)
case let .accountCredits(credits):
    print(credits.balance as Any)
}
```

`.keyLimit(KeyLimitStatus)` is returned for OpenRouter (`limit`, `remaining`, `limitReset`,
`usage`, `expiresAt`); `.accountCredits(AccountCreditsStatus)` is returned for Vercel AI Gateway
(`balance`, `totalUsed`). `.requesty` does not support `keyStatus(_:)` and throws
`CamlockError.invalidRequest`.

## Keychain

`KeychainStore` defaults to the Data Protection keychain, which needs an app with
keychain entitlements. Pass `.legacyLogin` for the file-based login keychain used by
unsigned command-line tools; macOS may then show a prompt if the item's ACL does not
trust the binary. Keys are stored under a service derived from `appID`. `Client`'s async
methods call any `KeyStore` off Swift's cooperative thread pool, so a blocking prompt does not
starve other tasks.

## Schema validation

Schemas are validated offline by a pure Swift Draft 2020-12 validator. `pattern` and
`patternProperties` use a built-in ECMA-262 regex engine (not NSRegularExpression) with a
deadline, so a pathological pattern times out instead of hanging. Its dialect differs from
the Python package's `re`: `\d`, `\w` and `\b` are ASCII-only, `$` never matches before a
trailing newline, `\p{...}` is accepted and inline flags such as `(?i)` are rejected. See
the shared [contract](../spec/README.md) for the portable subset.

## Development

From the repository root, `just check-swift` and `just check-package-swift` run
`swift/Justfile`'s `check` and `check-package` on macOS. Set
`CAMLOCK_SWIFT_DISABLE_SANDBOX=1` under nono. CI pins SwiftFormat 0.64.7 and
SwiftLint 0.65.1; see [AGENTS.md](AGENTS.md).

## Releasing Swift

A Swift release is an annotated `vX.Y.Z` tag on `main` plus a GitHub release; there is
no registry upload. From the repository root:

```sh
just release swift --dry-run
just release swift
just release swift 0.2.0
```

Curtaincall considers commits touching `swift/`, `Package.swift` and `spec/`, runs
`check` and `check-package`, updates `swift/CHANGELOG.md`, and pushes `main`
with the signed tag. [`release-swift.yml`](../.github/workflows/release-swift.yml)
revalidates the tag, reruns both gates on macOS 26 and publishes the GitHub release
(a pre-release below 1.0). Retry a failed publication with
`gh workflow run release-swift.yml --ref main -f tag=v0.1.0`. Never move a published tag.
