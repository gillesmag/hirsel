#!/usr/bin/env python3
"""Verify Fleet N3 prefix corpus, prefix replay, and single-draw restart/fault-point sweep."""

from __future__ import annotations

import argparse
from collections import Counter
import gzip
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[2]
LAW = "hirsel.ai/fleet@1/laws/fleet_move_prefix_restart_sweep"
REQUIRED_WITNESSES = (
    "reached epoch bound",
    "two competing permits",
    "three pending CAS operations",
    "Continue preserved Permit lineage",
    "Permit won with a competitor",
    "CAS superseded",
    "duplicate stutter",
    "read settled Won",
    "read settled Dead",
    "proved winner after lost reply and restart",
    "timeout stutter",
    "crash before permit commit",
    "restart released committed permit",
    "undecided crash restart refused another primary",
)


def child_environment(root: Path) -> dict[str, str]:
    env = dict(os.environ)
    if not env.get("LLVM_SYS_231_PREFIX"):
        llvm = root / "tools/buck2/toolchains/llvm-files"
        if llvm.is_dir():
            env["LLVM_SYS_231_PREFIX"] = str(llvm)
    return env


def compile_law(compiler: Path, runtime: Path, work: Path, env: dict[str, str]) -> Path:
    out_dir = work / "bin"
    store_dir = work / "store"
    store_dir.mkdir(parents=True, exist_ok=True)
    cc = Path(env["LLVM_SYS_231_PREFIX"]) / "bin/clang"
    command = [
        str(compiler),
        "test",
        "core/programs/fleet",
        "--libraries",
        "core",
        "--runtime",
        str(runtime),
        "--laws",
        "--cc",
        str(cc),
        "--store",
        str(store_dir),
        "--backend",
        "cranelift",
        "-o",
        str(out_dir),
        "--exact",
        LAW,
        "--seed",
        "0",
        "--offline",
        "--rerun",
        "--test-timeout",
        "300",
        "--json",
    ]
    done = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True)
    if done.returncode != 0:
        sys.stderr.write(done.stdout)
        sys.stderr.write(done.stderr)
        raise SystemExit(f"fleet_n3_sweep: failed to compile/run seed 0 ({done.returncode})")
    report = json.loads(done.stdout)["result"]
    row, = report["tests"]
    if not (report["passed"] is True and row["definition"] == LAW and row["passed"] is True):
        raise SystemExit(f"fleet_n3_sweep: unexpected seed-0 report: {report}")
    executables = [p for p in out_dir.iterdir() if p.is_file() and os.access(p, os.X_OK)]
    if len(executables) != 1:
        raise SystemExit(f"fleet_n3_sweep: expected 1 compiled binary in {out_dir}, got {executables}")
    return executables[0]


def publish_groups(results_path: Path, run_dir: Path) -> list[dict]:
    run_dir.mkdir(parents=True, exist_ok=True)
    with results_path.open("rb") as src, gzip.open(run_dir / "fleet-n3.jsonl.gz", "wb") as dst:
        dst.write(src.read())
    sys.path.insert(0, str(ROOT / "core/tools"))
    from vopr_failure_groups import publish

    rc = publish(run_dir)
    if rc != 0:
        raise SystemExit(f"fleet_n3_sweep: vopr_failure_groups.publish exited {rc}")
    text = (run_dir / "failure-groups.jsonl").read_text().strip()
    return [json.loads(line) for line in text.splitlines()] if text else []


def run_corpus_sweep(
    binary: Path,
    results: Path,
    *,
    first_seed: int,
    base_seeds: int,
    tail_seeds: int,
    fault_points: int,
    required: tuple[str, ...] = (),
    extra_env: tuple[str, ...] = (),
) -> subprocess.CompletedProcess[str]:
    command = [
        sys.executable,
        str(ROOT / "tools/sim-campaign"),
        "corpus-sweep",
        str(binary),
        "--law",
        LAW,
        "--first-seed",
        str(first_seed),
        "--base-seeds",
        str(base_seeds),
        "--tail-seeds",
        str(tail_seeds),
        "--fault-points",
        str(fault_points),
        "--jobs",
        "4",
        "--results",
        str(results),
    ]
    for label in required:
        command.extend(("--required-witness", label))
    for item in extra_env:
        command.extend(("--extra-env", item))
    return subprocess.run(command, cwd=ROOT, capture_output=True, text=True)


def check_replays(rows: list[dict]) -> None:
    def prefix(row):
        receipt, = re.findall(r"^corpus-prefix p(\d+) (\S+)$", row["stdout"], re.MULTILINE)
        return receipt

    # Seeds 1..8 discover all eight point tags, with some shared protocol prefixes.
    base = {r["seed"]: prefix(r) for r in rows if r["phase"] == "base"}
    if set(base) != set(range(1, 9)) or any(int(tag) != seed % 8 for seed, (tag, _) in base.items()):
        raise SystemExit(f"fleet_n3_sweep: unexpected base prefixes: {base}")
    replayed = Counter()
    swept = Counter()
    for row in rows:
        if row["phase"] == "prefix_replay":
            tail, = re.findall(r"^replay-tail (\d+)$", row["stdout"], re.MULTILINE)
            if int(tail) != row["tail_seed"] or prefix(row) != base[row["seed"]]:
                raise SystemExit(f"fleet_n3_sweep: wrong replay receipt: {row}")
            replayed[row["seed"], int(tail)] += 1
        elif row["phase"] == "fault_sweep":
            point, words = prefix(row)
            if int(point) != row["fault_point"]:
                raise SystemExit(f"fleet_n3_sweep: wrong fault point: {row}")
            swept[words.split(":")[0], int(point)] += 1
    if replayed != Counter((seed, seed * 1009 + i) for seed in base for i in range(1, 4)):
        raise SystemExit(f"fleet_n3_sweep: unexpected prefix replays: {replayed}")
    protocols = {words.split(":")[0] for _, words in base.values()}
    if swept != Counter((proto, point) for proto in protocols for point in range(8)):
        raise SystemExit(f"fleet_n3_sweep: unexpected fault sweeps: {swept}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, default=os.environ.get("HIRSEL_CORE_RT_ARCHIVE"))
    args = parser.parse_args()
    if args.runtime is None:
        parser.error("pass --runtime or set HIRSEL_CORE_RT_ARCHIVE")
    env = child_environment(ROOT)

    with tempfile.TemporaryDirectory(prefix="hirsel-fleet-n3-") as scratch:
        work = Path(scratch)
        binary = compile_law(args.compiler.resolve(), args.runtime.resolve(), work, env)

        # Seed 1 reconstructs point 1. These explicit words instead select point 0.
        replay = subprocess.run(
            [binary], cwd=work, capture_output=True, text=True, timeout=300,
            env={"HIRSEL_TEST_SIM_SEED": "1", "HIRSEL_LAWS": str(work / "replay-laws"),
                 "LAW_SIM_MODE": "prefix-replay", "LAW_SIM_PREFIX": "1,2:3", "LAW_SIM_TAIL_SEED": "42"},
        )
        if replay.returncode or not {"corpus-prefix p0 1,2:3", "replay-tail 42"} <= set(replay.stdout.splitlines()):
            raise SystemExit(f"fleet_n3_sweep: explicit prefix replay failed: {replay}")

        # 1. Positive sweep: base seeds + witness-driven prefix replay + single-draw fault sweep.
        pos_results = work / "positive.jsonl"
        pos = run_corpus_sweep(
            binary,
            pos_results,
            first_seed=1,
            base_seeds=8,
            tail_seeds=3,
            fault_points=8,
            required=REQUIRED_WITNESSES,
        )
        if pos.returncode != 0:
            sys.stderr.write(pos.stderr)
            raise SystemExit(f"fleet_n3_sweep: positive corpus-sweep failed ({pos.returncode})")
        pos_rows = [json.loads(line) for line in pos_results.read_text().splitlines()]
        base_n = sum(r.get("phase") == "base" for r in pos_rows)
        replay_n = sum(r.get("phase") == "prefix_replay" for r in pos_rows)
        sweep_n = sum(r.get("phase") == "fault_sweep" for r in pos_rows)
        if base_n != 8 or replay_n < 8 or sweep_n < 8:
            raise SystemExit(f"fleet_n3_sweep: unexpected positive counts: {base_n}/{replay_n}/{sweep_n}")
        check_replays(pos_rows)
        hit = {label for r in pos_rows for label, count in (r.get("witnesses") or {}).items() if count > 0}
        missing = sorted(set(REQUIRED_WITNESSES) - hit)
        if missing:
            raise SystemExit(f"fleet_n3_sweep: missed V1 witnesses: {missing}")
        pos_groups = publish_groups(pos_results, work / "run-pos")
        if pos_groups:
            raise SystemExit(f"fleet_n3_sweep: unexpected positive failure groups: {pos_groups}")

        # 2. Negative controls: deliberate V1 state-loss bug (forgetting open permit on restart)
        # detected both by durable-state restoration and by std.model.follow, grouped cleanly.
        negatives = (
            ("forget_open_permit_on_restart", "restart:forgotten-open-permit"),
            ("model_follow_second_primary", "model_follow:action_disabled"),
        )
        neg_summary = []
        for bug_mode, expected_class in negatives:
            neg_results = work / f"neg-{bug_mode}.jsonl"
            neg = run_corpus_sweep(
                binary,
                neg_results,
                first_seed=1,
                base_seeds=1,
                tail_seeds=1,
                fault_points=8,
                extra_env=(f"LAW_SIM_FLEET_N3_BUG={bug_mode}",),
            )
            if neg.returncode != 1:
                sys.stderr.write(neg.stderr)
                raise SystemExit(f"fleet_n3_sweep: negative {bug_mode} expected exit 1, got {neg.returncode}")
            groups = publish_groups(neg_results, work / f"run-{bug_mode}")
            if len(groups) != 1:
                raise SystemExit(f"fleet_n3_sweep: negative {bug_mode} expected 1 group, got {groups}")
            entry = groups[0]
            expected_group = [LAW, "seed_red", expected_class]
            if entry["group"] != expected_group or entry.get("phase") != "fault_sweep" or entry.get("fault_point") != 3:
                raise SystemExit(f"fleet_n3_sweep: negative {bug_mode} unexpected group entry: {entry}")
            if "LAW_SIM_FAULT_POINT=3" not in entry.get("replay", ""):
                raise SystemExit(f"fleet_n3_sweep: negative {bug_mode} missing replay fault point: {entry}")
            neg_summary.append(f"{bug_mode}->{expected_class}@point=3")

        print(
            f"PASS fleet_n3_sweep: base={base_n} prefix_replays={replay_n} fault_sweeps={sweep_n} "
            f"witnesses={len(hit)}/{len(REQUIRED_WITNESSES)} negatives=[{', '.join(neg_summary)}]"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
