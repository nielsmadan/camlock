# Camlock command-line example

For an optional live walkthrough, install Camlock from the repository root
into your active Python environment and choose a path for the example app's
JSON config file. The parent directory must exist. You can start with a writable
JSON object with unique field names and other app settings, such as
`{"theme": "dark"}`. A missing file starts empty. Setup adds or replaces the
`ai_connection` value and preserves the other fields, even if the previous
connection value was incomplete. The completion steps use credits on the selected provider.
Run `timeout 300 just check-package` for the same flows with simulated HTTP
and storage.

```sh
python -m pip install ./python
python python/examples/cli.py --config ./example-app.json status
python python/examples/cli.py --config ./example-app.json configure
python python/examples/cli.py --config ./example-app.json test
python python/examples/cli.py --config ./example-app.json complete summary
python python/examples/cli.py --config ./example-app.json complete label
```

In `configure`, enter `openrouter`, `vercel`, or `requesty`. Setup shows where to create an API
key (`https://openrouter.ai/settings/keys`, `https://vercel.com/d?to=%2F%5Bteam%5D%2F%7E%2Fai%2Fapi-keys`, or `https://app.requesty.ai/api-keys`).
If the provider's environment variable (`OPENROUTER_API_KEY`, `AI_GATEWAY_API_KEY`, or `REQUESTY_API_KEY`) is available
in the process environment, answer `yes` when setup asks to use it. `configure` and `test` verify
the key with the selected provider
without running a completion. `status` reports the saved selection and local key
availability without a network request.

To save a dedicated key, install `python -m pip install './python[keyring]'`
and use a supported OS credential store. When offered the environment key, answer `no` to choose
another source. Confirm the dedicated key option and enter the key at the hidden
prompt. The example uses the same app-scoped credential store across invocations.
The `ai_connection` value contains the provider and credential source. If
an OS store is unavailable, use the environment option. If a verified key is
saved during a source switch and the settings file cannot be replaced, the
previous settings remain active and the saved key is available for a
subsequent setup.

To carry settings over from the earlier TOML walkthrough, copy its
`provider` and `credential_source` values into `ai_connection` in your JSON
file. The example uses the same app ID to reopen a saved dedicated key.
See the full example in the [Python guide](../README.md#choose-a-connection).

Both `complete` commands send synthetic prompts to the configured provider and the serving
model provider. `summary` uses a model selected by size. `label` uses a pinned model
and prints JSON validated against the example’s nested schema.

Applications can call `camlock.configure_cli(client)` in their own commands and
embed the result of `Settings.to_mapping()` at a path in their own config.
Their existing config reader and writer handle the file format. The `read`,
`read_secret`, and `write` keyword arguments let a host supply its own prompt
and output functions. The secret reader must hide input. The helper returns
`None` when a prompt is canceled or hidden input is unavailable. Interrupts
during verification or credential storage propagate to the caller. Validation
and credential storage failures raise `CamlockError`.
