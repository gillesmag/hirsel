# First day with Hirsel

## Install

Run the [installer](https://hirsel.ai/install.sh) with `curl -fsSL https://hirsel.ai/install.sh | sh`. Open a new terminal so your shell picks up its PATH change. Confirm that the CLI is on your PATH.

```sh
hirsel version
```

On Windows 11, follow the [Ubuntu WSL2 setup](FAQ.md#ubuntu-on-wsl2). WSL2 is pending a desktop smoke test. Use the first-day instructions that match the release you install.

## Run an application

```sh
hirsel new hello
cd hello
hirsel check
hirsel test
hirsel run
```

You should see `Hello, Hirsel!`. Edit `main.hirsel` and run the same checks to try a change.

## Add a library

From `hello`, add the JSON library and review the resulting authority.

```sh
hirsel add hirsel.ai/json@1
hirsel audit
hirsel test
```

The built-in route resolves this package through the preview registry. Commit both `hirsel.hcfg` and `hirsel.lock` with the change.

## Develop a Place

From the directory containing `hello`, create a second project. A Place keeps durable state and serves an interface over HTTP.

```sh
hirsel new notes --place && cd notes
hirsel dev
```

Open the loopback sign-in link that dev prints and add a note. Dev generates the
web SDK, rebuilds as you save edits and keeps the last working build serving if
an edit fails. Press Ctrl-C in the dev terminal to stop it.

## Deploy a Place

Follow [Deploy a Place](DEPLOY.md) to package the web assets and set the HTTPS route. Use a running host and set `HIRSEL_CONTEXT` to the context name or absolute pin file.

```sh
hirsel data check hirsel.hcfg --json
hirsel deploy . --context "$HIRSEL_CONTEXT" --plan --json > deploy-plan.json
hirsel op inspect @deploy-plan.json
hirsel op decide @deploy-plan.json --context "$HIRSEL_CONTEXT" --wait
```

Review the plan before approving it. Review each later held stage before deciding it.

Run `hirsel explain first-day` or `hirsel explain cookbook` to read either guide offline.

## Publish a library

Create a library with `hirsel new mylib --lib`, enter `mylib`, and set a scoped package name in `hirsel.hcfg`. For an enrolled scope, make your publisher or owner key available to the CLI.

```sh
hirsel test
hirsel publish
```

On the first publish to an unclaimed scope, follow the proof instructions if Hirsel asks you to verify control of the scope. See the [registry CLI reference](spec/cli.md#registry-publication-and-routing) for enrollment, recovery and signing details.
