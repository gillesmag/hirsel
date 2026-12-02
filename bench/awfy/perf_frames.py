"""Publish the Rust client's per-frame work against a release Runner."""
import os
import re
import subprocess
import sys

from perf_producer import metric, row, utc


RATES = (60, 120, 240)
SECONDS = 1
REPORT = re.compile(
    r"frames hz=(\d+) frames=(\d+) calls_settled=(\d+) pages=\d+ frame_work_us "
    r"p50=(\d+) p99=(\d+) max=(\d+) budget_us=(\d+) over_budget=(\d+)"
)


def frame_rows():
    metrics = {name: metric("µs", integer=True, allow_zero=True) for name in ("p50", "p99", "max")}
    metrics["over_budget"] = metric("frames", integer=True, allow_zero=True, gate={"maximum": 0})
    return {f"frames/{hz}hz": row(("hirsel",), metrics, {
        "workload": "client-corpus-rust-release", "hz": hz, "seconds": SECONDS,
    }) for hz in RATES}


def publish_frames(producer, pins, start, end, output):
    results = {}
    for line in output.splitlines():
        match = REPORT.fullmatch(line)
        if match is None:
            continue
        hz, frames, settled, p50, p99, maximum, budget, over = map(int, match.groups())
        if (hz not in RATES or hz in results or frames != hz * SECONDS or settled != frames
                or budget != (1_000_000_000 // hz) // 1_000 or over > frames
                or not p50 <= p99 <= maximum or (over == 0 and maximum > budget)
                or (over > 0 and maximum < budget)):
            raise ValueError(f"{hz} Hz: invalid frame workload report: {line}")
        results[hz] = dict(p50=p50, p99=p99, max=maximum, over_budget=over)
    if set(results) != set(RATES):
        raise ValueError(f"missing frame workload reports for {sorted(set(RATES) - results.keys())} Hz")
    misses = []
    for hz, values in results.items():
        producer.sample(f"frames/{hz}hz", "hirsel", pins, start, end, "raw/frames.log", values)
        if values["over_budget"]:
            misses.append(f"{hz} Hz: {values['over_budget']} frame(s) over budget")
    return ", ".join(misses) or None


def frame_suite(producer, raw, kit, locked, source):
    compiler = kit / "toolchain/hirsel"
    rustc = kit / "rust-toolchain/bin/rustc"
    command = [sys.executable, source / "core/tools/client_corpus.py", "--compiler", compiler,
               "--rust", rustc, "--frames-only", "--frame-seconds", str(SECONDS)]
    for hz in RATES:
        command.extend(("--frames", str(hz)))
    env = os.environ | {"PATH": f"{kit / 'peer-tools/bin'}:{os.environ['PATH']}"}
    start = utc()
    log = raw / "frames.log"
    with log.open("w") as stream:
        subprocess.run(command, env=env, stdout=stream, stderr=subprocess.STDOUT, check=True)
    pins = {"engine": locked["commit"], "toolchain": locked["files"]["toolchain/hirsel"],
            "rustc": locked["files"]["rust-toolchain/bin/rustc"]}
    return publish_frames(producer, pins, start, utc(), log.read_text())
