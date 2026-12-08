"""Reconcile and load the controller while the nightly runner holds its lock, before leasing."""

import os
from pathlib import Path
import subprocess
import sys

from perf_board import wire

ROOT = Path(__file__).resolve().parents[2]
MAIN = "refs/remotes/origin/main"


def git(*args):
    status = subprocess.run(["git", "-C", ROOT, *args], capture_output=True, text=True, timeout=60)
    if status.returncode:
        raise ValueError(f"controller git {args[0]}: {status.stderr.strip() or status.returncode}")
    return status.stdout.strip()


def revision():
    return git("rev-parse", "HEAD")


def require_clean():
    if git("status", "--porcelain", "--untracked-files=normal", "--ignore-submodules=none"):
        raise ValueError(f"controller checkout is dirty: {ROOT}")


def reconcile():
    require_clean()
    git("fetch", "--no-tags", "--no-write-fetch-head", "origin", f"refs/heads/main:{MAIN}")
    target = git("rev-parse", MAIN)
    before = revision()
    require_clean()
    if before != target:
        try:
            git("merge-base", "--is-ancestor", before, target)
        except ValueError as error:
            raise ValueError(f"controller {before} cannot fast-forward to origin/main {target}: {error}") from None
        git("merge", "--ff-only", "--no-autostash", "--no-overwrite-ignore", target)
    wire.require(revision() == target, f"controller HEAD changed during reconciliation to {target}")
    return target


def dispatch(lock, *, name, plans, expected, staged, last_start, environments, log):
    # Keep the runner lock through the fresh interpreter, including if its parent exits.
    target = reconcile()
    request = {"controller": target, "staged": staged, "name": name, "plans": [str(p.resolve()) for p in plans],
               "expected": expected, "last_start": last_start, "environments": sorted(environments),
               "log": str(log.resolve())}
    print(f"perf-nightly: dispatching with controller {target}", flush=True)
    status = subprocess.run([sys.executable, "-B", "-X", f"pycache_prefix={log.parent.resolve() / 'pycache'}",
                             "-m", "perf_board.controller"],
                            cwd=ROOT / "tools", input=wire.canonical(request), stderr=subprocess.PIPE,
                            pass_fds=(lock,), env=os.environ | {"PYTHONDONTWRITEBYTECODE": "1"})
    if status.returncode:
        raise ValueError(f"controller dispatch failed: {status.stderr.decode(errors='replace').strip()}")


def run_dispatch():
    from perf_board.planner import Box

    request = wire.decode(sys.stdin.buffer.read())
    target = request["controller"]
    require_clean()
    wire.require(revision() == target, f"controller HEAD changed before dispatch of {target}")
    name = request["name"]
    plans = [Path(path) for path in request["plans"]]
    box = Box()
    if target != request["staged"]:
        box.stage_tools(name, target)
        wire.require(box.preflight(name, plans, target) == request["expected"],
                     "the refreshed box preflight differs from the controller's")
    box.drive(name, plans, target, request["last_start"], request["environments"], Path(request["log"]))


if __name__ == "__main__":
    try:
        run_dispatch()
    except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
