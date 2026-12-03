"""Preparation and evidence for Saturday capacity measurements."""
import argparse
from collections import defaultdict
from datetime import datetime, time, timedelta, timezone
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import sys

import awfy_measure
import build
import receipt
from perf_language import PINS, git, source_check
from bench.multicore.build import GAME_REV, GAME_ROWS
from bench.units.contract import CPU_DEFAULTS, WEEKLY_REGIMES
from timing_shield import BOARD, local_host

ROOT = build.ROOT
TOOLS = ROOT / "tools"
GO_VERSION = "go1.26.4"
BUILD_CPUS = "8-11"
HTTP_CPUS = {"server": (16,), "load": (17,)}
AA_ROWS = tuple(f"awfy/{row}" for row in awfy_measure.EXPECTED["AWFY original"])


def python(script, *options):
    return [sys.executable, ROOT / "bench" / script, *options]


def commands(out, peers, go, scratch):
    tools = out / "toolchain.json"
    objstore = out / "objstore"
    aa_options = ("--pairs", "7", "--rows", ",".join(AA_ROWS), "--artifacts", tools,
                  "--cpu", "16", "--lock", BOARD, "--upstream", peers / "awfy",
                  "--awfy-build", out / "awfy")
    return {
        "objstore": python("objstore/run.py", "time", "--rust", objstore / "objstore-ceiling",
                           "--hirsel", objstore / "client/hirsel", "--cert", objstore / "cert",
                           "--output", objstore / "time.jsonl"),
        "http": python("http/run.py", "--stage", "services", "--knee-only", "--shared-timing-locks",
                       "--server-cpu", str(HTTP_CPUS["server"][0]),
                       "--client-cpu", str(HTTP_CPUS["load"][0]), "--output", out / "http"),
        "aa-first": python("awfy/receipt.py", "sample", out / "aa-first", *aa_options),
        "aa-second": python("awfy/receipt.py", "sample", out / "aa-second", *aa_options),
        "aa-compare": python("awfy/receipt.py", "compare", out / "aa-first/pairs.json",
                             out / "aa-second/pairs.json", "--aa"),
        "game": python("multicore/run.py", "--case", *GAME_ROWS, "--workers", *map(str, range(1, 17)),
                       "--repeats", "3", "--allow-smt", "--build-cpus", BUILD_CPUS,
                       "--measure-cpus", "16-23,0-7", "--lock", BOARD,
                       "--bins", out / "game-bins", "--out", out / "game"),
        "fair": ["taskset", "-c", "26-27", *python("units/fair.py", "--weekly", "--cells",
                 "a1,regimes", "--regimes", ",".join(WEEKLY_REGIMES), "--repeats", "3", "--out", out / "fair",
                 "--cargo-scratch", scratch / "fair")],
        "game-build": python("multicore/build.py", "--out", out / "game-bins",
                             "--cargo-target", scratch / "game",
                             "--game", peers / "benchmarks-game", "--go", go,
                             "--goose", out / "goose-build/goose"),
    }


def host_identity(host_class, suite):
    from perf_board_guest import cpu_identity
    from perf_producer import digest

    if not local_host():
        raise ValueError(f"{suite} requires the controller timing shield")
    roles = HTTP_CPUS if suite == "weekly-http" else CPU_DEFAULTS
    cpuinfo = Path("/proc/cpuinfo").read_text()
    identities = [cpu_identity(cpuinfo, cpu) for cpu in sorted(set().union(*roles.values()))]
    identity = identities[0]
    if any(other != identity for other in identities):
        raise ValueError(f"{suite} CPUs have different identities")
    system = os.uname()
    label = {"class": host_class, "id": system.nodename, "cpu_model": identity["model_name"],
             "core_kind": "controller", "kernel": system.release, "cpus": roles}
    return label | {"environment": digest(label | {"cpu": identity})}


def http_replay(knees):
    sys.path.insert(0, str(ROOT / "bench/http"))
    from services import replay_rates

    return replay_rates(knees)


def cutoff(now):
    today = now.date()
    if now.weekday() == 5 and now.time() >= time(22):
        today += timedelta(days=1)
    elif now.weekday() != 6 or now.time() >= time(2, 45):
        raise ValueError("weekly measurement window is Saturday 22:00 UTC to Sunday 02:45 UTC")
    return datetime.combine(today, time(2, 45), tzinfo=timezone.utc)


def json_lines(path):
    with path.open() as stream:
        for line in stream:
            if line.endswith("\n"):
                yield json.loads(line)


def metrics(out, steps):
    result = {}
    if steps.get("units") == 0:
        for row in receipt.read(out / "comparison/comparison.json")["rows"]:
            for arm, sample in row["samples"].items():
                for metric in row["metrics"]:
                    if sample.get(metric) is not None:
                        result[f"{row['goal']}/{row['row']}/{arm}/{metric}"] = sample[metric]
    if steps.get("game") == 0:
        samples = defaultdict(list)
        for row in receipt.read(out / "game/samples.json"):
            point = f"Game/{row['case']}/{row['language']}/w{row['width']}"
            for field in ("seconds", "kernel_seconds", "instructions", "max_rss_kib"):
                if field in row:
                    samples[f"{point}/{field}"].append(row[field])
        result.update({key: median(values) for key, values in samples.items()})
    if steps.get("http") == 0:
        for key, row in receipt.read(out / "http/knees.json").items():
            result[f"HTTP/{key}/knee_rps"] = row["knee"]["Rate"]
            for level, tail in row["tails"].items():
                if not tail.get("Censored"):
                    result[f"HTTP/{key}/p99_ns_at_{level}pct"] = tail["P99NS"]
    if steps.get("objstore") == 0:
        samples = defaultdict(list)
        for row in json_lines(out / "objstore/time.jsonl"):
            key = f"Objstore/{row['mode']}/{row['method']}"
            samples[f"{key}/ns_per_byte"].append(row["ns"] / row["bytes"])
            samples[f"{key}/cycles_per_byte"].append(row["event_count"] / row["bytes"])
        result.update({key: median(values) for key, values in samples.items()})
    if steps.get("aa-compare") == 0:
        for name in ("aa-first", "aa-second"):
            for key, row in receipt.read(out / name / "pairs.json")["summary"].items():
                for event in ("instructions", "cycles"):
                    spread = float(row[event]["max_percent"]) - float(row[event]["min_percent"])
                    result[f"A/A/{name}/{key}/{event}_spread_pct"] = spread
    return result


class WeeklyRun:
    def __init__(self, out, peers, go, env, scratch):
        self.out = out
        self.out.mkdir()
        self.peers = peers
        self.scripts = commands(out, peers, go, scratch)
        self.env = env | {"PATH": f"{go.parent}:{env['PATH']}", "GOTOOLCHAIN": "local"}
        self.build_env = self.env | {"HIRSEL_MEMORY_LIMIT": "8G", "HIRSEL_JOBS": "4"}

    def objstore(self, log):
        directory = self.out / "objstore"
        directory.mkdir()
        cargo = subprocess.run([TOOLS / "capped", "cargo", "build", "--manifest-path",
                                ROOT / "bench/objstore/Cargo.toml", "--workspace", "--all-targets",
                                "--release", "--locked", "--message-format=json"],
                               cwd=ROOT, env=self.build_env, stdout=subprocess.PIPE, stderr=log,
                               text=True, check=True)
        binary, = [row["executable"] for line in cargo.stdout.splitlines() if line.startswith("{")
                   if (row := json.loads(line)).get("executable")
                   and row["target"]["kind"] == ["bin"] and not row["profile"]["test"]]
        # Keep the executable's basename for the runner's process ownership check.
        (directory / "objstore-ceiling").symlink_to(binary)
        subprocess.run([binary, "cert", directory / "cert"], cwd=ROOT, stdout=log, stderr=log, check=True)
        subprocess.run(python("objstore/build_client.py", directory / "cert", directory / "client"),
                       cwd=ROOT, env=self.build_env, stdout=log, stderr=log, check=True)

    def aa(self, _log):
        upstream = self.peers / "awfy"
        source_check(upstream, PINS["awfy"])
        tools = self.out / "toolchain.json"
        directory = self.out / "awfy"
        directory.mkdir()
        build.hirsel(argparse.Namespace(out=directory, artifacts=tools, upstream=upstream,
                                        env=self.build_env, hirsel_entries=("harness",)))

    def game(self, log):
        game = self.peers / "benchmarks-game"
        git(game, "rev-parse", "--verify", f"{GAME_REV}^{{commit}}")
        goose = self.peers / "goose"
        source_check(goose, PINS["goose"])
        tools = receipt.read(self.out / "toolchain.json")
        for command in (["cmake", "-S", goose, "-B", self.out / "goose-build", "-DCMAKE_BUILD_TYPE=Release"],
                        ["cmake", "--build", self.out / "goose-build", "--parallel", "4", "--target", "goose"],
                        [*self.scripts["game-build"], "--hirsel", tools["compiler"], "--runtime", tools["runtime"]]):
            subprocess.run(command, cwd=ROOT, env=self.build_env, stdout=log, stderr=log, check=True)
