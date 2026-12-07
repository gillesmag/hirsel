#!/usr/bin/env python3
"""Start Linux CI tiers M and N, the nightly VOPR and the Darwin anti-rot gate on origin/main
from a host timer.

    cadence.py install      install and start hirsel-ci-cadence.{service,timer}
    cadence.py uninstall    stop and remove the units
    cadence.py tick         one timer cycle

GitHub's `schedule` trigger dropped tier M's hourly cron entirely and ran the repository's daily
crons 7-9 h late, so both tiers' clock is this host timer. Every 15 minutes a tick fetches origin/main
into its own checkout and, for each tier whose workflow has no run on main queued or in progress,
dispatches that workflow at main through `tools/ci-dispatch` when the tier is due:

- tier M (linux-ci.yml) when HEAD carries no completed `ci/main`;
- tier N (linux-full.yml) and the VOPR (vopr.yml) when no run on main was created since the
  workflow's newest SLOTS instant (00:10Z and 01:15Z, the VOPR's cron), not counting a cancelled run;
- darwin-antirot.yml when `git diff` from the head of its newest non-cancelled run on main (any
  event: a dispatch or its 04:15Z cron) to HEAD touches a DARWIN_PATHS pattern, or when it has no
  such run. Lanes land without pull requests, so this is that workflow's per-change trigger; its
  own cron stays the one nightly backstop, off this host.

Skipping while a run is in flight keeps one run per tier at a time. A tier whose step raises is
logged and the tick goes on to the other, then exits non-zero. A slot's due test is state, not
the tick that happens to fire: a dispatch refused or skipped at its slot is retried every tick until a
run exists. `ci/watchdog` (tools/ci/tiers.py) goes red when this timer stops; watchdog.yml posts it
from GitHub's schedule, the one clock off this host.
"""
import argparse
from datetime import datetime, time, timedelta, timezone
import fcntl
from fnmatch import fnmatchcase
import json
from pathlib import Path
import traceback
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import tiers  # noqa: E402

REPOSITORY = HERE.parents[1]
REPO = "hirsel-lang/hirsel"
TIER_M = "linux-ci.yml"
TIER_N = "linux-full.yml"
DARWIN = "darwin-antirot.yml"
VOPR = "vopr.yml"
# tools/check_ci_reach.py counts these workflows' workflow_dispatch as a landed event.
WORKFLOWS = (TIER_M, TIER_N, VOPR, DARWIN)
# Paths darwin-antirot.yml's jobs depend on more than Linux CI does, as fnmatch patterns (`*` crosses
# `/`, case-sensitive). The rest of its closure (the whole workspace) rides the nightly cron.
DARWIN_PATHS = (
    "*darwin*",                         # Darwin host modules, *_darwin.rs, the Darwin laws, this workflow
    "*macho*",                          # Mach-O split, link, stubs and debug paths the corpus cross-links
    "*apple*",                          # Apple targets, sysroot fixture, apple_check.py and its rules
    "crates/*/ios.rs",                  # iOS host modules apple_check.py compiles
    "tools/buck2/native-toolchain/*",   # the link kit, its laws and the proof job's target
    "tools/native-toolchain/*",         # pins.bzl and locks behind the kit and the toolchain proof
    "tools/buck2/runtime_archives.bzl",  # defines the _darwin_sync_ban and _darwin_import_law rules
    "core/tools/m1.py",                 # the corpus job's harness and DARWIN_HARVEST
    "rust-toolchain.toml",              # the Rust std the macOS and iOS targets check against
)
# Each daily workflow's slot. The VOPR follows tier N so the two do not start together on the
# organisation's shared concurrent-job cap.
SLOTS = {TIER_N: time(0, 10, tzinfo=timezone.utc), VOPR: time(1, 15, tzinfo=timezone.utc)}
UNIT_DIR = REPOSITORY / "deploy/ci-cadence"
SHARE = Path.home() / ".local/share/hirsel-ci-cadence"
UNITS = Path.home() / ".config/systemd/user"
NAMES = ("hirsel-ci-cadence.service", "hirsel-ci-cadence.timer")
IN_FLIGHT = {"queued", "in_progress", "waiting", "requested", "pending"}


def log(message):
    print(f"ci-cadence: {message}", flush=True)


def git(path, *args):
    return subprocess.run(["git", "-C", str(path), *args], check=True, capture_output=True, text=True).stdout.strip()


def checkout():
    """The timer's own detached checkout, moved to origin/main's head."""
    path = SHARE / "checkout"
    if not (path / ".git").exists():
        git(REPOSITORY, "fetch", "--quiet", "origin", "main")
        git(REPOSITORY, "worktree", "add", "--detach", str(path), "FETCH_HEAD")
    git(path, "fetch", "--quiet", "origin", "main")
    git(path, "checkout", "--quiet", "--detach", "--force", "FETCH_HEAD")
    return path, git(path, "rev-parse", "HEAD")


def last_slot(now, daily):
    """The newest DAILY instant at or before NOW."""
    slot = datetime.combine(now.date(), daily)
    return slot if slot <= now else slot - timedelta(days=1)


def runs(workflow):
    return json.loads(subprocess.run(
        ["gh", "run", "list", "-R", REPO, "--workflow", workflow, "--branch", "main", "--limit", "20",
         "--json", "databaseId,status,conclusion,headSha,url,createdAt"], check=True, capture_output=True, text=True).stdout)


def darwin_not_due(path, head, recent):
    """Why darwin-antirot is not due at HEAD: its newest non-cancelled run is at HEAD, or nothing
    since that run's commit touches DARWIN_PATHS. RECENT is newest first, as `gh run list` gives it."""
    tested = [run for run in recent if run["conclusion"] != "cancelled"]
    if not tested:
        return None
    base = tested[0]["headSha"]
    if base == head:
        return f"run {tested[0]['url']} is at {head[:12]}"
    try:
        changed = git(path, "diff", "--name-only", "--no-renames", base, head).splitlines()
    except subprocess.CalledProcessError:  # the run's commit is not in this checkout: test HEAD
        return None
    if any(fnmatchcase(name, pattern) for name in changed for pattern in DARWIN_PATHS):
        return None
    return f"no Darwin path changed in {base[:12]}..{head[:12]}"


def hold(recent):
    """Why no run may start now: any run of the workflow on main is in flight, so at most one runs."""
    if busy := [run for run in recent if run["status"] in IN_FLIGHT]:
        return f"run {busy[0]['url']} at {busy[0]['headSha'][:12]} is {busy[0]['status']}; next tick"
    return None


def not_due(workflow, path, head, recent, now):
    """Why WORKFLOW must not be dispatched at HEAD now, or None when it is due. RECENT is its runs on main."""
    if reason := hold(recent):
        return reason
    if workflow == TIER_M:
        return f"{head[:12]} already carries ci/main" if tiers.completed(REPO, [head], tiers.TIER_M) else None
    if workflow == DARWIN:
        return darwin_not_due(path, head, recent)
    slot = last_slot(now, SLOTS[workflow])
    started = [run for run in recent if run["conclusion"] != "cancelled"
               and datetime.fromisoformat(run["createdAt"].replace("Z", "+00:00")) >= slot]
    return f"run {started[0]['url']} started after the {slot:%Y-%m-%d %H:%MZ} slot" if started else None


def tick(_args):
    SHARE.mkdir(parents=True, exist_ok=True)
    with (SHARE / "lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            log("another tick holds the lock")
            return 0
        path, head = checkout()
        now = datetime.now(timezone.utc)
        failed = False
        for workflow in WORKFLOWS:
            try:
                step(workflow, path, head, now)
            except Exception:  # one tier's failure must not stop the other's dispatch
                log(f"{workflow}: step failed; next tick\n{traceback.format_exc()}")
                failed = True
    return 1 if failed else 0


def step(workflow, path, head, now):
    recent = runs(workflow)
    if reason := not_due(workflow, path, head, recent, now):
        log(f"{workflow}: {reason}")
        return
    done = subprocess.run([sys.executable, str(path / "tools/ci-dispatch"), workflow, "main"], cwd=path)
    if done.returncode:
        # Main moved between the fetch and the dispatch, or a gate refused; the next tick retries.
        log(f"{workflow}: ci-dispatch exited {done.returncode} at {head[:12]}; next tick")


def systemctl(*args, check=True):
    return subprocess.run(["systemctl", "--user", *args], check=check)


def install(_args):
    SHARE.mkdir(parents=True, exist_ok=True)
    with (SHARE / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        checkout()
    UNITS.mkdir(parents=True, exist_ok=True)
    for name in NAMES:
        shutil.copyfile(UNIT_DIR / name, UNITS / name)
    systemctl("daemon-reload")
    systemctl("enable", "--now", NAMES[1])
    log("installed; the timer is on")
    return 0


def uninstall(_args):
    systemctl("disable", "--now", NAMES[1], check=False)
    systemctl("stop", NAMES[0], check=False)
    for name in NAMES:
        (UNITS / name).unlink(missing_ok=True)
    systemctl("daemon-reload")
    log("removed the units")
    return 0


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name, run in (("install", install), ("uninstall", uninstall), ("tick", tick)):
        commands.add_parser(name).set_defaults(run=run)
    args = parser.parse_args()
    return args.run(args)


if __name__ == "__main__":
    sys.exit(main())
