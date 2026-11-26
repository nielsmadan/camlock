# Camlock command-line example

For an optional live walkthrough, install Camlock from the repository root
into your active Python environment and choose a new path for the example’s
dedicated settings file. The parent directory must exist. The completion steps
use OpenRouter credits. Run `timeout 300 just check-package` for the same flows
with simulated HTTP and storage.

```sh
python -m pip install ./python
python python/examples/cli.py --config ./camlock-example.toml status
python python/examples/cli.py --config ./camlock-example.toml configure
python python/examples/cli.py --config ./camlock-example.toml test
python python/examples/cli.py --config ./camlock-example.toml complete summary
python python/examples/cli.py --config ./camlock-example.toml complete label
```

In `configure`, enter `openrouter`. Setup shows where to create a regular API
key. If `OPENROUTER_API_KEY` is available in the process environment, answer `yes`
when setup asks to use it. `configure` and `test` verify the key with OpenRouter
without running a completion. `status` reports the saved selection and local key
availability without a network request.

To save a dedicated key, install `python -m pip install './python[keyring]'`
and use a supported OS credential store. When offered the environment key, answer `no` to choose
another source. Confirm the dedicated key option and enter the key at the hidden
prompt. The example uses the same app-scoped credential store across invocations.
The TOML file contains only the provider and credential source. If an OS store
is unavailable, use the environment option. If a verified key is saved during a
source switch and the settings file cannot be replaced, the previous settings
remain active and the saved key is available for a subsequent setup.

Both `complete` commands send synthetic prompts to OpenRouter and the serving
provider. `summary` uses a model selected by size. `label` uses a pinned model
and prints JSON validated against the example’s nested schema.

Applications can call `camlock.configure_cli(client)` in their own commands and
save the returned `Settings` in their own configuration. The `read`,
`read_secret`, and `write` keyword arguments let a host supply its own prompt
and output functions. The secret reader must hide input. The helper returns
`None` when a prompt is canceled or hidden input is unavailable. Interrupts
during verification or credential storage propagate to the caller. Validation
and credential storage failures raise `CamlockError`.
