# Camlock for Python

Camlock is a typed Python 3.11+ library for applications with named model tasks and explicit
model-provider connections (OpenRouter, Vercel AI Gateway, and Requesty).

```sh
python -m pip install camlock
```

## Providers

| Provider | `Provider` enum | Env var | API keys page | `key_status` variant | Supported operations |
| --- | --- | --- | --- | --- | --- |
| OpenRouter | `Provider.OPENROUTER` (`"openrouter"`) | `OPENROUTER_API_KEY` | `https://openrouter.ai/settings/keys` | `KeyLimitStatus` | `test_connection`, `key_status`, `complete`, `decide`, `choose`, `embed`, `rerank`, `submit_batch`, `batch_status`, `batch_results`, `cancel_batch`, `delete_batch`, `model_info`, `list_models` |
| Vercel AI Gateway | `Provider.VERCEL` (`"vercel"`) | `AI_GATEWAY_API_KEY` | `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys` | `AccountCreditsStatus` | `test_connection`, `key_status`, `complete`, `embed`, `rerank`, `model_info`, `list_models` |
| Requesty | `Provider.REQUESTY` (`"requesty"`) | `REQUESTY_API_KEY` | `https://app.requesty.ai/api-keys` | — | `test_connection`, `complete`, `embed`, `model_info`, `list_models` |

Calling `decide`, `choose`, or any batch method (`submit_batch`, `batch_status`,
`batch_results`, `cancel_batch`, `delete_batch`) with `Provider.VERCEL` raises
`CamlockError` with code `invalid_request`. Calling `key_status`, `rerank`, `decide`, `choose`,
or any batch method with `Provider.REQUESTY` raises `CamlockError` with code `invalid_request`.
On Requesty, `complete` and `embed` support `Privacy.STANDARD` only (`Privacy.NO_TRAINING` and
`Privacy.ZDR` raise `invalid_request`).

## Choose a connection

Camlock reads and writes a mapping containing `provider` and
`credential_source`. Embed that mapping at a path that fits your app and
use your existing config reader and writer.

A JSON host could use `ai_connection`.

```json
{
  "theme": "dark",
  "ai_connection": {
    "provider": "openrouter",
    "credential_source": "environment"
  }
}
```

A TOML host could place the same fields at `models.connection`.

```toml
theme = "dark"

[models.connection]
provider = "openrouter"
credential_source = "environment"
```

Pass the chosen mapping to `Settings.from_mapping()`. With the JSON example,
`app_config` is the object loaded by the host's reader. A missing
`ai_connection` means setup is needed.

```python
from camlock import Settings

settings = (
    Settings.from_mapping(app_config["ai_connection"]) if "ai_connection" in app_config else None
)
```

In the JSON example's setup command, `client` is the host's Camlock `Client`.
Reload the app config after setup succeeds and save the updated mapping.
Use your app's config reader and writer for `load_app_config()` and
`save_app_config()`. If your app shares this file across writers, perform
the read and update in its config transaction.

```python
from camlock import configure_cli

selected = configure_cli(client)
if selected is not None:
    app_config = load_app_config()
    save_app_config({**app_config, "ai_connection": selected.to_mapping()})
```

`provider` is `"openrouter"`, `"vercel"`, or `"requesty"`. Saving `environment` opts into the
provider's environment variable (`OPENROUTER_API_KEY` for OpenRouter, `AI_GATEWAY_API_KEY` for
Vercel AI Gateway, `REQUESTY_API_KEY` for Requesty). Camlock reads its current value for each operation. The interactive helper shows
where to get a key and asks for confirmation before sending an environment key. A canceled
setup returns `None`.

For a dedicated key, install `python -m pip install 'camlock[keyring]'` and
pass `key_store=KeyringStore("your-app-id")` to `Client`. The adapter supports
macOS Keychain, Windows Credential Manager, Secret Service, and libsecret.
You can also supply a host implementation of `KeyStore`. GUI hosts can use a
masked prompt and call `client.configure(settings, api_key=key)` with
`credential_source = "app_key"`. Camlock verifies the candidate before saving
it. Keep keys in the selected source and store only the selectors in config.
If the credential store is unavailable, setup can use the explicitly selected
environment source.

Keep the same app ID across launches to reopen its saved key. The adapter
uses one native slot per app and provider. Its atomic macOS writes and exact
Windows credential lookup depend on the keyring 25.7 backend interface.

## Run a named task

With the environment selection above and `OPENROUTER_API_KEY` (or `AI_GATEWAY_API_KEY` for
`vercel`, `REQUESTY_API_KEY` for `requesty`) set in the host process, this example checks available credentials and sends one
synthetic prompt using the `settings` loaded above. `status()` is local.
`test_connection()` checks key acceptance with the selected provider without running
a completion.

```python
from camlock import Client, Message, ModelLevel, Task

client = Client([Task("summary", ModelLevel.SMALL)])
if settings is not None and client.status(settings).key_available:
    client.test_connection(settings)
    result = client.complete(
        settings, "summary", [Message("user", "Summarize: The gauge recorded 12 mm of rain.")]
    )
    print(result.text)
```

Tasks can use a model [size](https://github.com/nielsmadan/camlock/blob/main/spec/README.md#model-selection) or a concrete ID
such as `Task("label", {Provider.OPENROUTER: "openai/gpt-5.6-terra", Provider.VERCEL: "openai/gpt-5.6-terra", Provider.REQUESTY: "openai/gpt-5.6-terra"})`.
Sizes are for `complete()` and `submit_batch()` only; `decide()`, `choose()`, `embed()`
and `rerank()` need a concrete ID and raise `invalid_task` for a size.
`Completion.model` is the model ID returned by the provider. For structured output,
pass an object JSON Schema to `complete(..., schema=schema)` and read the
validated object from `Completion.parsed`. With the default OpenAI model family,
list every property in `required` and set `additionalProperties` to `false`
for every object, including objects nested in arrays. Camlock forwards the
schema as supplied. The CLI example includes a nested schema.

Pass `reasoning_effort=ReasoningEffort.HIGH`, or its string value `"high"`, to
`complete()` to set how much the model reasons (OpenRouter and Vercel AI Gateway
send `reasoning.effort`; Requesty sends top-level `reasoning_effort`, mapping
`minimal` to `"min"`). The levels run from `none`
through `minimal`, `low`, `medium`, `high`, and `xhigh` to `max`.
Pass `max_output_tokens` to cap the tokens the model spends on reasoning and
the answer together. A completion that reaches the cap raises
`incomplete_response`. Any other `reasoning_effort` value, or a cap that is
not a positive integer, raises `invalid_request` before Camlock sends the
request.

`Completion.usage` holds the prompt, completion, and reasoning token counts and
the cost in US dollars as reported by the provider. Each field is `None` when the
response omits it or reports an invalid value, and `usage` is `None` when the
response has no usage object.

Handle `CamlockError` by its stable `code` and optional HTTP `status_code`.
`retry_after` holds the seconds from a numeric `Retry-After` header on an HTTP
error response, such as a `rate_limited` one, and is `None` otherwise.
For example, `missing_key` calls for checking the selected source,
`malformed_key` calls for correcting its value, and `key_rejected` calls for
rotating the key. `store_unavailable` indicates a credential store that the app
cannot access. Exception messages omit keys, prompts, and raw provider responses.
Completion prompts and schemas are sent to the configured provider and the serving model provider.

`camlock.REJECTS_DUPLICATE_JSON_KEYS` is `True` in builds that reject duplicate
object keys at any depth in both the provider response envelope and the model's
structured JSON output. Applications can check this flag before making requests.

## Run batch completions (OpenRouter)

Batch operations are supported on OpenRouter only; calling them with `Provider.VERCEL`
or `Provider.REQUESTY` raises `invalid_request`. `submit_batch` sends many completion requests as one asynchronous
batch job at OpenRouter's batch pricing. Each `BatchRequest` has a unique `id` and its
own messages; `reasoning_effort` and `max_output_tokens` can be set per item
or once for the whole call, with the item value winning. Tasks may use a model
size or a pinned model ID. `schema` sends the same JSON Schema
`response_format` as `complete` on every item and validates each result locally
when read.

```python
import time

from camlock import BatchRequest, Client, Message, Provider, Task

schema = {
    "type": "object",
    "properties": {"label": {"type": "string"}},
    "required": ["label"],
    "additionalProperties": False,
}
client = Client([Task("invoice-labels", {Provider.OPENROUTER: "openai/gpt-5.6-terra"})])
job = client.submit_batch(
    settings,
    "invoice-labels",
    [
        BatchRequest("invoice-1", [Message("user", "Label invoice 234")]),
        BatchRequest("invoice-2", [Message("user", "Label invoice 235")]),
    ],
    schema=schema,
)
while not client.batch_status(settings, job.id).status.is_terminal:
    time.sleep(60)  # poll on your own schedule
page = client.batch_results(settings, job.id, schema=schema)
for result in page.results:
    if result.completion is not None:
        print(result.id, result.completion.parsed)
    else:
        print(result.id, "failed with", result.error)
```

Poll `batch_status` until `BatchStatus.is_terminal`, then read results with
`batch_results`. Pages carry `has_more` and `next_cursor`; pass the cursor
back as `cursor=` and size pages with `limit=` (1 to 1000). Item outcomes are
isolated: each `BatchResult` holds either a `completion` or an `ErrorCode` in `error`,
so one failed item never fails the page. Pass the same `schema` when reading
results to populate `Completion.parsed`; validation runs at read time. The
batch status response includes the full inline `results` array once the batch
completes, which can exceed Camlock's 16 MiB body cap for large batches and
fail the status call itself. Camlock ignores the inline array, so for large
batches skip `batch_status` and poll `batch_results` directly — waiting past
`batch_not_ready` — in bounded pages.

Batch requests cannot send `provider.require_parameters`, so schema enforcement
happens locally when results are read, not during generation. A `timeout`,
`network_error`, or 5xx on `submit_batch` is ambiguous — the batch may have
been created, and there is no idempotency key, so do not retry blindly; list
or reconcile out of band instead. A brief post-submit window can answer
`batch_status` with `batch_not_found` while the batch registers. Right after
completion, `batch_results` can briefly return `batch_not_ready` while results
settle. If polling `batch_results` directly yields an empty first page
(`results == ()` and `has_more is False`), call `batch_status` once to
distinguish a failed, expired, or cancelled batch.

`cancel_batch` asks OpenRouter to stop a running batch and `delete_batch`
removes the OpenRouter-held artifacts before the 30-day retention ends,
requesting upstream deletion where the serving provider supports it. A missing batch raises
`batch_not_found`, reading results before completion or deleting a running
batch raises `batch_not_ready`, and results read after retention raise
`batch_expired`. Zero-data-retention tasks cannot use batches because no
batch routing enforces it: a `Privacy.ZDR` task raises
`privacy_unavailable` before any key lookup or request, while `standard` and
`no_training` tasks are covered by OpenRouter's batch guarantee not to train
on data. Batch prompts and schemas are sent to OpenRouter and the serving
provider.

## Check the key's budget

`client.key_status(settings)` uses the selected key and returns a `KeyStatus` tagged union:
`KeyLimitStatus | AccountCreditsStatus`. Requesty does not support `key_status` and raises
`invalid_request`.

- `KeyLimitStatus` (`kind == "key_limit"`, returned for OpenRouter): reports the key's `limit`,
  `remaining` budget under that limit, `usage` in US dollars, plus `limit_reset` and `expires_at`
  when reported. `limit` and `remaining` are `None` for an unlimited key, and `remaining` is
  `0.0` for an overspent one. `remaining` is what is left under the key's own limit, not an
  account balance, and `limit_reset` is the provider's opaque label. Checking OpenRouter's account
  credit balance requires a management key, which Camlock rejects.
- `AccountCreditsStatus` (`kind == "account_credits"`, returned for Vercel AI Gateway): reports
  the account credit `balance` (negative values clamp to `0.0`) and `total_used` in US dollars
  (negative values are reported as `None`).

```python
from camlock import AccountCreditsStatus, KeyLimitStatus

if settings is not None:
    status = client.key_status(settings)
    if isinstance(status, KeyLimitStatus):
        print("remaining:", status.remaining)
    elif isinstance(status, AccountCreditsStatus):
        print("balance:", status.balance)
```

## Keep sensitive tasks private

Set `privacy=Privacy.ZDR` on a task to route only to zero-data-retention
endpoints (`provider.zdr: true` on OpenRouter; `providerOptions.gateway.zeroDataRetention: true`
on Vercel AI Gateway). OpenRouter also treats Safety Retention endpoints, which may retain
prompts and responses to prevent abuse but never for training, as eligible
unless your account's privacy settings are "ZDR only". `Privacy.NO_TRAINING`
excludes providers that may store data (`provider.data_collection: "deny"` on OpenRouter;
`providerOptions.gateway.disallowPromptTraining: true` on Vercel AI Gateway), and the default
`Privacy.STANDARD` uses the account's routing settings. Task privacy adds to any privacy
settings on your account. On Requesty, only `Privacy.STANDARD` is supported; `Privacy.NO_TRAINING`
and `Privacy.ZDR` on Requesty `complete` and `embed` raise `invalid_request` before schema
preparation, key lookup, or network access.

```python
from camlock import Client, ModelLevel, Privacy, Task

client = Client([Task("private-summary", ModelLevel.SMALL, privacy=Privacy.ZDR)])
```

The registered level applies to every synchronous request for that task; for
batch completions, `zdr` is rejected before any key lookup or request and
`no_training` relies on
OpenRouter's batch no-training guarantee. When routing
finds no endpoint that meets the data policy, Camlock raises
`CamlockError` with code `privacy_unavailable`.

## Look up models

`model_info` and `list_models` read the provider's public catalog (`Provider.OPENROUTER`,
`Provider.VERCEL`, or `Provider.REQUESTY`). They take a `Provider` instead of settings, send no API key, and work
before setup. `model_info` resolves a registered task's model, sizes included, and returns a
`ModelInfo`.

```python
from camlock import Client, ModelLevel, Privacy, Provider, RequestKind, Task

client = Client([Task("summary", ModelLevel.SMALL)])
info = client.model_info(Provider.OPENROUTER, "summary")
print(info.model, info.context_length, info.pricing.prompt, info.zdr_available)

private_embedders = client.list_models(
    Provider.OPENROUTER, RequestKind.EMBEDDING, privacy=Privacy.ZDR
)
print([model.model for model in private_embedders])
```

`ModelInfo` holds the catalog's model ID, display name, context length,
`request_kinds`, whether the model serves strict JSON Schema output, and
whether it has a strict zero-data-retention endpoint. `pricing` holds
`Decimal` US dollar prices per prompt and completion token, per request, and
per cached input token read and written (`request` is `None` on Vercel AI Gateway and Requesty).
A missing or malformed field is `None` (or empty or false).

On OpenRouter, prices are model-level and exclude tiered pricing and variant
surcharges: a lookup of a variant such as `:online` describes the base model
and reports `zdr_available` as `False`. `list_models` returns a tuple of the
models that serve a `RequestKind`, or its string value, in OpenRouter's order.
`privacy=Privacy.ZDR` keeps only models with a strict ZDR endpoint and, as
`model_info` does for a ZDR task, reports structured output only when one of
those endpoints supports it. `Privacy.NO_TRAINING` raises `invalid_request`, since
no public data confirms it. The ZDR list previews routing; a ZDR task can still
raise `privacy_unavailable`. An OpenRouter catalog call makes two requests, one
of them a download of about 1 MB, and its `timeout` (10 seconds for `model_info`,
30 for `list_models`) applies to each request. A model the catalog does not have
raises `invalid_task` after one request.

On Vercel AI Gateway, `model_info` and `list_models` read public `GET /v1/models`
(one request) and report `zdr_available` as `False` and `structured_output`
regardless of task privacy. `list_models(Provider.VERCEL, ..., privacy=Privacy.ZDR)`
returns `()` without sending a network request, and `privacy=Privacy.NO_TRAINING`
raises `invalid_request` before any network request.

On Requesty, `model_info` and `list_models` read public `GET /v1/models` (one
request), ignore task privacy in `model_info`, map `api` (`"chat"` to
`completion`, `"embedding"` to `embedding`), read `context_window` and the tier in
`pricing` with `prompt_tokens_threshold == 0` (from decimal strings or finite
nonnegative numbers), report `zdr_available` as `False`, and report
`structured_output` regardless of task privacy. `list_models(Provider.REQUESTY,
..., privacy=Privacy.ZDR)` returns `()` without sending a network request, and
`privacy=Privacy.NO_TRAINING` raises `invalid_request` before any network
request. None of the providers' catalog results are cached by Camlock.

## Ask binary questions (OpenRouter)

`decide` is supported on OpenRouter only; calling it with `Provider.VERCEL` or
`Provider.REQUESTY` raises `invalid_request`. Register a concrete OpenRouter Decisions model; a size raises `invalid_task`.
Call `decide` with your selected connection, the text to evaluate, and a mapping
from question names to instructions. [OpenRouter Decisions model catalog](https://openrouter.ai/api/v1/models?output_modalities=decisions)

```python
from camlock import Client, Provider, Task

client = Client([Task("invoice-review", {Provider.OPENROUTER: "typesafe/jev-1.14"})])
decision = client.decide(
    settings,
    "invoice-review",
    state="Invoice 234 was due April 5 and is still unpaid as of April 12.",
    questions={"overdue": "Is the invoice overdue?"},
)
print(decision.answers["overdue"])
```

Each answer is a probability of true from `0.0` to `1.0`. Question names use
1 to 64 ASCII letters, digits, underscores, or hyphens. Each instruction must
contain text. The serving model ID is `decision.model`, and `decision.usage`
reports token counts and cost when supplied. A refused question raises
`content_filtered`. Missing or malformed answers raise `invalid_response`.
Pass `timeout` in seconds to override the default of 10 seconds per HTTP
phase. Camlock sends the state and instructions to OpenRouter and the
serving provider.

## Pick one option (OpenRouter)

`choose` is supported on OpenRouter only; calling it with `Provider.VERCEL` or
`Provider.REQUESTY` raises `invalid_request`. It asks a Decisions model to pick one of at least two options. Register a
concrete Decisions model, then pass the text, instructions, and a mapping from
option names to descriptions.

```python
choice = client.choose(
    settings,
    "invoice-review",
    state="Invoice 234 was charged twice.",
    instructions="Which team should handle this?",
    options={
        "billing": "Charges, refunds, and invoices",
        "support": "Everything else",
    },
)
print(choice.winner, choice.probabilities["billing"])
```

The instructions and every option name and description must contain text; names
are otherwise free-form. `choice.winner` is the option the model picked and
`choice.probabilities` is a read-only mapping with one probability from `0.0`
to `1.0` for each option, in your order. A response that lacks probabilities,
names an unknown option, or is otherwise malformed raises `invalid_response`,
and a refusal raises `content_filtered`. `choice.model`, `choice.usage`, and the
10 second default `timeout` work as for `decide`. Camlock sends the text,
instructions, and descriptions to OpenRouter and the serving provider.

## Embed texts

`embed` turns a list of texts into one vector per text. Register a concrete
embedding model ID; a size raises `invalid_task`.

```python
embeddings = client.embed(settings, "search-index", ["first text", "second text"])
print(embeddings.dimensions, embeddings.vectors[0][:3])
```

`embeddings.vectors` is a tuple of tuples of Python floats in input order.
Texts must be a nonempty sequence of nonempty strings, not a single string. Pass
`dimensions` (1 to 65536) for models that can shorten vectors; a response with a
different length raises `invalid_response`. `input_type` is a model-specific
passthrough such as `"search_query"` or `"search_document"`; providers that do
not support it ignore it. Store the task's model ID and `dimensions` with your
index and re-embed every entry when either changes, since vectors from
different models do not compare. `embeddings.model` can differ in form from the
requested ID. Size batches to about 700,000 numbers per response, the limit for
providers that return JSON floats. The default `timeout` is 60 seconds. Camlock sends the texts to
the configured provider and the serving model provider.

## Rerank candidates

`rerank` is supported on OpenRouter and Vercel AI Gateway (calling `rerank` with
`Provider.REQUESTY` raises `invalid_request`); it orders documents by relevance to a query. Register a concrete reranking
model ID; a size raises `invalid_task`.

```python
ranking = client.rerank(
    settings, "search-rerank", query="refund policy", documents=["first", "second"], top_n=1
)
best = ranking.results[0]
print(best.index, best.relevance_score)
```

`ranking.results` holds `RankedDocument` items, highest `relevance_score` first,
where `index` is the position in your `documents`. The query must be nonblank and
the documents a nonempty sequence of nonempty strings, not a single string.
`top_n` must be a positive integer; Camlock sends at most `len(documents)`. The
score range depends on the model and scores only compare within one model. A
document missing from the results was not returned, not scored lowest. The
default `timeout` is 30 seconds. On Vercel AI Gateway, Camlock sends
`return_documents: false` and falls back to the requested model ID when the response omits
`model` or sets it to `null`. Camlock sends the query and documents to the configured provider and the serving model
provider.

See the [CLI example](https://github.com/nielsmadan/camlock/blob/main/python/examples/README.md) for an optional live walkthrough or
the [shared contract](https://github.com/nielsmadan/camlock/blob/main/spec/README.md) for the behavior verified offline.
