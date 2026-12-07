#!/usr/bin/env python3
"""Compare two fresh seeded Store crash runs and report the last reached fault."""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[2]
PACKAGE_DIR = "core/programs/store"
LIBRARIES_DIR = "core"
TEST_DEFINITION = "store@1/store/test_store_crash_sim"
DEFAULT_SEED = 0
SEED_ENV = "HIRSEL_CRASH_SIM_SEED"
DEFAULT_TIMEOUT_SECONDS = 300
MAX_U64 = (1 << 64) - 1
HEX_SHA_RE = re.compile(r"^[0-9a-fA-F]{8,64}$")


def parse_u64(raw: str, label: str) -> int:
    text = raw.strip()
    if not text or not text.isdigit():
        raise ValueError(f"{label} must be an unsigned integer, got {raw!r}")
    value = int(text, 10)
    if value > MAX_U64:
        raise ValueError(f"{label} exceeds u64 range: {raw!r}")
    return value


def derive_seed(head_sha: str, run_number: int) -> int:
    """Derive a deterministic 32-bit seed from head SHA low bits and workflow run number."""
    sha = head_sha.strip()
    if not HEX_SHA_RE.fullmatch(sha):
        raise ValueError(f"--head-sha must be 8..64 hex characters, got {head_sha!r}")
    if run_number < 0 or run_number > MAX_U64:
        raise ValueError(f"--run-number must be an unsigned integer, got {run_number!r}")
    sha_low = int(sha[-8:], 16)
    return (sha_low ^ (run_number & 0xFFFFFFFF)) & 0xFFFFFFFF


def resolve_seed(
    cli_seed: str | None,
    env: dict[str, str],
    head_sha: str | None,
    run_number: str | None,
) -> int:
    if cli_seed is not None:
        return parse_u64(cli_seed, "--seed")
    env_seed = env.get(SEED_ENV, "").strip()
    if env_seed:
        return parse_u64(env_seed, SEED_ENV)
    if head_sha is not None or run_number is not None:
        if not head_sha or run_number is None:
            raise ValueError("--head-sha and --run-number must be passed together")
        return derive_seed(head_sha, parse_u64(run_number, "--run-number"))
    return DEFAULT_SEED


def repro_line(seed: int, backend: str | None = None) -> str:
    """Build the runnable one-line repro matching docs/spec/cli.md."""
    words = [
        "hirsel",
        "test",
        PACKAGE_DIR,
        "--exact",
        TEST_DEFINITION,
        "--seed",
        str(seed),
    ]
    if backend:
        words.extend(["--backend", backend])
    words.extend(["--libraries", LIBRARIES_DIR])
    return " ".join(shlex.quote(word) for word in words)


def build_command(
    compiler: Path,
    runtime: Path,
    seed: int,
    *,
    backend: str | None = None,
    timeout_seconds: int = DEFAULT_TIMEOUT_SECONDS,
) -> list[str]:
    command = [
        str(compiler),
        "test",
        PACKAGE_DIR,
        "--libraries",
        LIBRARIES_DIR,
        "--exact",
        TEST_DEFINITION,
        "--seed",
        str(seed),
        "--runtime",
        str(runtime),
        "--frozen",
        "--rerun",
        "--test-timeout",
        str(timeout_seconds),
        "--json",
        "--laws",
    ]
    if backend:
        command.extend(["--backend", backend])
    return command


def format_failure(row: dict) -> str:
    failure = row.get("failure")
    if isinstance(failure, dict):
        parts = [str(failure.get("kind") or "failure")]
        if site := failure.get("site"):
            parts.append(f"at {site}")
        if detail := failure.get("detail"):
            parts.append(f": {detail}")
        return " ".join(parts)
    if row.get("timed_out"):
        return "timed_out"
    if row.get("not_run"):
        return "not_run"
    return f"status={row.get('status')!r}"


def executed_body(tests: list) -> dict:
    bodies = []
    for row in tests:
        if not isinstance(row, dict):
            raise ValueError("invalid test row")
        if row.get("refusal") is True:
            if row.get("source") != "checked" or row.get("passed") is not True or row.get("failures") != []:
                raise ValueError(f"refusal check did not pass: {row.get('definition')!r}")
        else:
            bodies.append(row)
    if len(bodies) != 1:
        raise ValueError(f"expected 1 test body, got {len(bodies)}")
    return bodies[0]


def evaluate_report(
    returncode: int,
    stdout: str,
    seed: int,
) -> tuple[bool, str, float | None]:
    """Validate that exactly one executed crash-sim run passed for `seed`."""
    try:
        envelope = json.loads(stdout)
    except ValueError as error:
        if returncode != 0:
            return False, f"hirsel test exited {returncode} without valid JSON ({error})", None
        return False, f"incomplete test report: invalid JSON ({error})", None
    report = envelope.get("result") if isinstance(envelope, dict) else None
    if not isinstance(report, dict):
        return False, "incomplete test report: missing result object", None
    tests = report.get("tests")
    if not isinstance(tests, list):
        return False, "incomplete test report: missing tests", None
    try:
        row = executed_body(tests)
    except ValueError as error:
        return False, str(error), None
    wall_ms = row.get("wall_ms")
    measured_ms = float(wall_ms) if isinstance(wall_ms, (int, float)) else None
    if row.get("definition") != TEST_DEFINITION:
        return False, f"unexpected test definition: {row.get('definition')!r}", measured_ms
    if row.get("seed") != seed:
        return False, f"seed mismatch: expected {seed}, got {row.get('seed')!r}", measured_ms
    if row.get("not_run") is True:
        return False, "test was marked not_run", measured_ms
    if row.get("source") != "executed":
        return False, f"test was not freshly executed (source={row.get('source')!r})", measured_ms
    if row.get("timed_out") is True:
        return False, "test timed out", measured_ms
    if row.get("passed") is not True or row.get("status") != 0:
        return False, f"test failed ({format_failure(row)})", measured_ms
    if report.get("passed") is not True:
        return False, "top-level report passed != true", measured_ms
    summary = report.get("summary")
    if isinstance(summary, dict):
        expected = {"passed": len(tests), "failed": 0, "not_run": 0, "timed_out": 0}
        mismatches = [
            f"{key}={summary.get(key)!r}"
            for key, want in expected.items()
            if summary.get(key) != want
        ]
        if mismatches:
            return False, f"incomplete summary ({', '.join(mismatches)})", measured_ms
    if returncode != 0:
        return False, f"hirsel test exited {returncode}", measured_ms
    return True, "ok", measured_ms


def append_step_summary(
    summary_path: Path,
    *,
    passed: bool,
    seed: int,
    repro: str,
    wall_seconds: float,
    test_wall_ms: float | None,
    reached_fault: str | None = None,
    reason: str | None = None,
) -> None:
    status = "PASS" if passed else "FAIL"
    lines = [
        f"### Store crash simulation (`{TEST_DEFINITION}`)",
        "",
        f"- Status: `{status}`",
        f"- Seed: `{seed}`",
        f"- Wall time: `{wall_seconds:.2f}s`"
        + (f" (test execution: `{test_wall_ms:.1f}ms`)" if test_wall_ms is not None else ""),
    ]
    if reason:
        lines.append(f"- Reason: `{reason}`")
    if reached_fault:
        lines.append(f"- Two identical traces. Reached fault: `{reached_fault}`")
    lines.extend(["- Repro:", "  ```sh", f"  {repro}", "  ```", ""])
    summary_path.parent.mkdir(parents=True, exist_ok=True)
    with summary_path.open("a", encoding="utf-8") as handle:
        handle.write("\n".join(lines) + "\n")


def child_environment(root: Path, env: dict[str, str]) -> dict[str, str]:
    updated = dict(env)
    if not updated.get("LLVM_SYS_231_PREFIX"):
        llvm_prefix = root / "tools/buck2/toolchains/llvm-files"
        if llvm_prefix.is_dir():
            updated["LLVM_SYS_231_PREFIX"] = str(llvm_prefix)
    return updated


def trace_receipt(stdout: str) -> tuple[str, str]:
    row = executed_body(json.loads(stdout)["result"]["tests"])
    witnessed = [
        label
        for law in row.get("laws", [])
        if law["callee"] == "sometimes"
        for label, count in law["witnessed"].items()
        if count == 1
    ]
    traces = [label for label in witnessed if label.startswith("crash sim trace world=")]
    faults = [label.removeprefix("crash sim reached fault ") for label in witnessed
              if label.startswith("crash sim reached fault ")]
    if len(traces) != 1 or len(faults) != 1:
        raise ValueError(f"expected one trace and one reached fault, got {len(traces)} trace(s) and {len(faults)} fault(s)")
    return traces[0], faults[0]


def run_gate(argv: list[str] | None = None, env: dict[str, str] | None = None) -> int:
    active_env = os.environ if env is None else env
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=[TEST_DEFINITION])
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, default=active_env.get("HIRSEL_CORE_RT_ARCHIVE"))
    parser.add_argument("--seed", help=f"explicit u64 seed (overrides {SEED_ENV} and CI derivation)")
    parser.add_argument("--head-sha", help="commit SHA whose low bits feed deterministic CI seed derivation")
    parser.add_argument("--run-number", help="workflow run number paired with --head-sha")
    parser.add_argument("--backend", choices=["cranelift", "llvm"])
    parser.add_argument("--test-timeout", type=int, default=DEFAULT_TIMEOUT_SECONDS)
    parser.add_argument("--step-summary", type=Path, default=None)
    parser.add_argument("--root", type=Path, default=ROOT)
    args = parser.parse_args(argv)

    if args.runtime is None:
        parser.error("pass --runtime or set HIRSEL_CORE_RT_ARCHIVE")
    if args.test_timeout <= 0:
        parser.error("--test-timeout must be positive")
    try:
        seed = resolve_seed(args.seed, active_env, args.head_sha, args.run_number)
    except ValueError as error:
        parser.error(str(error))

    root = args.root.resolve()
    repro = repro_line(seed, args.backend)
    command = build_command(
        args.compiler.resolve(),
        args.runtime.resolve(),
        seed,
        backend=args.backend,
        timeout_seconds=args.test_timeout,
    )
    print(f"STORE CRASH SIM: seed={seed}", flush=True)
    print(f"  repro: {repro}", flush=True)

    started = time.monotonic()
    trace = None
    reached_fault = None
    for run in (1, 2):
        result = subprocess.run(command, cwd=root, env=child_environment(root, active_env),
                                capture_output=True, text=True)
        passed, reason, test_wall_ms = evaluate_report(result.returncode, result.stdout, seed)
        if passed:
            try:
                observed = trace_receipt(result.stdout)
                if trace is not None and observed != trace:
                    raise ValueError(f"trace differs from run 1\nrun 1: {trace}\nrun 2: {observed}")
                trace = observed
                if run == 1:
                    print("HIRSEL_FIRST_ASSERTION " + json.dumps(dict(
                        name="first fresh crash trace reached its recorded fault",
                        elapsed_seconds=time.monotonic() - started,
                    )), flush=True)
            except ValueError as error:
                passed, reason = False, str(error)
        if not passed:
            reason = f"run {run}: {reason}"
            break
    if passed:
        _, reached_fault = trace
    wall_seconds = time.monotonic() - started

    summary_target = args.step_summary
    if summary_target is None and (raw_summary := active_env.get("GITHUB_STEP_SUMMARY", "").strip()):
        summary_target = Path(raw_summary)
    if summary_target is not None:
        append_step_summary(
            summary_target,
            passed=passed,
            seed=seed,
            repro=repro,
            wall_seconds=wall_seconds,
            test_wall_ms=test_wall_ms,
            reached_fault=reached_fault,
            reason=None if passed else reason,
        )

    if args.case:
        print("HIRSEL_SCENARIO " + json.dumps(dict(
            case=TEST_DEFINITION, verdict="pass" if passed else "fail", seed=seed,
            checkpoint=reached_fault or "crash trace comparison", backend=args.backend or "cranelift",
            expected="one freshly executed body per run and two identical traces",
            observed="two identical traces" if passed else reason,
        )), flush=True)
    if passed:
        exec_note = f", test_wall_ms={test_wall_ms:.1f}" if test_wall_ms is not None else ""
        print(f"STORE CRASH SIM: PASS (seed={seed}, identical_traces=2, reached_fault={reached_fault}, "
              f"wall={wall_seconds:.2f}s{exec_note})", flush=True)
        return 0

    if result.stdout.strip():
        print(result.stdout.rstrip(), file=sys.stderr, flush=True)
    if result.stderr.strip():
        print(result.stderr.rstrip(), file=sys.stderr, flush=True)
    print(f"STORE CRASH SIM: FAIL ({reason}, seed={seed}, wall={wall_seconds:.2f}s)", flush=True)
    print(f"  repro: {repro}", flush=True)
    return result.returncode if result.returncode != 0 else 1


def main() -> int:
    return run_gate()


if __name__ == "__main__":
    raise SystemExit(main())
