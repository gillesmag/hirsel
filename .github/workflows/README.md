# Workflow policy

No workflow, nightly script or tool creates or comments on GitHub issues; failures surface as red jobs, logs, artifacts and the board.

Linux CI runs on pull requests and on dispatch (tier M). Its main clock, and tier N's, is the host timer `tools/ci/cadence.py` (`hirsel-ci-cadence.timer`, every 15 minutes), not GitHub's `schedule`, which dropped the hourly cron and ran daily crons hours late: a tick dispatches Linux CI at origin/main through `tools/ci-dispatch` unless a Linux CI run on main is in flight or HEAD already carries `ci/main`, Linux full unless one of its runs on main is in flight or was created since the last 00:10Z, and the VOPR nightly (`vopr.yml`) the same way after 01:15Z. The CI reach census counts both workflows' dispatch as a landed event. A main run tests `<TESTED>..HEAD`, where TESTED is the newest first-parent ancestor carrying a completed `ci/main` status, searched over the whole history; a HEAD with none fails the plan. It runs a fixed set plus the `tools/affected` leaves since TESTED in six shards, then posts `ci/main` on HEAD: green iff every failing label is in `tools/ci/known-reds.toml`. When `tools/affected` fails, or more than 120 leaves beyond the fixed set are affected, it runs the fixed set only and leaves the rest to tier N. Every tier-M main run then posts `ci/watchdog` on main's head, and so does CI watchdog (`watchdog.yml`) every 4 hours from GitHub's schedule: red when the newest `ci/nightly` is over 30 h old or missing, or when a main commit landed over 2 h ago (committer date) has no `ci/main` on it or a descendant. The schedule is the one clock off the host, so a dead host timer still turns `ci/watchdog` red, as late as GitHub runs the cron. Linux full (`linux-full.yml`, tier N) runs once a day after 00:10Z from the host timer, and on dispatch: every `full-tests` universe leaf in 16 `--shard` jobs at one SHA plus the workspace law board, which names each red law with its own label (`law:<package>@<major>/<module>/<law>`, `law:<package>@<major>:infra` for a member that failed with no red law to name, `law:board:infra` when the board wrote no labels), then posts `ci/nightly` with the same known-reds rule, red as well when the shard reports do not cover the universe exactly once. Its summary reports `known-reds:rot` when a known red passed on this and the previous nightly after its first red, and lists the entries to delete; rot does not turn `ci/nightly` red. The release workflow calls it strict, where every red fails. Known reds still run and are listed in the job summary; a new red names its label, window and owner area. Mac CI allocates one Mac at 03:30 UTC for signed Mach-O execution, selected Darwin host laws and one APFS cycle in the public repository. Manual Mac CI dispatch selects `fast`, `images`, `host-laws`, `apfs-cycle`, or `packed-places`. Use `tools/ci-dispatch` on the exact ref. The complete Mac matrix, including all driver shards, iOS and corpus parity, runs through the exact release call. Timer, ordinary branch diagnostic and exact release runs use separate concurrency groups. A lane's own build and lint are the landing gate. The lint's CI reach census (`tools/check_ci_reach.py`) fails when a Buck test target, label filter or pull-request-only guard escapes every run on landed code (schedule or push to `main`) without an entry in `tools/ci/reach.toml`, or when a `tools/ci/known-reds.toml` entry names a target outside the universe or a ticket not of the form `<path>.md[#<heading>]` in the operations checkout. The lint reads only the checkout, so it gives the same result on the host and on a GitHub runner.

Nightly (`nightly.yml`) runs at 01:40Z and on manual dispatch, on `main` only. It builds and qualifies a rolling `nightly` tag without profiles and holds no key or catalog credential; the signing host checks its artifacts with `tools/toolchain-dist/sign-release nightly --run <id>`.

Tier N uses hosted local execution until the pool cutover. After both patched
Buck2 assets are available, all writers use the patched pin, and the pool runs
NativeLink with #3159 in a clean runtime namespace, set `HIRSEL_TIER_N_RE_RUNNER`
to the JSON label array of the trusted, disposable Linux x86_64 runners
provisioned for this workflow (for example `["self-hosted","linux","x64","hirsel-tier-n"]`).
Provision the `prepare.py` remote configuration hook, scratch disk for a full
shard, and the host packages `bubblewrap jq lld python3-venv strace zstd` before
enabling the runner. Shard laws need a regular executable `/bin/cat`,
`kernel.perf_event_paranoid=-1`, and a cgroup v2 user manager delegated
`memory` and `pids`. Run the listener as a user service under the runner
account's lingering systemd user manager. The shard moves its shell inside
that tree and runs user scopes without elevation. Apply host resource limits to
the runner account's user slice so they also cover the shard and its scopes.
Restrict the runner group to `hirsel-lang/hirsel` and the `linux-full.yml` and
`lean-extract.yml` workflows at `refs/heads/main`. The reusable Lean build
accepts self-hosted labels only from Linux full's `main` dispatch. Tier N then
prepares its Buck jobs without `--local`; missing remote configuration fails
instead of falling back.
Clear the variable to return to hosted local execution. Strict release calls,
branch diagnostics, and jobs that don't run Buck are unaffected.

Additional scheduled workflows on `main` (each also supports `workflow_dispatch`):

- `vopr.yml`: the nightly VOPR, daily at 01:15Z and from the host cadence timer when that cron is late. One build job, 8 shards that each prepare a day-rotated slice of the simulation laws and sweep fresh seeds on a local executor until 45 minutes after the shard started (shard 0 also runs the negative control, W2 cross-build, ACE and both second witnesses), then a verdict that joins them into one night receipt and goes red on a failing seed. The seed ledger is the `vopr-night` artifact; receipts, the failure history and the last green W2 set are assets of the `nightly-vopr` release, which only the verdict job writes. Dispatch with `laws` for a focused night.
- `core-twins.yml`: daily at 04:00Z (and on `core/**` pull requests).
- `tree-sitter.yml`: daily at 04:05Z (and on grammar, spec, or README SVG pull requests).
- `darwin-antirot.yml`: dispatched by the host cadence timer (`tools/ci/cadence.py`) when a landing touches a Darwin path, and daily at 04:15Z.
- `release-validate.yml`: daily at 05:17Z (and via `release.yml`).
- `formal-proofs.yml`: `proofs-tla`, one matrix cell per Store, Runner and Fleet model module (`proofs/cells.py`): real TLC with its mutants, holes, witnesses and traces, the Store Python models, Quint and Veil. Called by Linux CI (`proofs-tla`, cells with inputs changed since TESTED) and by Linux full (every cell, nightly); dispatchable with an optional `base`. It reports `gate:tla-<cell>`.
- `lean-extract.yml`: `proofs-lean-extract`, `tools/lean/check.py` (extraction, Lean proofs, evaluator differentials) on the compiler and evaluator its `build` job compiles. Called by Linux CI when `tools/lean`, an extracted source (`core/programs/{runner,store}`, `core/std/omap.hirsel`), the extractor or the evaluator changes since TESTED (`build` skips the compile otherwise) and by Linux full every night without the path gate. It reports `gate:lean-build` and `gate:proofs-lean-extract`.
- `rust-advisories.yml`: weekly on Mondays at 05:17Z.
- `qns-http3.yml`: weekly on Mondays at 03:37Z. Dispatch on the target ref with
  `peer=both`, `peer=quiche`, or `peer=quinn` for changes to QUIC or HTTP/3.
  The `qns-http3` artifact records each selected cell's QNS result, negotiated
  ALPN and transfer digests. The Linux CI Edge QNS preparation gate still
  runs its own self-interop cases. Linux CI's `qns-quinn` job runs one quinn
  cell, `--cases goaway`, on pull requests and runs that change the Edge
  HTTP/3 path: quinn fetches 1 MiB from a server that starts its GOAWAY drain
  once it accepts the request, and the trace must show GOAWAY IDs that never
  increase and end one stream past the request (RFC 9114 §5.2). Linux CI's
  `h3spec` step runs h3spec 0.1.15 (`//:core-h3spec`) on the same paths; each
  real red is its own `//:core-h3spec-<slug>` leaf with a known-reds entry.

`store-apfs.yml` accepts an explicit public-repository dispatch. The default runs one cycle. The deep mode runs three 180-minute shards from an exact release ref or through the macOS release call, with all checkouts pinned to the planned source SHA.

Secret scanning runs on pull requests and pushes to `main`. On Linux x86-64,
install the CI scanner with `tools/install-gitleaks ~/.local/bin`. With
`git config core.hooksPath .githooks`, Git scans outgoing commits before pushing.
Run `.githooks/scan-secrets --staged` to check the index before committing.
Add exceptions to `.gitleaks.toml` only after verifying the exact fixture.
