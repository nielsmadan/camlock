# Camlock for Python

Camlock is a typed Python 3.11+ library for applications that use OpenRouter.

```sh
python -m pip install camlock
```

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

Saving `environment` opts into the current `OPENROUTER_API_KEY`. Camlock reads
its current value for each operation. The interactive helper shows where to
get a regular key and asks for confirmation before sending an environment
key. A canceled setup returns `None`.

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

With the environment selection above and `OPENROUTER_API_KEY` set in the host
process, this example checks available credentials and sends one synthetic
prompt using the `settings` loaded above. `status()` is local.
`test_connection()` checks key acceptance at OpenRouter without running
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
such as `Task("label", {Provider.OPENROUTER: "openai/gpt-5.6-terra"})`.
`Completion.model` is the model ID returned by OpenRouter. For structured output,
pass an object JSON Schema to `complete(..., schema=schema)` and read the
validated object from `Completion.parsed`. With the default OpenAI model family,
list every property in `required` and set `additionalProperties` to `false`
for every object, including objects nested in arrays. Camlock forwards the
schema as supplied. The CLI example includes a nested schema.

Pass `reasoning_effort=ReasoningEffort.HIGH`, or its string value `"high"`, to
`complete()` to set how much the model reasons. The levels run from `none`
through `minimal`, `low`, `medium`, `high`, and `xhigh` to `max`.
Pass `max_output_tokens` to cap the tokens the model spends on reasoning and
the answer together. A completion that reaches the cap raises
`incomplete_response`. Any other `reasoning_effort` value, or a cap that is
not a positive integer, raises `invalid_request` before Camlock sends the
request.

`Completion.usage` holds the prompt, completion, and reasoning token counts and
the cost in US dollars as reported by OpenRouter. Each field is `None` when the
response omits it or reports an invalid value, and `usage` is `None` when the
response has no usage object.

Handle `CamlockError` by its stable `code` and optional HTTP `status_code`.
`retry_after` holds the seconds from a numeric `Retry-After` header on an HTTP
error response, such as a `rate_limited` one, and is `None` otherwise.
For example, `missing_key` calls for checking the selected source,
`malformed_key` calls for correcting its value, and `key_rejected` calls for
rotating the key. `store_unavailable` indicates a credential store that the app
cannot access. Exception messages omit keys, prompts, and raw provider responses.
Completion prompts and schemas are sent to OpenRouter and the serving provider.

`camlock.REJECTS_DUPLICATE_JSON_KEYS` is `True` in builds that reject duplicate
object keys at any depth in both the provider response envelope and the model's
structured JSON output. Applications can check this flag before making requests.

## Ask binary questions

Register a concrete OpenRouter Decisions model. Call `decide` with your
selected connection, the text to evaluate, and a mapping from question names
to instructions. [OpenRouter Decisions model catalog](https://openrouter.ai/api/v1/models?output_modalities=decisions)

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

See the [CLI example](https://github.com/nielsmadan/camlock/blob/main/python/examples/README.md) for an optional live walkthrough or
the [shared contract](https://github.com/nielsmadan/camlock/blob/main/spec/README.md) for the behavior verified offline.
