# First day with Hirsel

## Install

Run the [installer](https://hirsel.ai/install.sh) with `curl -fsSL https://hirsel.ai/install.sh | sh`. Open a new terminal so your shell picks up its PATH change. Confirm that the CLI is on your PATH.

```sh
hirsel version
```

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
hirsel new notes --place
cd notes
hirsel check
hirsel test
hirsel sdk ts . --output web/dist/sdk/main
hirsel dev -- --origin '{origin}'
```

Open the loopback address that dev prints. Keep dev running and generate a token in another terminal in `notes`.

```sh
hirsel dev token
```

Paste the token into the page and add a note. Dev rebuilds as you save edits and keeps the last working build serving if an edit fails. Press Ctrl-C in the dev terminal to stop it.

## Deploy a Place

Use a [running host](spec/launch.md#starting-the-host) and a [pinned operator context](spec/cli.md#operator-reads). In `notes`, edit `group.hcfg` to set the group's tenant, listener, store and working directory for that host. Copy `web/`, including the generated SDK, into the group's working directory on the host. Keep the starter issuer private and set the allowed browser origin in the group's `args` to the URL users will open. Set `HIRSEL_CONTEXT` to the context name or absolute pin file.

```sh
hirsel config export group.hcfg --json
hirsel deploy . --spec group.hcfg --create --context "$HIRSEL_CONTEXT" --plan --json > deploy-plan.json
hirsel op inspect @deploy-plan.json
hirsel op decide @deploy-plan.json --context "$HIRSEL_CONTEXT" --wait
```

Approve only after checking the plan. Review any later held stage before deciding it. When updating an existing group, leave out `--create`.

## Publish a library

Create a library with `hirsel new mylib --lib`, enter `mylib`, and set a scoped package name in `hirsel.hcfg`. For an enrolled scope, make your publisher or owner key available to the CLI.

```sh
hirsel test
hirsel publish
```

On the first publish to an unclaimed scope, follow the proof instructions if Hirsel asks you to verify control of the scope. See the [registry CLI reference](spec/cli.md#registry-publication-and-routing) for enrollment, recovery and signing details.
