---
name: add-provider
description: Add a model provider to Camlock alongside OpenRouter, such as Anthropic, OpenAI, Gemini or Groq called directly. Covers researching the provider's API, the one-time refactor from a single hardcoded provider to dispatch, the adapter module (key check, completion, errors, options, usage, retry delay), shared spec fixtures, tests, CLI, package probe and docs. Use when asked to "add a provider", "support X directly", "add Anthropic/OpenAI/Gemini support", "a second provider", or "call X without OpenRouter". Do NOT use to change OpenRouter's own behaviour, to change a default model, or to add a model reachable through OpenRouter.
---

# Add a provider

Camlock was written against one provider. Adding a second touches the public contract
(`Provider`, `Settings`, `spec/`), so treat it as a `feat` with a shared-contract change.
Read `AGENTS.md` and `spec/README.md` first.

## Instructions

### Step 1: Research the provider and settle the open decisions

Use `research-tech` on the provider's official API docs. Record each answer with the doc URL
and the quoted line it rests on:

| Question | Camlock surface it feeds |
|---|---|
| Base URL, auth header, API version header | adapter request |
| A cheap authenticated endpoint that checks a key without spending tokens | `verify_key` |
| Key page URL, the conventional env var name, special key types (OpenRouter's management keys) | `ProviderInfo`, error codes |
| Completion endpoint, request shape, system-message handling | adapter `complete` |
| Finish/stop reasons: normal stop, length, content filter, refusal, tool use | completion checks |
| Structured output: JSON Schema support, strict mode, schema restrictions | `schema=` |
| Reasoning control: levels or token budget, and what an unsupported level does | `reasoning_effort` |
| Decision or choice endpoint, if any | adapter `decide`/`choose` |
| Embeddings endpoint, encoding formats, dimension control | adapter `embed` |
| Rerank endpoint, `top_n` semantics, score range | adapter `rerank` |
| Batch API: submit, status, results (pagination), cancel, delete endpoints, per-item error shape, retention | adapter batch methods |
| Output cap parameter, and whether it includes reasoning tokens | `max_output_tokens` |
| Usage fields and whether cost is reported (often it is not, so it stays `None`) | `Usage` |
| Error body shape, status codes, `Retry-After` on 429/503 | error mapping, `retry_after` |
| Current small, standard and large models | `_DEFAULT_MODELS` |
| Key budget: the key's own limit, remaining, reset and usage, and whether it needs a special key type | `key_status` |
| Public model catalog: one-model and per-kind listing endpoints, pricing units, context length, structured output flag, and whether they need a key | `model_info`/`list_models` |
| Privacy routing: per-request no-training and zero-data-retention controls, and the error for a policy miss | `Task.privacy`, `privacy_unavailable` |
| Public list of zero-data-retention models or endpoints, if any | `ModelInfo.zdr_available`, `list_models(privacy=...)` |

Then ask the user, in one round, only what the docs cannot settle:
- the three default models;
- how each `ReasoningEffort` level maps, when the provider has fewer levels or uses a token
  budget (reject a level with `invalid_request` before sending, or map it to the nearest one);
- what to do when the provider cannot enforce a schema. Camlock always validates locally, so
  the choice is between sending with local validation only and rejecting `schema=`.

Done when every row has a sourced answer or a user decision.

### Step 2: One-time refactor to provider dispatch (skip if already done)

It is already done if `python/src/camlock/client.py` no longer imports `_openrouter` directly.
Otherwise make a separate `chore:` commit that changes no behaviour and no fixture:

1. Move the transport out of `_openrouter.py` into a shared private module (for example
   `_http.py`): `_request`, `_read_body`, the 16 MiB body cap, timeout and exception handling,
   `_retry_after`, `_token_count`, `_finite_float`, `_nonnegative_float` and `_usage`.
   Parameterise it by base URL, headers and an error-mapping callback. Keep its guarantees
   exactly: `trust_env=False`, `auth=None`, `follow_redirects=False`, `Accept-Encoding:
   identity` with other encodings rejected unread, a borrowed `http_client` never closed, a
   default client always closed, the path and `params` built inside the guarded block (a
   URL that cannot be built is `invalid_request`), and, when `api_key` is `None`, no
   `Authorization` header, `key_rejected`, `forbidden` or `credits_required` remapped to
   `provider_error`, and the `is_embedded_error` callback that lets batch endpoints accept
   a `failed` job envelope without treating its `error` as an embedded HTTP error.
2. Dispatch in `Client` with a `Provider` to adapter mapping. Each adapter exposes
   `verify_key(http_client, key)` and `complete(...)` with the current `_openrouter.complete`
   signature, plus `key_status`, `model_info`, `list_models`, `decide`, `choose`, `embed`,
   `rerank`, `submit_batch`, `batch_status`, `batch_results`, `cancel_batch` and
   `delete_batch`, each with its current `_openrouter` signature, and takes the `privacy`
   keyword on the request functions (Step 4 says when to reject a level). A provider
   without one of them rejects it with `invalid_request` instead of leaving it out. The
   catalog calls take a `Provider`, not `Settings`.
3. Fix `Client._selected_key`: it reads `providers()[0].env_var`. Look the env var up by
   `settings.provider` instead.
4. Run `timeout 300 just check`. The test count is unchanged and green.

### Step 3: Add the provider to the contract

In `python/src/camlock/contracts.py`:
- add a `Provider` member whose value is the lowercase ID users type in setup;
- append a `ProviderInfo` to `_PROVIDERS` (its order is the CLI's listing order) with label,
  key page URL, env var and one-sentence key instructions;
- add `_DEFAULT_MODELS` entries for all three `ModelLevel`s. Without them,
  `Task(..., ModelLevel.X).resolve_model(new)` raises `invalid_task`.

`keyring_store.py` needs no change, because it keys the native slot by `provider.value`.

### Step 4: Write the adapter `python/src/camlock/_<provider>.py`

Mirror `_openrouter.py` section by section:
- `verify_key`: the cheap endpoint from Step 1. Never spend tokens on a check without the
  user's explicit agreement.
- Status and provider-error mappings onto existing `ErrorCode`s. Add a new code only if no
  existing one fits, and add its message to `errors.py`.
- Completion checks: only a normal stop with non-blank text succeeds. Length becomes
  `incomplete_response`, filter and refusal become `content_filtered`, and tool calls or empty
  text become `incomplete_response`. A malformed envelope becomes `invalid_response`.
- Options: map `reasoning_effort` and `max_output_tokens` as decided in Step 1. An option the
  provider cannot express fails with `invalid_request` in `Client.complete` before any store
  or network access.
- Structured output: send the provider's schema format, and always pass the text through
  `structured_result` so local validation still decides.
- Usage: build `Usage` leniently with the shared helpers. Never raise on usage shape.
- `decide`, `choose`, `embed` and `rerank`: implement each against the provider's endpoint, or
  reject it explicitly with `invalid_request` before any network access. Do not leave one
  silently routed to OpenRouter.
- Batch methods: implement `submit_batch`, `batch_status`, `batch_results`, `cancel_batch` and
  `delete_batch` against the provider's batch API, or reject each explicitly with
  `invalid_request` before any network access. Do not leave one silently routed to OpenRouter.
  Keep the item-error isolation of `batch_results`: one failed item never fails the page.
- `key_status`, `model_info` and `list_models`: implement each, or reject it explicitly with
  `invalid_request` before any network access. Fill `KeyStatus` and `ModelInfo` from the
  provider's own fields and keep every path, field name and filter value in the adapter;
  the public types stay provider-neutral. Catalog calls never read or send a key.
- Privacy: map each `Privacy` level to the provider's routing control, or reject a level the
  provider cannot enforce with `invalid_request` before sending. Batch privacy is enforced
  before key lookup as well as before network access. Never send a request at a
  weaker level than the task asks for, and map a policy miss to `privacy_unavailable`.

Invariants the existing tests enforce, so the new tests must enforce them too:
- Raise `CamlockError` outside `except` blocks (the `except ...: pass`, then raise, pattern),
  so `__context__` and `__cause__` stay `None`.
- Messages never contain keys, prompts or raw provider text. Only `code`, `status_code` and
  `retry_after` vary.

### Step 5: Make provider-neutral text generic

- `errors.py` `_MESSAGES` name OpenRouter and `OPENROUTER_API_KEY`, but are shared by every
  provider. Reword them neutrally ("The provider rejected the selected API key.", "Set the
  selected provider's API key variable or configure a dedicated app key."). Keep
  `management_key` OpenRouter-specific unless the new provider has an equivalent.
- `python/examples/cli.py` prints "OpenRouter accepted the API key." and similar. Use
  `ProviderInfo.label` and `env_var` for the selected provider.
- `python/scripts/package_check.py` excludes only `OPENROUTER_API_KEY` from the child
  environment. Add the new env var, or a developer's real key reaches the package check.

### Step 6: Shared contract and tests

- `spec/fixtures/<provider>.json`: mirror `openrouter.json`'s sections (`key_checks`,
  `key_status_responses`, `model_info_responses`, `model_list_responses`, `http_errors`,
  `embedded_errors` if the provider has them, `completion_choices`, `completion_responses`,
  `request_options`, `usage`, `decision_responses`, `choice_responses`,
  `embedding_responses`, `rerank_responses`, `structured`, `batch_submit_responses`,
  `batch_status_responses`, `batch_results_responses`, `batch_cancel_responses`,
  `batch_delete_responses`). Use synthetic model IDs,
  and put `synthetic-sensitive-key` in error bodies to prove non-disclosure.
- `spec/fixtures/contracts.json`: add valid settings for the new provider.
- `spec/README.md`: give the connection test, key status, privacy routing, model catalog,
  completion and batch details for each provider, and add a column for the provider in the
  model and privacy tables.
- `python/tests/test_<provider>.py`: drive it from the new fixture, mirroring
  `test_client.py`. Move shared helpers (`MemoryStore`, `_safe_error`, `_no_request`) to
  `tests/conftest.py` rather than copying them.
- Cross-provider tests:
  - environment settings for each provider read only that provider's variable;
  - a task pinned with `{Provider.OPENROUTER: ...}` raises `invalid_task` under the new
    provider;
  - the CLI lists both providers and configures the new one;
  - two providers' keys coexist in `KeyringStore`.
- `python/scripts/package_probe.py`: one configure, test and complete round trip for the new
  provider through the installed example.
- Swift: `swift/Tests/CamlockTests` reads `spec/fixtures` directly, so the new
  `contracts.json` settings fail Swift CI until `swift/Sources/Camlock` has the provider too.
  Port the adapter there, add a Swift driver for the new fixture file and list it in
  `FixtureCoverageTests` (read `swift/AGENTS.md`), or agree a plan with the user before
  leaving Swift behind.

### Step 7: Docs, verify and commit

1. Update `README.md`, `python/README.md` and `python/examples/README.md`: provider list,
   env var, key page and where prompts are sent.
2. Run `grep -rn -i openrouter python/src python/examples README.md python/README.md`. Every
   remaining hit must be genuinely OpenRouter-specific.
3. Run `timeout 300 just check` and `timeout 600 just check-package`, and on macOS
   `just check-swift` and `just check-package-swift`. Read every exit code directly and
   confirm the new test file ran (the count went up and the file name appears).
4. Commit: the Step 2 refactor as `chore: dispatch completions by provider`, then
   `feat: add <Provider> provider` for the rest. Do not run `just release`. Adding a
   provider is a minor release, and releasing is the user's call.

## Examples

### Example: add Anthropic

User says: "add Anthropic as a provider so apps can use it without OpenRouter".

Actions:
1. Research the Messages API: `x-api-key` and `anthropic-version` headers, `GET /v1/models`
   as the key check, `stop_reason` values, `max_tokens` being required, the extended
   thinking controls, the current structured output parameter, and the usage fields, which
   carry no cost.
2. Ask the user for the three default models, and whether `none`/`minimal` are rejected or
   mapped.
3. Commit the dispatch refactor (Step 2) with a green check.
4. Add `Provider.ANTHROPIC`, `ProviderInfo` (`ANTHROPIC_API_KEY`) and the defaults; write
   `_anthropic.py`, `spec/fixtures/anthropic.json` and `tests/test_anthropic.py`; make the
   messages and example text neutral; exclude `ANTHROPIC_API_KEY` in `package_check.py`.
5. Both checks are green. Commit `feat: add Anthropic provider`.

Result: `Settings(Provider.ANTHROPIC, CredentialSource.ENVIRONMENT)` works end to end, the
OpenRouter fixtures and tests are unchanged, and no release was cut.

## Troubleshooting

### `invalid_task` when completing with the new provider
**Cause:** `_DEFAULT_MODELS` lacks an entry for that provider and level, or the task pins a
model map without the new provider.
**Solution:** add all three defaults. A pinned task needs an entry per provider it should
run on; that is intended behaviour, so document it rather than falling back.

### `_safe_error` fails on `__context__` or `__cause__`
**Cause:** the adapter raises `CamlockError` inside an `except` block, or uses `raise ... from`.
**Solution:** catch, `pass`, and raise after the block, as `_openrouter.py` and `client.py` do.

### The environment source reads the wrong key
**Cause:** `Client._selected_key` still uses `providers()[0].env_var`.
**Solution:** look the variable up by `settings.provider` (Step 2.3), and keep the test that
sets both variables and checks each provider reads its own.

### The provider has no free key-check endpoint
**Cause:** some APIs offer only paid calls.
**Solution:** prefer any authenticated listing endpoint (models, account). If none exists, stop
and ask the user before making `verify_key` send a minimal completion, because it spends credits.
