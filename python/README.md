# Camlock for Python

Camlock is a typed Python 3.11+ library for applications that use OpenRouter.

```sh
python -m pip install camlock
```

## Choose a connection

The host owns its config file. Save the connection selectors returned by
`Settings.to_mapping()` in the `[camlock]` section if your app uses TOML.

```toml
[camlock]
provider = "openrouter"
credential_source = "environment"
```

Saving `environment` opts into the current `OPENROUTER_API_KEY`. Camlock reads
its current value for each operation. To offer interactive setup, call
`configure_cli(client)` and persist its returned `Settings` when setup succeeds.
It shows where to get a regular OpenRouter key and asks for confirmation before
it sends an environment key. A canceled setup returns `None`.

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
prompt. `status()` is local. `test_connection()` checks key acceptance at
OpenRouter without running a completion.

```python
import tomllib

from camlock import Client, Message, ModelLevel, Settings, Task

with open("app.toml", "rb") as config:
    settings = Settings.from_mapping(tomllib.load(config)["camlock"])

client = Client([Task("summary", ModelLevel.SMALL)])
if client.status(settings).key_available:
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

Handle `CamlockError` by its stable `code` and optional HTTP `status_code`.
For example, `missing_key` calls for checking the selected source,
`malformed_key` calls for correcting its value, and `key_rejected` calls for
rotating the key. `store_unavailable` indicates a credential store that the app
cannot access. Exception messages omit keys, prompts, and raw provider responses.
Completion prompts and schemas are sent to OpenRouter and the serving provider.

See the [CLI example](https://github.com/nielsmadan/camlock/blob/main/python/examples/README.md) for an optional live walkthrough or
the [shared contract](https://github.com/nielsmadan/camlock/blob/main/spec/README.md) for the behavior verified offline.
