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
the current value of `OPENROUTER_API_KEY`. The latter selects a dedicated key
from the host application's credential store. The mapping contains only the
two selector fields. The host's other settings can surround it in the same
config file.

An explicit environment selection authorizes use of that variable. Interactive
setup must confirm the source before sending an ambient key. Every operation
uses the selected source. Local status reports whether the selected key is
present. A connection test sends `GET /api/v1/key` and succeeds only when
OpenRouter accepts a regular API key. Camlock reports `malformed_key` before
sending a credential with invalid characters. Dedicated key setup tests the
candidate before writing it to the host's store. The host saves the selected
settings.

## Model selection

Each task has a unique nonblank name and chooses one model policy. A size uses
Camlock's default for the selected provider. A provider-to-model map sends the
configured model ID verbatim. Camlock reserves the three size names for the
size policy. Use a concrete model ID when a task depends on model identity.
Sizes apply to completions only. Every other request kind needs a concrete model
ID and raises `invalid_task` for a size, before any key lookup or request.

| Size | OpenRouter default |
| --- | --- |
| `small` | `openai/gpt-5.6-luna` |
| `standard` | `openai/gpt-5.6-terra` |
| `large` | `openai/gpt-5.6-sol` |

## Completion

Camlock sends one synchronous, non-streaming completion request with the task's
model and the host's messages. `Completion.model` is the model reported by
OpenRouter. The host decides which prompts and schemas can be sent to OpenRouter
and the serving provider.

A request can set a reasoning effort of `none`, `minimal`, `low`, `medium`,
`high`, `xhigh`, or `max`. Camlock sends it as `reasoning.effort`. Models
differ in the levels they accept: OpenRouter maps some missing levels to the
nearest supported one, and some models reject them. Any
other value fails with `invalid_request` before Camlock sends the request.

A request can also cap its output with a positive integer, which Camlock sends
as `max_tokens`. The cap covers reasoning and visible output together. A
completion that reaches it fails with `incomplete_response`. Any other cap
value fails with `invalid_request` before Camlock sends the request.

`Completion.usage` reports OpenRouter's `prompt_tokens`, `completion_tokens`,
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
Numeric constraints use the exact decimal values in the JSON. `Completion.parsed`
uses native Python JSON types, including `float` for decimals, and
`Completion.text` retains the original text. Schemas with regular expressions
have a separate three-second local validation deadline. The default OpenAI
family requires closed objects and all properties marked as required at every
object level. The host owns those constraints.

A future ringleader adapter can make its existing enrichment, harvest, and
label schemas strict-compatible by closing each object, including the objects
inside label arrays. Circus can then use Camlock through ringleader, with its
own setup UI calling the programmatic API.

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
set to the vector length and the model reported by OpenRouter.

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
model reported by OpenRouter.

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

## Request failures

Failures expose a stable error code and, when available, the HTTP status.
Duplicate object keys at any depth in a successful provider response cause
`invalid_response`. If an HTTP error body has duplicate keys, Camlock derives
the error code from the HTTP status.
An HTTP error response with a `Retry-After` header holding a non-negative number
of seconds also exposes that delay. Camlock ignores the HTTP-date form.
Errors omit credentials, request text, and raw provider responses.
Key checks, completions, decisions, choices, embeddings, and rankings accept
response bodies up to 16 MiB with identity encoding.

## Conformance fixtures

[Contract fixtures](fixtures/contracts.json) contain supported settings,
invalid settings with expected error codes, and representative model policies.
The pinned model ID in the fixtures is synthetic.
The OpenRouter fixtures pair synthetic provider responses with expected
results, errors, or retry delays. They cover completion request options,
usage objects, binary decision answers, choice answers, embedding responses,
and rerank responses.
A case may carry `arguments`, keyword arguments merged over the test's defaults,
and either `error` (with an optional `retry_after`) or `expected`, the result
fields without `provider`, including `usage` as a field mapping or `null`. The
source test suite reads these fixtures. The installed-package check exercises
both artifacts independently. [OpenRouter fixtures](fixtures/openrouter.json)
