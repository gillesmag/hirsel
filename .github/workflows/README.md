# Workflow policy

No workflow, nightly script or tool creates or comments on GitHub issues; failures surface as red jobs, logs, artifacts and the board.

Linux CI and Mac CI do not run on pushes to `main`. Both run on pull requests and manual dispatch; Linux CI runs every six hours at minute 0, and Mac CI runs every six hours at minute 30 plus its nightly 03:30Z cron. Scheduled and manual runs do not cancel a scheduled run. A lane's own build and lint are the landing gate; do not wait for a push CI run.

Nightly runs at 01:40Z and on manual dispatch, on main only. It builds and qualifies a rolling `nightly` tag without profiles and holds no key or catalog credential; the signing host checks its artifacts with `tools/toolchain-dist/sign-release nightly --run <id>`.
