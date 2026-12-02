# External-user drill

Use a fresh unprivileged user on each disposable guest. Take the live measurements after a qualified public v5 release with top-level `hirsel publish`, self-certified enrollment, `whoami` and retirement, and after the public namespace opens on `pkg.hirsel.ai` following 5198r. Pass the exact release tag. Keep the public installer and built-in registry route.

| Arm | Guest | Steps |
| --- | --- | --- |
| A | Stock Ubuntu 24.04 x86-64 on Boat | Install, starter, dependencies, diagnostics, Place, enroll, publish, independently add the exact published package, and retire |
| B | Stock Debian 12 slim x86-64 on Boat | Install, starter, dependencies and diagnostics |
| C | Stock Ubuntu 24.04 arm64 on Boat | Install, starter, dependencies and diagnostics |
| D | GitHub `macos-26` on a throwaway `ci/` branch | Install, starter, dependencies, diagnostics and Place |
| E | Fresh GitHub repo under a throwaway account | Manual forge key-list enrollment and OIDC publication |

## Automated arms

Run `drill.sh` with Python 3, curl, and Git in the guest. Arm A also needs `ssh-keygen`. The process starts each finite CLI command with stdin closed and retains stdout and stderr independently. The selected release must report a standalone installation receipt at the default prefix. Use the same entry point for fixtures and live arms.

Create a directory containing only `drill.sh` and `drill.py`. Supply the name or share code of the stock Boat snapshot. Snapshot provisioning and hardware availability belong to the live run. The dispatcher always passes Boat's `--no-env` and removes the guest after fetching the output. Use a separate dispatch per arm. The command below uses arm A.

~~~sh
tools/boat-dispatch dx-a "$script_dir" \
  "./drill.sh --arm A --release '$release' --live --registry-open --output result" \
  --clean-image "$stock_noble_amd64" --ttl 2700 --fetch "result:$receipts"
~~~

Use `--arm D` with the same arguments on `macos-26`. Stage only the two scripts on the guest and attach the transcript directory as the workflow artifact. Keep the project's generated files and the guest's signing keys outside the transcript. The default CLI dev listener uses an OS-assigned port. The drill connects to the address it announces and verifies HTTP after a rebuild. The fixed-port squatting step in the original proposal needs a fixed-listen dev interface.

The run fails on unexpected exits, exceeded budgets, malformed JSON, unexecuted tests, failed assertions or unconfirmed retirement. It measures the install download and execution together, the starter through its first test, and the complete path to verified publication. An identical republish must return the original content root and release entry. A changed library at the same version must return `label-conflict`. Consumption pins the exact version, verifies its root against the publish receipt and runs tests again. The drill attempts retirement after every publish attempt. If retirement fails, follow the printed command from that guest while its fresh signing identity is still available.

## Manual forge and local deploy

For arm E, use an empty GitHub repository and a key generated for the throwaway account. Follow public enrollment instructions, then run `hirsel registry ci init` in that repository after `setup-hirsel@v1` is published. Review the generated workflow for tag triggering and `id-token: write`. Push a first release tag and capture the workflow URL and publication receipt. Verify the resulting package with an exact `hirsel add` and a test from another clean guest. The repository must have no signing secret. Retire the package. Keep any credentials out of the evidence.

Follow the public first-day guide for the manual single-host deploy exercise. Record the command, elapsed time, exit, and any extra documentation or intervention required. Keep these records with the arm's transcript.

## Offline checks

Run the fixture suite without issuing an external request.

~~~sh
python3 -B tools/external-dx/test_drill.py -v
~~~

The fixture run provisions a fresh test home, installs the local stand-in, serves a loopback Place, and uses synthetic registry responses. It exercises transcript and verdict handling, expected exits, version and content identity checks, and retirement after a refusal. `run.json` identifies the result as fixture or live.
