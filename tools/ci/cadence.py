#!/usr/bin/env python3
"""Start Linux CI tier M on origin/main from a host timer.

    cadence.py install      install and start hirsel-tier-m.{service,timer}
    cadence.py uninstall    stop and remove the units
    cadence.py tick         one timer cycle

GitHub's `schedule` trigger dropped tier M's hourly cron entirely and ran the repository's daily
crons 7-9 h late, so tier M's clock is this host timer. Every 15 minutes a tick fetches origin/main
into its own checkout and, unless a Linux CI run on main is queued or in progress or HEAD already
carries a completed `ci/main`, dispatches WORKFLOW at main through `tools/ci-dispatch`. Skipping
while a run is in flight keeps one run at a time, so a run never waits in the queue behind another
and the next starts within one tick of the last. `ci/watchdog` (tools/ci/tiers.py) goes red when
this timer stops.
"""
import argparse
import fcntl
import json
from pathlib import Path
import shutil
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import tiers  # noqa: E402

REPOSITORY = HERE.parents[1]
REPO = "hirsel-lang/hirsel"
# tools/check_ci_reach.py counts this workflow's workflow_dispatch as a landed event.
WORKFLOW = "linux-ci.yml"
UNIT_DIR = REPOSITORY / "deploy/tier-m-cadence"
SHARE = Path.home() / ".local/share/hirsel-tier-m"
UNITS = Path.home() / ".config/systemd/user"
NAMES = ("hirsel-tier-m.service", "hirsel-tier-m.timer")
IN_FLIGHT = {"queued", "in_progress", "waiting", "requested", "pending"}


def log(message):
    print(f"tier-m: {message}", flush=True)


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


def tick(_args):
    SHARE.mkdir(parents=True, exist_ok=True)
    with (SHARE / "lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            log("another tick holds the lock")
            return 0
        path, head = checkout()
        runs = json.loads(subprocess.run(
            ["gh", "run", "list", "-R", REPO, "--workflow", WORKFLOW, "--branch", "main", "--limit", "20",
             "--json", "databaseId,status,headSha,url"], check=True, capture_output=True, text=True).stdout)
        if busy := [run for run in runs if run["status"] in IN_FLIGHT]:
            log(f"run {busy[0]['url']} at {busy[0]['headSha'][:12]} is {busy[0]['status']}; next tick")
            return 0
        if tiers.completed(REPO, [head], tiers.TIER_M):
            log(f"{head[:12]} already carries ci/main")
            return 0
        done = subprocess.run([sys.executable, str(path / "tools/ci-dispatch"), WORKFLOW, "main"], cwd=path)
        if done.returncode:
            # Main moved between the fetch and the dispatch, or a gate refused; the next tick retries.
            log(f"ci-dispatch exited {done.returncode} at {head[:12]}; next tick")
    return 0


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
