# BB-9 clean-host acceptance

Run each cell independently on stock Ubuntu 24.04 `amd64` and `arm64` guests with systemd, cgroup v2 and the distro's AppArmor defaults. The controller needs Python 3 and SSH access to the disposable guests. Pin their SSH keys before starting. The install cell needs permission to inspect PID 1 and the launcher under `/proc`. Edge also needs an independent curl build with HTTP/3 support on the controller. Record the installed release and producer revision with the evidence.

| Cell | First eligible producer | Exercises |
| --- | --- | --- |
| `install` | BB-2 signed host distribution and BB-4 `hirsel up` | Damaged artifact, unsupported management, idempotent install, local operator UID, descendant cleanup, reboot and upgrade under traffic |
| `join` | BB-4, BB-5 invite/activation and, for shared credentials, BB-6 | Fleet of one, allocation of a second node ID, replay and expiry with an unchanged roster |
| `placement` | BB-1/3 deploy, BB-5 placement and BB-8d Bucket adoption | Durable request replay, authority and placement holds, fencing and acknowledged writes surviving a move |
| `secrets` | BB-6 sealed rights and recovery | Correct-host restart, unchanged blob refused on the wrong host, recovery proof, generation rotation and leak oracles |
| `edge` | BB-4 sockets, BB-7 ACME and BB-8c Front over H1/H2/H3 | Issuance and cleanup, consent/KEK refusal, live-stream renewal, recovery, typed limits and equivalent HTTP responses |
| `public-registry` | Qualified public v5 release, open public registry and green 5198r | Exact public package reaches an empty working store with the pinned root |

~~~sh
python3 -B tools/bb9/test_accept.py -v

python3 -B tools/bb9/accept.py install --arch amd64 --host "$guest" \
    --driver "$producer_probe" --output "$evidence"
~~~

For join, placement and secrets, supply two distinct `--host` values in source/destination order. Run each cell in a separate disposable environment. Use a throwaway Bucket, zone, staging CA and identities where the cell needs them. Use `--registry-qualified` only for the public-registry run whose release and registry passed the prerequisites.

## Producer probes

The controller invokes the selected producer's executable as `DRIVER CELL STEP HOST [SECOND_HOST]`. It calls steps in order, one process at a time, with closed stdin. The driver uses the shipping CLI, service, network and storage endpoints and exits zero after capturing the requested observation, even if the operation was expected to refuse. Each step writes one JSON object. The step names and required fields are in [the checker](accept.py) and [the offline fixtures](test_accept.py). Keep any fixture state needed by subsequent steps outside the transcript directory. For reboot, the driver returns after the guest is reachable again. The controller independently records the boot, unit and listener facts after the install, repeat, reboot and upgrade steps.

Use the producer's public operations to collect these observations.

- For install, use downloaded signed artifacts for the guest target, including an independently damaged copy and a separate missing-management case. Measure the business Store head outside the host catalog's background writes. Compare the inherited listeners through PID 1 and launcher fds. Test socket authority as the intended and unrelated UIDs. Collect cgroup PIDs before stop and their survival after it. Give every request a unique ID and account for it across upgrade. Include declared Exec and Compiler rights in the app used by the driver.
- For join, capture roster state through the controller before and after each request. Reuse the exact spent invite for replay and obtain a genuinely expired invite for the expiry case. Keep invite texts out of transcripts. Capture the allocated identities and the Fleet ID.
- For placement, drive writes through the app and record their acknowledgments outside both hosts. Verify order signatures against the pinned controller key. Compare the request receipt across a controller restart. Use the same writable Store across a cut and drain and attempt writes at both ends during the handoff. Reopen through the destination and read the complete ordered acknowledged sequence. Capture each hold separately with the last assignment still present.
- For secrets, use a random disposable marker and prove the right with a challenge response. Compare the sealed blob by digest, check the unchanged blob on the second host and collect a separate result without the recovery recipient. Search the Store, journal, app Dir, process argv/environment and inheritable descriptors for the marker using the declared capability boundary. Output location names and proof or ciphertext digests only. Never return plaintext, keys, or recovery material.
- For edge, exercise all three challenges through staging or a local test CA. Probe through external clients, including a stream held through renewal. Use independently expected request and asset SHA-256 values with `request_url`, `request_sha256`, `asset_url` and `asset_sha256` in the recovered row. The controller sends these requests under HTTP/1.1, HTTP/2 and HTTP/3-only, with certificate verification on. Record TCP fallback under blocked UDP separately from route fallback. Capture rate, concurrency, oversize and timeout refusals for each transport.
- For the public registry, use the public installer and built-in route in a fresh guest and package store. Scope the driver to adding an exact release and checking it frozen against an independently pinned version and content root. The staging publication, replay, cache and withdrawal gate stays in [the registry qualification runbook](https://github.com/hirsel-lang/registry/blob/main/deploy/QUALIFY.md).

The controller saves `run.json`, per-step stdout and stderr, `steps.tsv` and `evidence.json`. Red runs can retain partial logs. `--fixture PATH` consumes the selected cell in an `evidence.json` or synthetic document of the same shape. It does not contact a guest. Fixture results are marked in `run.json` and stdout.

## Wrapper deletions

Application cutovers require their own passing host and client runs. Registry deletion requires all applicable BB-1 through BB-8 inputs, green 5198r and the public v5 install. The production overlay also needs isolated signer and writer/discovery failure checks, replay before activation, public cache validators and withdrawal. Site needs immutable static assets, `/healthz` and public header checks. Checkboxes needs the same persistent Store and acknowledged WebSocket bits after reboot and rollback. Other application owners retain their own traffic and wrapper deletion gates. This tool performs acceptance only.
