# Workflow policy

No workflow, nightly script or tool creates or comments on GitHub issues; failures surface as red jobs, logs, artifacts and the board.

Linux CI and Mac CI do not run on pushes to `main`. Both run on pull requests and manual dispatch; Linux CI runs every six hours at minute 0, and Mac CI runs every six hours at minute 30 plus its nightly 03:30Z cron. Scheduled and manual runs do not cancel a scheduled run. A lane's own build and lint are the landing gate; do not wait for a push CI run.

Nightly (`nightly.yml`) runs at 01:40Z and on manual dispatch, on `main` only. It builds and qualifies a rolling `nightly` tag without profiles and holds no key or catalog credential; the signing host checks its artifacts with `tools/toolchain-dist/sign-release nightly --run <id>`.

Additional scheduled workflows on `main` (each also supports `workflow_dispatch`):

- `core-twins.yml`: daily at 04:00Z (and on `core/**` pull requests).
- `tree-sitter.yml`: daily at 04:05Z (and on grammar, spec, or README SVG pull requests).
- `darwin-antirot.yml`: daily at 04:15Z.
- `release-validate.yml`: daily at 05:17Z (and via `release.yml`).
- `store-apfs.yml`: 75 minutes on Mondays at 05:15Z. Scoped Darwin provider and runtime changes on pull requests or direct pushes to `main`, and macOS releases, run three 180-minute shards. Manual dispatch defaults to one complete cycle. The job uses standard arm64 `macos-26` runners in the public repository.
- `rust-advisories.yml`: weekly on Mondays at 05:17Z.

Secret scanning runs on pull requests and pushes to `main`. On Linux x86-64,
install the CI scanner with `tools/install-gitleaks ~/.local/bin`. With
`git config core.hooksPath .githooks`, Git scans outgoing commits before pushing.
Run `.githooks/scan-secrets --staged` to check the index before committing.
Add exceptions to `.gitleaks.toml` only after verifying the exact fixture.
