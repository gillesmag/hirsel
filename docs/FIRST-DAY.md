# First day with Hirsel

## Install

These examples use `v0.4.4-pre` or later. Follow the [Linux install steps](../README.md#install), then open a new terminal and check the installed version.

```sh
hirsel version
```

On Windows 11, follow the [Ubuntu WSL2 setup](FAQ.md#ubuntu-on-wsl2). WSL2 is pending a desktop smoke test.

## Run an application

```sh
hirsel new hello
cd hello
hirsel check
hirsel test
hirsel run
```

You should see `Hello, Hirsel!`. Edit `main.hirsel` and run the same checks to try a change.

### Grant a capability to a test

If a test takes `out: Stdout`, change `grants: []` to `grants: [Stdout]` inside the existing `tests: Some(Tests(...))` in `hirsel.hcfg`. A named test can override those grants through [`tests.runs`](spec/hcfg.md#tests). Run `hirsel test` to confirm that the test starts and passes.

With `v0.4.6-pre`, `hirsel check` reports CAP-4 when a declared test suite or per-test override lacks a required grant. It checks the manifest, while `hirsel test` verifies that the test can start and run. In `v0.4.5-pre`, a successful `hirsel check` can still be followed by a missing-grant error at test startup.

## Add a library

From `hello`, add the decimal library and review the resulting authority.

```sh
hirsel add hirsel.ai/decimal@1.0.0
hirsel audit
hirsel test
```

The built-in route resolves this package through the preview registry. An exact version takes a release before the registry's automatic-selection wait has passed. Commit both `hirsel.hcfg` and `hirsel.lock` with the change.

### Add a test-only dependency

With `v0.4.6-pre`, put a binding used only by tests in [`tests.dependencies`](spec/hcfg.md#tests). Inside `Tests(...)` use `dependencies: Some([("alias", dependency_binding)])` with the same binding syntax as production dependencies. Only the files listed in `tests.sources` can use its alias, even when they share a module with production files. Commit [`hirsel.test.lock`](spec/packages.md#8-hirsellock) with that change. Production builds and published libraries use the production closure.

## Develop a Place

From the directory containing `hello`, create a second project. A Place keeps durable state and serves an interface over HTTP.

```sh
hirsel new notes --place && cd notes
hirsel dev
```

Open the loopback sign-in link that dev prints and add a note. Dev generates the
web SDK, rebuilds as you save edits and keeps the last working build serving if
an edit fails. If dev refuses a schema edit or a query stops returning results,
see [Change a table or query](PLACES.md#change-a-table-or-query). Press Ctrl-C in
the dev terminal to stop it.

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

Before publishing to an unclaimed scope, enroll it explicitly with `hirsel registry enroll SCOPE --generate-owner --generate-recovery`, or supply existing public owner keys with `--owner`. Follow the proof instructions if Hirsel asks you to verify control of the scope. See the [registry CLI reference](spec/cli.md#registry-publication-and-routing) for enrollment, recovery and signing details.
