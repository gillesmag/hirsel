# Deploy a Place

Start with the notes project you ran locally. For a single-host deployment, run `sudo hirsel up` on a Linux systemd host with cgroup v2. For a multi-host deployment, select an enrolled host. Pin the operator context for the target host and configure an HTTPS hostname that routes to it. The host needs enough memory to assemble and run the Place. Use a toolchain and host release that support the same launch contract. See [Places](PLACES.md), [Starting the host](spec/launch.md#starting-the-host) and [Operator reads and pairing](spec/cli.md#operator-reads).

## Package the application and its web files

From the `notes` directory, check the project and generate bindings for this release.

```sh
hirsel test
hirsel sdk ts . -o web/dist/sdk/main
```

Replace the starter's `deploy` field in `hirsel.hcfg` with the following. Substitute the HTTPS hostname you configured for `notes.example.com`. The host admits `https://notes.example.com` as the browser Origin and stages `web/dist` under the Place's read-only `web` grant.

```text
deploy: Some(Deploy(
    serve: Some([Http(["notes.example.com"])]),
    memory_bytes: Some(3221225472),
    places: [],
    assets: Some([LocalAssets(from: "web/dist", to: "web/dist")]),
)),
```

For this exercise, keep `.dev-issuer.jwk` on your workstation. The Place needs the public verifier in `auth.hirsel`, and `web/dist` contains the browser files. Give a production application its own credential binding and issuer.

## Review and apply the plan

Set `HIRSEL_CONTEXT` to the name of the pinned host context or the absolute path to its context file. Run the offline check before submitting the plan. Then read the saved plan and verify the destination, release and grants before approving it.

```sh
hirsel data check hirsel.hcfg --json
hirsel deploy . --plan --offline
hirsel deploy . --context "$HIRSEL_CONTEXT" --plan --json > deploy-plan.json
hirsel op inspect @deploy-plan.json
hirsel op decide @deploy-plan.json --context "$HIRSEL_CONTEXT" --wait
```

If the host holds another stage, inspect the current operation with `hirsel op get @deploy-plan.json --context "$HIRSEL_CONTEXT" --json`. Use the operation ID from that reply to review and decide the current stage. See the [operator CLI](spec/cli.md#operator-reads).

## Check the live release

Open your HTTPS hostname in a browser. For this test deployment, run `hirsel dev token` in the original `notes` directory and paste the short-lived token into the sign-in form. Save a note and verify it appears in a second signed-in tab. For each later release, regenerate the bindings and review a new plan. See the [launch specification](spec/launch.md) for admission, Store preparation and cutovers.

## Upgrade and connection-continuity guarantees

Hirsel separates three distinct upgrade boundaries. None promises arbitrary root-process migration or cross-kernel live socket continuity:

| Tier | What survives | What resets or closes | Spec |
| --- | --- | --- | --- |
| **1. Listener custody (parent / launcher)** | The parent keeps the public listening socket and its kernel backlog open across child swaps (`LISTEN_FDS` / ingress hand-off). | Established connections belong to the child that accepted them and end when that child stops. | [Launch](spec/launch.md#the-dev-supervisor) |
| **2. Resident transport owner (`Loader`)** | A resident process or unit keeps established sockets and memory open while swapping typed guest logic via `code.checked` + `code.activate`. A failed check leaves the active generation serving. | Only the replaced guest generation is retired once no call references it. | [Packing](spec/packing.md#pack-14-typed-loader-and-code-slots) |
| **3. Packed Runner switch & Fleet tenure** | Quiet Runner sessions whose `Wants` match the candidate rebind in place. | Other packed sessions finish granted jobs then close with WebSocket `1012` to reconnect. A Fleet tenure change resets `PlaceSessionStream` sessions bound to the old tenure. | [Packing](spec/packing.md#pack-15-resident-switch) · [Fleet](spec/fleet.md#flt-6-place-data-transport) |
