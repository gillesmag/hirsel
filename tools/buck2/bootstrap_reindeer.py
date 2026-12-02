#!/usr/bin/env python3
"""Fetch the repository-pinned Reindeer binary into ignored local state."""

from __future__ import annotations

import argparse
import json
import pathlib
import subprocess
import tempfile

import bootstrap_store


ROOT = pathlib.Path(__file__).resolve().parents[2]
LOCK = pathlib.Path(__file__).with_name("reindeer-lock.json")
DEFAULT_OUTPUT = pathlib.Path(__file__).with_name("bin") / "reindeer"


def load_lock() -> dict:
    lock = json.loads(LOCK.read_text(encoding="utf-8"))
    if lock.get("schema") != 1 or "asset" not in lock:
        raise SystemExit("unsupported Reindeer lock")
    return dict(lock, asset=bootstrap_store.host_pin(lock, "asset"))


def current(output: pathlib.Path, lock: dict) -> bool:
    digest_file = output.with_suffix(".sha256")
    if not output.is_file() or not digest_file.is_file():
        return False
    recorded = digest_file.read_text(encoding="ascii").strip()
    return (
        recorded == lock["asset"]["executable_sha256"]
        and bootstrap_store.sha256_file(output) == recorded
    )


def build(stage: pathlib.Path, asset: dict) -> None:
    stage.mkdir()
    with tempfile.TemporaryDirectory(prefix="hirsel-reindeer-") as raw:
        archive = pathlib.Path(raw) / "reindeer.zst"
        bootstrap_store.fetch_verified(
            asset["url"],
            archive,
            sha256=asset["sha256"],
            size=asset["compressed_size"],
            user_agent=None,
            timeout=None,
            label="Reindeer",
        )
        staged = stage / "reindeer"
        with staged.open("wb") as out:
            subprocess.run(["unzstd", "-c", archive], check=True, stdout=out)
        if bootstrap_store.sha256_file(staged) != asset["executable_sha256"]:
            raise SystemExit("Reindeer executable does not match the lock")
        staged.chmod(0o755)


def install(output: pathlib.Path, lock: dict) -> None:
    output.parent.mkdir(parents=True, exist_ok=True)
    asset = lock["asset"]
    with tempfile.TemporaryDirectory(prefix="hirsel-reindeer-", dir=output.parent) as raw:
        stage = pathlib.Path(raw) / "reindeer"
        if not bootstrap_store.materialize(ROOT, "reindeer", asset, lambda tree: build(tree, asset), stage):
            build(stage, asset)
        (stage / "reindeer").replace(output)
        output.with_suffix(".sha256").write_text(bootstrap_store.sha256_file(output) + "\n", encoding="ascii")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--output", type=pathlib.Path, default=DEFAULT_OUTPUT)
    args = parser.parse_args()
    output = args.output.resolve()
    lock = load_lock()
    if current(output, lock):
        print(f"Reindeer {lock['version']} is current: {output}")
        return 0
    if args.check:
        print(f"Reindeer is missing or stale: {output}")
        return 1
    install(output, lock)
    if not current(output, lock):
        raise SystemExit("installed Reindeer did not pass its lock check")
    print(f"installed Reindeer {lock['version']}: {output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
