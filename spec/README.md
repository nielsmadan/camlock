# Camlock contract

## Connection settings

The portable connection value is a mapping with two string fields. The host
application chooses where to put this value in its config and uses its own
parser and writer. An absent mapping means the application has yet to choose
a connection.

```json
{
  "provider": "openrouter",
  "credential_source": "environment"
}
```

The credential source is either `environment` or `app_key`. The former selects
the current value of the provider's environment variable (`OPENROUTER_API_KEY`
for `openrouter`, `AI_GATEWAY_API_KEY` for `vercel`, `REQUESTY_API_KEY` for
`requesty`). The latter selects a
dedicated key from the host application's credential store. The mapping contains
only the two selector fields. The host's other settings can surround it in the
same config file.

An explicit environment selection authorizes use of that variable. Interactive
setup must confirm the source before sending an ambient key. Every operation
uses the selected source. Local status reports whether the selected key is
present. A connection test sends `GET /api/v1/key` on OpenRouter (succeeding
only when OpenRouter accepts a regular API key), `GET /v1/credits` on Vercel
AI Gateway (succeeding only when the response is a JSON object with at least a
valid `balance` or `total_used` field), or `GET /v1/models` on Requesty
(succeeding only when `data` is a JSON list; HTTP 403 remaps to `key_rejected`
during key verification in `test_connection` and `configure` only). Camlock reports `malformed_key` before
sending a credential with invalid characters. Dedicated key setup tests the
candidate before writing it to the host's store. The host saves the selected
settings.

## Key status

`key_status` returns a tagged union (`KeyStatus`): `KeyLimitStatus`
(`kind: "key_limit"`) for OpenRouter and `AccountCreditsStatus`
(`kind: "account_credits"`) for Vercel AI Gateway. Requesty does not support
`key_status` and rejects it with `invalid_request`.

On OpenRouter, `key_status` uses the selected credential and sends
`GET /api/v1/key` with the same 10-second timeout as the connection test. The
response must have a `data` object and a boolean `is_management_key`. A
management key raises `management_key`. `test_connection` continues to return no
value on success.

| Field (`KeyLimitStatus`) | Meaning |
| --- | --- |
| `kind` | `"key_limit"`. |
| `provider` | Provider that issued the selected key (`openrouter`). |
| `limit` | Spending limit on the key, in US dollars. |
| `remaining` | Amount left under this key's own limit, in US dollars, read from `limit_remaining`. It is not an account balance. |
| `limit_reset` | Provider's interval label for the reset, such as `daily`. The label is opaque; Camlock does not interpret it. An absent value means none was reported. |
| `usage` | Total spend on the key, in US dollars. |
| `expires_at` | Expiry timestamp as reported by the provider. An absent value means the key has no expiry. |

Camlock reports missing or malformed optional fields as absent. Amounts must
be finite, nonnegative numbers, except that a finite negative `limit_remaining`
(an overspent key) reports `remaining` as `0.0`, which differs from absent. The reset interval and expiry must be nonblank
strings. A key with no spending limit reports both `limit` and `remaining` as
absent. Checking the account credit balance via `GET /api/v1/credits` requires
a management key, which Camlock rejects.

On Vercel AI Gateway, `key_status` uses the selected credential and sends
`GET /v1/credits` with the 10-second timeout. The response must be a JSON object
with at least one valid `balance` or `total_used` field; otherwise both
`test_connection` and `key_status` raise `invalid_response`.

| Field (`AccountCreditsStatus`) | Meaning |
| --- | --- |
| `kind` | `"account_credits"`. |
| `provider` | Provider that issued the selected key (`vercel`). |
| `balance` | Account credit balance, in US dollars. Finite negative values clamp to `0.0`. |
| `total_used` | Total account credits used, in US dollars. Negative values are dropped to absent. |

Vercel amounts parse from finite JSON numbers or strict ASCII decimal strings
matching `-?[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?`. Non-finite, overflowing, or
malformed values are reported as absent.

## Model selection

Each task has a unique nonblank name and chooses one model policy. A size uses
Camlock's default for the selected provider. A provider-to-model map sends the
configured model ID verbatim. Camlock reserves the three size names for the
size policy. Use a concrete model ID when a task depends on model identity.
Sizes apply to synchronous and batch completions only. Every other request
kind needs a concrete model ID and raises `invalid_task` for a size, before
any key lookup or request.

| Size | OpenRouter default | Vercel AI Gateway default | Requesty default |
| --- | --- | --- | --- |
| `small` | `openai/gpt-5.6-luna` | `openai/gpt-5.6-luna` | `openai/gpt-5.6-luna` |
| `standard` | `openai/gpt-5.6-terra` | `openai/gpt-5.6-terra` | `openai/gpt-5.6-terra` |
| `large` | `openai/gpt-5.6-sol` | `openai/gpt-5.6-sol` | `openai/gpt-5.6-sol` |

## Privacy

Each task has a privacy level. The level defaults to `standard` and applies to
`complete`, `decide`, `choose`, `embed`, and `rerank` on OpenRouter, to
`complete`, `embed`, and `rerank` on Vercel AI Gateway, and to `complete` and
`embed` on Requesty (where only `standard` is supported). Routing adds the task's
constraint to the account's own privacy settings.

| Level | OpenRouter routing | Vercel AI Gateway routing | Requesty routing |
| --- | --- | --- | --- |
| `standard` | Adds no provider routing fields. | Adds no `providerOptions`. | Adds no privacy routing fields. |
| `no_training` | Sets `provider.data_collection` to `"deny"`, which excludes providers that may store data. | Sets `providerOptions.gateway.disallowPromptTraining` to `true`. | Rejected with `invalid_request` before schema prep, key lookup, or request. |
| `zdr` | Sets `provider.zdr` to `true`. | Sets `providerOptions.gateway.zeroDataRetention` to `true`. | Rejected with `invalid_request` before schema prep, key lookup, or request. |

With `zdr`, OpenRouter also treats Safety Retention endpoints as eligible
unless the account's privacy settings are "ZDR only". Those endpoints may
retain prompts and responses to prevent abuse, never for training. Camlock
never weakens the account's settings.

For batch completions, `zdr` is rejected before key lookup or request and
`no_training` sends no routing object; see [Batch completions](#batch-completions). On
OpenRouter, structured completions include `require_parameters: true` in the same
`provider` object. Key checks carry no task routing fields. On OpenRouter, an HTTP 404 with
`error.metadata.failed_routing_step` equal to `"Filter by Data Policy"` raises
`privacy_unavailable`; the same body inside a 200 envelope whose embedded
`error.code` is 404 does too. Every other response keeps its usual mapping,
including 404s with a different or non-string step. (Vercel AI Gateway maps HTTP
400 with `error.type` equal to `"no_zdr_providers_available"`; see
[Vercel AI Gateway](#vercel-ai-gateway).) The account's privacy settings can cause this failure
at any task level, including `standard`.

## Completion

Camlock sends one synchronous, non-streaming completion request with the task's
model and the host's messages. `Completion.model` is the model reported by
the provider. The host decides which prompts and schemas can be sent to the
configured provider and the serving model provider.

A request can set a reasoning effort of `none`, `minimal`, `low`, `medium`,
`high`, `xhigh`, or `max`. OpenRouter and Vercel AI Gateway send it as
`reasoning.effort`. Requesty sends it as top-level `reasoning_effort`, mapping
`minimal` to `"min"` and the other six levels verbatim. Models
differ in the levels they accept: OpenRouter maps some missing levels to the
nearest supported one, and some models reject them. Any
other value fails with `invalid_request` before Camlock sends the request.

A request can also cap its output with a positive integer, which Camlock sends
as `max_tokens`. The cap covers reasoning and visible output together. A
completion that reaches it fails with `incomplete_response`. Any other cap
value fails with `invalid_request` before Camlock sends the request.

`Completion.usage` reports the provider's `prompt_tokens`, `completion_tokens`,
`completion_tokens_details.reasoning_tokens`, and `cost` in US dollars. A
missing, negative, or wrongly typed field is reported as absent, and a response
without a usage object has no usage. The usage shape never fails a completion.

For structured output the host supplies a compatible object JSON Schema.
Camlock checks it before sending it with `strict: true` and requests routing
that supports the parameters. Camlock parses completed JSON and validates it
locally against the same schema. Duplicate object keys at any depth raise
`invalid_structured_output`. Use Draft 2020-12 throughout the schema and its
referenced resources. An explicit dialect declaration is optional.
References resolve within the submitted schema or the bundled Draft 2020-12
resources.
Numeric constraints use the exact decimal values in the JSON. Swift prices use
`Foundation.Decimal` and round half-up beyond 38 significant digits. `Completion.parsed`
uses native Python JSON types, including `float` for decimals, and
`Completion.text` retains the original text. Schemas with regular expressions
have a separate three-second local validation deadline. The default OpenAI
family requires closed objects and all properties marked as required at every
object level. The host owns those constraints.

`pattern` and `patternProperties` use each implementation's regex dialect, so
one schema and output can validate differently. Python uses `re`: `\d`, `\w`,
`\s` and `\b` are Unicode-aware, `$` also matches before a final newline,
`.` matches everything but `\n`, inline flags such as `(?i)` are accepted and
`\p{...}` is an `invalid_schema`. Swift uses ECMA-262: `\d`, `\w` and `\b`
are ASCII-only, `\s` omits U+001C to U+001F, `$` matches only at the end, `.`
excludes every line terminator, `\p{...}` is accepted and inline flags or
`(?P<...>)` groups are an `invalid_schema`. Rust uses the `regex` crate: `\d`,
`\w`, `\s` and `\b` are Unicode-aware, `.` excludes `\n`, `$` matches only at
the end, `(?i)`, `(?P<name>...)` and `\p{...}` are accepted, and lookaround
assertions or backreferences are an `invalid_schema`. Schemas shared between implementations
should use explicit classes such as `[0-9]`, no flags and no property escapes.

A future ringleader adapter can make its existing enrichment, harvest, and
label schemas strict-compatible by closing each object, including the objects
inside label arrays. Circus can then use Camlock through ringleader, with its
own setup UI calling the programmatic API.

## Batch completions

`submit_batch` sends a nonempty list of `BatchRequest` items to
`POST /api/v1/batches` for asynchronous completion processing. Each item has a
unique nonblank `id` (sent as `custom_id`), its own messages, and optional
`reasoning_effort` and `max_output_tokens` that fall back to the call-level
values. The request payload carries `endpoint` (`/v1/chat/completions`),
`model`, and `requests` in that order, with `requests` serialized as the final
JSON key. Each item body mirrors a synchronous completion: `model`,
`messages`, `stream: false`, and the optional reasoning, token cap, and
`response_format` fields. Batch tasks may use a model size or a pinned model
ID. OpenRouter documents that batch endpoints do not train on data and its
batch `provider` object does not accept privacy fields (`data_collection` or
`zdr`), so `standard` and `no_training` tasks send no routing object. A `zdr`
task raises `privacy_unavailable` before any key lookup or network request,
because no batch routing can enforce it. Batch submissions cannot send
`provider.require_parameters`, so strict schema enforcement happens locally
when results are read rather than during generation. An HTTP 413 response
raises `invalid_request` (the batch payload was too large); a 404 with
`error.metadata.failed_routing_step` equal to `"Filter by Data Policy"` raises
`privacy_unavailable` as for other requests. A duplicate or blank item ID, an
empty or non-sequence `requests` argument, an item that is not a
`BatchRequest`, invalid item messages or options, and an invalid schema all
fail before any key lookup or network request. `submit_batch` has no
idempotency key: a `timeout`, `network_error`, or 5xx response is ambiguous
because the batch may have been created, so hosts must not retry blindly. A
brief window after a successful submission can answer `batch_status` with
`batch_not_found` while the batch registers.

`batch_status` sends `GET /api/v1/batches/{batch_id}` and `cancel_batch` sends
`POST /api/v1/batches/{batch_id}/cancel`; both return a `BatchJob`.
`delete_batch` sends `DELETE /api/v1/batches/{batch_id}` and returns nothing.
OpenRouter retains batch artifacts for 30 days; `delete_batch` removes the
OpenRouter-held artifacts early and requests upstream deletion where the
serving provider supports it. The batch ID must be a nonblank string without
`/` and neither `.` nor `..`; anything else raises `invalid_request` before
any network request.

A `BatchJob` reports the provider, job ID, `BatchStatus`, and lenient optional
fields: `model`, `counts` (only when `request_counts` holds nonnegative
integers `total`, `completed`, and `failed`), `created_at`, `expires_at`,
`finalized_at` (nonnegative integers), and `usage` (same rules as
completions). OpenRouter's statuses map as `validating` to `pending`,
`in_progress` and `finalizing` to `in_progress`, `cancelling` to
`cancelling`, and `completed`, `failed`, `expired`, `cancelled` to the same
names. `BatchStatus.is_terminal` is true for `completed`, `failed`,
`expired`, and `cancelled`. A missing or blank job ID or an unknown status
raises `invalid_response`. A `failed` batch arrives as HTTP 200 with a
non-null `error` object: the envelope is accepted when `id` is a string and
`status` is `"failed"`, because that error describes the batch itself. A 200
envelope with an `error` and any other status, or with a missing `id` or
`status`, keeps the embedded-error mapping. An inline `results` member is
ignored; results come only from the results endpoint. A 404 raises
`batch_not_found` on all three job endpoints, while a 410 raises
`batch_expired` on `batch_status` only; on `cancel_batch` and `delete_batch` a
410 keeps the generic status mapping. A 409 on `cancel_batch` raises
`invalid_request` and means the batch already finished, is still validating,
or the serving provider does not support cancellation. A 409 on
`delete_batch` raises `batch_not_ready` and means the batch is still running,
or it is a finished BYOK batch whose key is disabled or deleted. A delete
response without a nonblank string `id` raises `invalid_response`.

Once a batch completes, OpenRouter includes the full inline `results` array
on `GET /api/v1/batches/{batch_id}`. For a large batch that array can exceed
the 16 MiB body cap, so the status call itself fails as `invalid_response`.
Camlock always ignores the inline array and reads results only from the
results endpoint. Hosts with large batches should skip `batch_status` once
they no longer need the counts and poll `batch_results` directly, waiting
past `batch_not_ready`, in bounded pages.

`batch_results` sends `GET /api/v1/batches/{batch_id}/results` with optional
`cursor` and `limit` query parameters. `limit` is an integer from 1 to 1000
and `cursor` a nonblank string; anything else raises `invalid_request` before
any network request. A 404 raises `batch_not_found`, a 409 `batch_not_ready`
(the batch has not finished), a 410 `batch_expired`, and a 413
`invalid_response` (a single result row exceeded OpenRouter's 4 MiB row-byte
budget, which is not fixable by lowering `limit`). Right after completion,
results can briefly return `batch_not_ready` while they settle; a terminal
batch with no output artifact returns an empty first page (`data` empty,
`has_more` false), and the host should check `batch_status` once to
distinguish failure, expiry, or cancellation. The response envelope must hold
a `data` list, a boolean `has_more`, and a `next_cursor` that is absent or a
nonblank string and present whenever `has_more` is true. When `len(data)`
exceeds the requested `limit` the page raises `invalid_response`. Every
`custom_id` in the page is validated for presence and uniqueness before any
item is parsed or schema validation runs, so a malformed late item never
triggers validation work for earlier ones. Any other envelope violation
raises `invalid_response` for the whole page.

Item outcomes are isolated: one bad item never fails the page. Each
`BatchResult` carries the item's `custom_id` plus either a completion or an
error (`ErrorCode`), with the item's `status_code` when one was reported. An
item with both or neither of `response` and `error`, a malformed `response`,
or a successful response that fails completion parsing becomes an item error
(`invalid_response` or the parsing code, such as `incomplete_response`,
`content_filtered`, `invalid_structured_output`, or `timeout`). An item
`error` object maps in this order: a top-level `error_type` string found in
the provider error table, then `metadata.error_type`, then a numeric `code`
matching a known HTTP status, then `type` equal to `"invalid_request_error"`,
with `provider_error` as the fallback; a non-dict `error` yields
`invalid_response`. A non-2xx item response maps through the usual status and
provider error rules. A 2xx response whose body is not an object yields
`invalid_response`; one with an embedded `error` yields the embedded error's
code. With a schema, a valid item populates `Completion.parsed`. Only
`validation_unavailable` and exhaustion of the page's validation time budget
fail the whole page; instance-dependent `invalid_schema` (such as deeply
nested output against a recursive schema) is isolated onto the single item,
as are all other per-item outcomes. Schema validation runs when the results
are read, not when the batch is submitted, so reading without the schema used
at submit time returns text without parsed output. The `timeout` bounds the
page's regex validation budget in addition to the HTTP request. In the Python
package, regex-validated pages reuse one warmed validation subprocess instead of
spawning one per item; the Swift package validates each item on a short-lived
in-process thread.

## Decisions

Camlock sends text state and one or more named binary questions to
`POST /api/alpha/decisions`. The selected credential is resolved the same way as
for a completion. Register a concrete Decisions model ID in the task's
provider-to-model map. [OpenRouter Decisions API](https://openrouter.ai/docs/guides/features/decisions)

The question keys contain 1 to 64 ASCII letters, digits, underscores, or
hyphens. Each value is a nonblank instruction string. Camlock sends those
questions as `noul` and returns `Decision.answers` as a read-only mapping from
the original keys to probabilities of true in the inclusive range [0, 1].
Camlock raises `content_filtered` for a refusal and `invalid_response` for
missing, unexpected, or malformed answers. `Decision.model` is the model
reported by OpenRouter.

`Decision.usage` maps `input_tokens` and `output_tokens` to Camlock's
`prompt_tokens` and `completion_tokens`, and reports OpenRouter's `cost`.
Usage fields follow the same rules as completions. The default timeout is 10
seconds for each of the connect, read, write, and connection pool operations.

### Choice

`choose` sends one question named `choice` of type `choice` to the same endpoint,
with the caller's `instructions` and `criteria`, a mapping from each option to
its description. The instructions are a nonblank string. There must be at least
two options, each name and description a nonblank string. Names have no other
pattern and Camlock sets no upper count.

The response `answers` must hold exactly the key `choice`. A `refusal` raises
`content_filtered`. Otherwise the answer must have type `choice`, a `choice`
that is one of the options, and `probabilities` with exactly the options as keys,
each a number in [0, 1] and not a boolean. A response without `probabilities`
raises `invalid_response`, although OpenRouter's schema marks the field optional:
every Decisions model tested returns it, and a missing distribution fails closed
as a missing binary answer does. Camlock returns the provider's `choice` as
`Choice.winner` without recomputing it and `Choice.probabilities` as a read-only
mapping in the caller's option order. Provider `confidence` is ignored. Usage
and the 10 second default timeout follow the decision rules above.

## Embeddings

`embed` sends a nonempty list of nonempty strings to `POST /api/v1/embeddings`
with `encoding_format` set to `base64`, plus `dimensions` and `input_type` only
when given. `dimensions` is an integer from 1 to 65536. `input_type` is a
nonblank string forwarded as given; a provider that does not support it ignores
it silently. Camlock sets no cap on the item count. Register a concrete
embedding model ID; a size raises `invalid_task`.

The response `data` must hold exactly one object per text. `index` is optional:
without it on every item, list order applies; with it on every item, each is an
integer, not a boolean, the indices are exactly `0` to `n-1`, and vectors are
ordered by it. A mix is `invalid_response`. Each `embedding` is a base64 string
or a list of numbers. Camlock decodes base64 strictly: the decoded length must
be a positive multiple of 4 and holds little-endian float32 values. Every value
must be finite. All vectors share one nonzero length, equal to `dimensions` when
given. Any violation raises `invalid_response`. Camlock returns vectors as tuples
of Python floats, about 32 bytes each in memory, with `Embeddings.dimensions`
set to the vector length and the model reported by the provider.

Usage maps `prompt_tokens` and `cost`; completion and reasoning tokens are
absent. The default timeout is 60 seconds for each of the connect, read, write,
and connection pool operations.

Vectors from different models, or from one model at different dimensions, are
not comparable. Hosts store the task's model ID and `dimensions` with an index
and re-embed every entry when either changes. The returned model name can differ
in form from the requested ID.

The 16 MiB body limit holds about three million numbers when the provider
honours base64 but only about 700,000 when it returns JSON floats, as Mistral
does, so size batches to the smaller figure. An oversized response fails as
`invalid_response` after the provider has billed it.

## Reranking

`rerank` sends a nonblank `query` and a nonempty list of nonempty strings as
`documents` to `POST /api/v1/rerank`, plus `top_n` only when given. `top_n` is a
positive integer, not a boolean; Camlock sends `min(top_n, len(documents))`, so
a larger value never reaches the wire. Register a concrete reranking model ID; a
size raises `invalid_task`.

The response `results` must be a nonempty list of at most `min(top_n,
len(documents))` objects, or `len(documents)` without `top_n`. Each has an
integer `index`, not a boolean, within the documents and unique across results,
and a finite `relevance_score`. The echoed `document` is ignored. Any violation
raises `invalid_response`. Camlock returns `RankedDocument` items sorted by
`relevance_score`, highest first, keeping the provider's order for ties, with the
model reported by the provider (on Vercel AI Gateway, the requested model ID when
`model` is omitted or `null`).

The score range is model-specific and not checked, and scores are only
comparable within one model. A document missing from `results` was not
returned, not scored lowest. The response echoes every returned document, so the
documents together count toward the 16 MiB body limit.

Usage maps `total_tokens` to prompt tokens and `cost`; completion and reasoning
tokens are absent and `search_units` is ignored. The default timeout is 30
seconds for each of the connect, read, write, and connection pool operations.

## Extractions

Camlock does not wrap the alpha `POST /api/alpha/extractions` route. Its field
types and options differ per model, and `complete(schema=...)` already covers
text-to-structured-data. Revisit it when a host has a recurring PDF or image
workflow.

## Model catalog

`model_info` and `list_models` read the configured provider's public model
catalog. The endpoints and rules below describe OpenRouter; see
[Vercel AI Gateway](#vercel-ai-gateway) for Vercel's catalog and
[Requesty](#requesty) for Requesty's catalog. They take
a provider instead of settings, send no `Authorization` header, never read a
key, and work before setup. A call makes two requests (fewer in the cases below), and its timeout (10
seconds for `model_info`, 30 for `list_models`) applies to each request
separately, for each of the connect, read, write, and connection pool
operations.

`model_info` resolves the registered task's model, sizes included, and sends
`GET /api/v1/model/{model}` with the model ID percent-encoded except for `/`,
`:`, and `~`. A model ID with an empty, `.`, or `..` path segment raises
`invalid_task` before any request, and one that cannot form a URL raises
`invalid_request`. A 404 raises `invalid_task` with status 404, because the
task names a model the catalog does not have, and Camlock skips the second
request. The response `data` must be an object with a nonblank string `id`, or
the call raises `invalid_response`. `ModelInfo.model` is that reported ID.
OpenRouter answers a variant such as `:online` or `:nitro` with its base model,
so a variant lookup describes the base model: its pricing and capabilities
exclude variant surcharges such as `:online` web search.

`list_models` takes a request kind, as a `RequestKind` or its string value, and
sends `GET /api/v1/models` with the kind's `output_modalities`:

| Kind | Methods | `output_modalities` | Required endpoint |
| --- | --- | --- | --- |
| `completion` | `complete` | `text` | `/api/v1/chat/completions` |
| `decision` | `decide`, `choose` | `decisions` | `/api/alpha/decisions` |
| `embedding` | `embed` | `embeddings` | `/api/v1/embeddings` |
| `rerank` | `rerank` | `rerank` | `/api/v1/rerank` |

The response `data` must be a list, or the call raises `invalid_response`.
Camlock keeps the entries whose `endpoints` list contains the kind's endpoint,
in OpenRouter's order. It skips an entry that is not an object, lacks a
nonblank string `id`, or lacks an `endpoints` list.

| Field | Meaning |
| --- | --- |
| `provider` | Provider whose catalog describes the model. |
| `model` | Model ID as the catalog reports it. |
| `name` | Display name, a nonblank string. |
| `context_length` | Context window in tokens, a positive integer. |
| `pricing` | Model-level prices, described below. |
| `request_kinds` | Kinds whose endpoint appears among the string items of `endpoints`. Other endpoints are ignored. |
| `structured_output` | `supported_parameters` is a list containing `structured_outputs`. |
| `zdr_available` | The model has a strict zero-data-retention endpoint, described below. |

`pricing` holds `prompt` and `completion` in US dollars per input and output
token, `request` per request, and `input_cache_read` and `input_cache_write`
per cached input token read and written. Camlock reads each from a string that
fully matches `[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?` in ASCII, as an exact
decimal whose adjusted exponent lies between -30 and 30. Any other value is
absent, including JSON numbers, signs, padding, `NaN`, `Infinity`, and the
router sentinel `-1`. Tiered `overrides` and other price keys are not reported.

Metadata fields are lenient: a missing or malformed name, context length,
price, endpoint list, or parameter list is reported as absent, empty, or false.
The body itself is not: duplicate object keys, `NaN`, or a number outside the
float range anywhere in a response raises `invalid_response`.

Both calls also send `GET /api/v1/endpoints/zdr`, OpenRouter's public list of
zero-data-retention endpoints. Each `model_info` call downloads the whole list,
about 1 MB, and each `list_models` call downloads it once. Its `data` must be a
list, or the call raises `invalid_response`. Camlock skips entries without a
string `model_id` and counts only those with `safety_retention` exactly
`false`, so a model whose listed endpoints all have Safety Retention reports
`zdr_available` false. `zdr_available` is true only when the requested ID
appears exactly as a `model_id` and the catalog reported that same ID, so
variants, case variants, and aliases the list does not name report false. Both
rules err toward false, because a host uses the flag to keep sensitive text
away from endpoints that might retain it. The list previews routing; it is not a guarantee, and a `zdr` task can still raise
`privacy_unavailable`. A failed ZDR request fails the call with its own error;
a 404 there is `provider_error`.

`list_models` takes `privacy` as a `Privacy` or its string value: `standard`
returns every matching model and `zdr` only those with `zdr_available`.
`no_training` raises `invalid_request` before any request, because no public
data confirms which endpoints do not train. `model_info` uses the task's own
privacy. On OpenRouter, in a ZDR-scoped call (`list_models` with `zdr` or `model_info`
for a `zdr` task), `structured_output` also requires a counted ZDR endpoint whose own
`supported_parameters` lists `structured_outputs`. Prices stay model-level; a
ZDR endpoint can cost more than the model's listed price.

Without a key, a response that would map to `key_rejected`, `forbidden`, or
`credits_required` raises `provider_error` with the status kept. Other
responses map as for any request. `model_info` checks the provider (a
non-`Provider` raises `invalid_request`), the task name and registration, the
timeout, and then the model ID's path segments. `list_models` checks the
provider, the kind, the privacy, and the timeout, each raising
`invalid_request`. An enum other than the expected one is rejected even when
its value matches.

## Request failures

Failures expose a stable error code and, when available, the HTTP status.
Duplicate object keys at any depth in a successful provider response cause
`invalid_response`. If an HTTP error body has duplicate keys, Camlock derives
the error code from the HTTP status. Swift strings cannot hold an unpaired
UTF-16 surrogate, so the Swift package reads each unpaired `\uD800`–`\uDFFF`
escape in any JSON it parses as U+FFFD, and keys that differ only in such
escapes are duplicates there. The TypeScript package decodes response bytes
as UTF-8 only (an optional BOM is stripped); Swift, Python, and Rust also accept
UTF-16 and UTF-32 bodies, and Rust rejects unpaired `\uD800`–`\uDFFF` escapes.
If the body times out or the connection drops after the status arrives, an HTTP
error status maps as usual and a 2xx status keeps the failure's code, such as
`timeout` or `network_error`, with that status.
An HTTP error response with a `Retry-After` header holding a non-negative number
of seconds also exposes that delay. Camlock ignores the HTTP-date form.
Errors omit credentials, request text, and raw provider responses.
See [`privacy_unavailable` under Privacy](#privacy) for the data-policy error.
Key checks, key status, catalog lookups, completions, decisions, choices,
embeddings, rankings, batch jobs, and batch result pages accept response bodies
up to 16 MiB with identity encoding.

## TypeScript

The TypeScript package runs the shared fixtures. The `integral_float_max_output_tokens` case
is allowlisted because JavaScript represents integral floats and integers with the same
number value. Its `pattern` dialect is the same ECMA-262 subset as Swift's, and prices stay
exact decimal strings.

Structured output validates JSON numbers exactly. Completion text keeps the original numeric
literals. Parsed values use finite JavaScript numbers and follow their precision limits.
Schema validation applies a finite work budget to each completion and the page timeout to
batch results when a schema is supplied.

Browser Fetch controls the `Accept-Encoding` request header. A successful response with a
visible non-identity `Content-Encoding` raises `invalid_response`. Camlock reads
`Retry-After` when the response exposes it. The `timeout` applies separately to response
headers and each body read.

## Rust

The Rust package runs the shared fixtures (`fixture_coverage.rs`). The eight statically
unrepresentable `request_options` cases (`unknown_reasoning_effort`,
`uppercase_reasoning_effort`, `non_string_reasoning_effort`, `negative_max_output_tokens`,
`fractional_max_output_tokens`, `integral_float_max_output_tokens`,
`boolean_max_output_tokens`, `string_max_output_tokens`) are allowlisted because
`ReasoningEffort` is a closed enum and `max_output_tokens` is `Option<u64>`.

`pattern` and `patternProperties` use Rust's `regex` crate (linear-time, ReDoS-proof): `\d`,
`\w`, `\s`, and `\b` are Unicode-aware, `.` matches everything except `\n`, `$` matches at
end-of-text only, inline flags (`(?i)`), named captures (`(?P<name>...)`), and `\p{...}` are
accepted, and lookaround assertions or backreferences are rejected as `invalid_schema`.
Structured output validates exact JSON decimals, `Completion.text` preserves original numeric
literals, `Completion.parsed` stores finite `serde_json::Value` numbers (numbers outside the
finite `f64` range fail `Completion.parsed` conversion with `invalid_structured_output`), and
`ModelPricing` fields are validated exact decimal `Option<String>` values. Response and
structured-output JSON parsing rejects unpaired `\uD800`–`\uDFFF` escapes and decodes
UTF-8, UTF-16, and UTF-32 bodies with BOM detection.

## Vercel AI Gateway

Vercel AI Gateway uses `provider: "vercel"`, environment variable
`AI_GATEWAY_API_KEY`, key page `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys`,
and base URL `https://ai-gateway.vercel.sh/v1`.

Supported operations are `test_connection` (`GET /v1/credits`), `key_status`
(`GET /v1/credits` returning `AccountCreditsStatus`), `complete`
(`POST /v1/chat/completions`, omitting OpenRouter's `provider` object and
`require_parameters` on structured completions), `embed` (`POST /v1/embeddings`),
`rerank` (`POST /v1/rerank`, sending `return_documents: false` and falling back to
the requested model ID when `model` is omitted or `null`), `model_info`, and
`list_models` (public `GET /v1/models` with no `Authorization` header).

Unsupported operations (`decide`, `choose`, `submit_batch`, `batch_status`,
`batch_results`, `cancel_batch`, `delete_batch`) reject with `invalid_request`
after settings validation and before task lookup, key lookup, store access,
schema preparation, or network access.

On `GET /v1/models`, `model_info` matches `id` exactly (missing in a 200 list
raises `invalid_task` with status absent; HTTP 404 raises `provider_error` with
status 404). `context_length` reads `context_window`, pricing reads `input`,
`output`, `input_cache_read`, and `input_cache_write` (with `request` absent),
`type` maps `language` to `completion`, `embedding` to `embedding`, and
`reranking` to `rerank`, `structured_output` ignores task privacy (including `zdr`)
and is true when `tags` includes `"structured-output"` or `supported_parameters`
includes `"structured_outputs"`, and `zdr_available` is always `false`. `list_models` with `privacy: "zdr"`
returns an empty list without sending a network request; `privacy: "no_training"`
raises `invalid_request` before any network request.

HTTP error mapping maps 400 with `error.type == "no_zdr_providers_available"` to
`privacy_unavailable`; other 400, 413, and 422 to `invalid_request`; 401 to
`key_rejected`; 402 to `credits_required`; 403 to `forbidden`; 404 to
`provider_error`; 408 and 504 to `timeout`; 429 to `rate_limited`; and 5xx to
`provider_error`. Inside a 2xx envelope, an integer `error.code` is remapped
through that same status table (including `413` to `invalid_request`), keeping
the 2xx HTTP status; any other embedded error maps to `provider_error`.
Unauthenticated catalog calls remap `key_rejected`,
`forbidden`, and `credits_required` to `provider_error` with status kept.
[Vercel fixtures](fixtures/vercel.json)

## Requesty

Requesty uses `provider: "requesty"`, environment variable `REQUESTY_API_KEY`,
key page `https://app.requesty.ai/api-keys`, and base URL
`https://router.requesty.ai/v1`.

Supported operations are `test_connection` (`GET /v1/models` with a 10-second
timeout, succeeding only when `data` is a JSON list and remapping HTTP 403 to
`key_rejected` while preserving `status_code` and `retry_after` during key
verification in `test_connection` and `configure` only), `complete` (`POST /v1/chat/completions`, sending
`response_format` strict `json_schema`, `max_tokens`, reading `usage.cost` in
USD, and sending top-level `reasoning_effort` with `minimal` mapped to `"min"`
and the other six levels verbatim while omitting nested `reasoning`), `embed`
(`POST /v1/embeddings` with `encoding_format: "base64"`, optional `dimensions`
and `input_type`), `model_info`, and `list_models` (public keyless
`GET /v1/models` with 10-second and 30-second timeouts and no `Authorization`
header).

Unsupported operations (`key_status`, `rerank`, `decide`, `choose`,
`submit_batch`, `batch_status`, `batch_results`, `cancel_batch`,
`delete_batch`) reject with `invalid_request` after settings validation and
before task lookup, key lookup, store access, schema preparation, or network
access.

On `complete` and `embed`, only `privacy: "standard"` is supported. Tasks with
`no_training` or `zdr` raise `invalid_request` right after task and model
resolution and before schema preparation, key lookup, store access, or network
access.

On `GET /v1/models`, `model_info` ignores task privacy and matches `id`
exactly (missing in a 200 list raises `invalid_task` with status absent; HTTP
404 raises `provider_error` with status 404). `api` maps `"chat"` to
`completion` and `"embedding"` to `embedding` (other values are ignored), and
`context_length` reads positive integer `context_window`. `pricing` is an array
of tier objects; Camlock selects the first object whose
`prompt_tokens_threshold` is strictly integer `0` (not a boolean, float,
string, or `-0`) and maps `input_price` to `prompt`, `output_price` to
`completion`, `cached_price` to `input_cache_read`, and `caching_price` to
`input_cache_write`, with `request` absent. Each Requesty tier price accepts
either a strict ASCII decimal string (matching the OpenRouter price rule) or a
finite nonnegative JSON number (rejecting leading `-` including `-0` and
`-0.0`, booleans, and adjusted exponents outside `-30..=30`, including `0e31`
and `0e-31`); non-finite numbers such as `1e309` anywhere in the response raise
`invalid_response`. `structured_output` is true only when
`supports_structured_output` is exact boolean `true` or `supported_parameters`
includes `"structured_outputs"`, and `zdr_available` is always `false`.
`list_models` with `privacy: "zdr"` returns an empty list without sending a
network request; `privacy: "no_training"` raises `invalid_request` before any
network request.

HTTP error mapping maps 400, 413, and 422 to `invalid_request`; 401 to
`key_rejected`; 402 to `credits_required`; 403 to `forbidden` (remapped to
`key_rejected` only during key verification in `test_connection` and
`configure`); 404 to `provider_error`; 408 and
504 to `timeout`; 429 to `rate_limited`; and 5xx to `provider_error`, with
numeric `Retry-After` seconds preserved on all non-2xx responses.
Unauthenticated catalog calls remap `key_rejected`, `forbidden`, and
`credits_required` to `provider_error` with status kept.
[Requesty fixtures](fixtures/requesty.json)

## Conformance fixtures

[Contract fixtures](fixtures/contracts.json) contain supported settings,
invalid settings with expected error codes, representative model policies, and
valid and invalid task privacy values under `task_privacy`.
The pinned model ID in the fixtures is synthetic.
The OpenRouter fixtures pair synthetic provider responses with expected
results, errors, or retry delays. They cover key budgets and key errors under
`key_status_responses`, completion request options, privacy routing errors,
usage objects, binary decision answers, choice answers, embedding responses,
rerank responses, model lookups under `model_info_responses`, model lists
under `model_list_responses`, and batch jobs under `batch_submit_responses`,
`batch_status_responses`, `batch_results_responses`, `batch_cancel_responses`,
and `batch_delete_responses`. The [Vercel fixtures](fixtures/vercel.json) and
[Requesty fixtures](fixtures/requesty.json) follow the same shape for those
providers' supported operations and add `unsupported_operations`.
A case may carry `arguments`, keyword arguments merged over the test's defaults,
and either `error` (with an optional `retry_after`) or `expected`, the result
fields without `provider`, including `usage` as a field mapping or `null`.
A catalog case instead carries `responses`, keyed by request (`model` or
`list`, and `zdr`), each with a `status`, optional `headers`, and a `body` or
`content`; a request missing from `responses` must not be sent, and requests
are matched by path, not by order. Its `arguments` give the task's `model` and
`privacy` for `model_info` or the `kind` and `privacy` for `list_models`, as
string values, and `status` beside `error` is the error's HTTP status or `null`.
`expected` is one model or, for `list_models`, a list of them, with prices as
decimal strings and `request_kinds` as a list of kind values. The
source test suite reads these fixtures. The installed-package check exercises
both artifacts independently. [OpenRouter fixtures](fixtures/openrouter.json)
