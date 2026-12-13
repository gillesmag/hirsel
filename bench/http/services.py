"""Sweep fixed offered rates and run the continuous HTTP service soaks."""

import argparse
from contextlib import contextmanager
import http.client
import json
import math
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sys
import tempfile
import time

from b1 import ALLOWED_CPUS, ready_line, stop
from allocations import COUNT_ENV, read_count

SERVERS = ("hirsel", "axum", "go")
ROUTES = ("plaintext", "json", "store")
SOAK_ROUTES = ("plaintext", "store")
TAIL_LEVELS = (50, 90)
TAIL_SECONDS = 30
MIN_TAIL_REQUESTS = 5000
LATENCIES = (("p50", "P50NS"), ("p99", "P99NS"), ("p99.9", "P999NS"), ("max", "MaxNS"))
# The opt-in route replies with BULK_SIZE precomputed bytes, more than any server's writer buffer.
BULK_ROUTES = ("bulk",)
BULK_SIZE = 100_000
# A knee whose generator used more CPU than this may be the generator's ceiling.
MAX_CLIENT_CPU = 0.8


def bulk_body():
    return bytes(33 + i * 2654435761 // 65536 % 94 for i in range(BULK_SIZE))


class ServiceSet:
    def __init__(self, artifacts, out, server_cpu, client_cpu, connections, bulk=False):
        self.artifacts = artifacts
        self.loader = artifacts / "load"
        self.hirsel_db = artifacts / "hirsel-db"
        self.out = out
        self.server_cpu = server_cpu
        self.client_cpu = client_cpu
        self.connections = connections
        self.bulk = bulk

    @contextmanager
    def server(self, name, label, soak):
        with tempfile.TemporaryDirectory(prefix="service-", dir=self.hirsel_db.parent) as scratch:
            scratch = Path(scratch)
            argv = ["taskset", "-c", str(self.server_cpu),
                    str(self.artifacts / (f"{name}-allocations" if soak else name))]
            env = os.environ.copy()
            if name == "hirsel":
                self.hirsel_db.mkdir()
            else:
                argv.append(str(scratch / "counter.sqlite"))
            if self.bulk:
                argv.append("--bulk")
            c_count = scratch / "c-count"
            go_count = scratch / "go-count" if name == "go" and soak else None
            if soak:
                env[COUNT_ENV] = str(c_count)
            if go_count is not None:
                env["HTTP_BENCH_GO_ALLOC"] = str(go_count)
            with (self.out / f"{label}.stderr").open("wb") as errors:
                process = subprocess.Popen(argv, env=env, stdout=subprocess.PIPE, stderr=errors)
                try:
                    port = ready_line(process.stdout)
                    yield process, port, c_count, go_count
                finally:
                    stop(process)
                    process.stdout.close()
                    if name == "hirsel":
                        shutil.rmtree(self.hirsel_db)

    def probe(self, name, soak=False):
        label = f"{name}-allocations-probe" if soak else f"{name}-probe"
        with self.server(name, label, soak) as (_, port, c_count, go_count):
            before = allocations(c_count, go_count) if soak else None
            client = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            try:
                expected = [("plaintext", 200, "text/plain", b"Hello, world"),
                            ("json", 200, "application/json", b'{"message":"Hello, world"}'),
                            ("store", 200, "text/plain", b"1"), ("store", 200, "text/plain", b"2"),
                            # Default runs neither build nor serve the bulk body.
                            ("bulk", 200, "application/octet-stream", bulk_body()) if self.bulk
                            else ("bulk", 404, None, None)]
                for route, *wanted in expected:
                    client.request("GET", f"/{route}")
                    reply = client.getresponse()
                    body = reply.read()
                    observed = [reply.status, reply.getheader("Content-Type"), body]
                    if observed[0] != wanted[0] or (wanted[0] == 200 and observed != wanted):
                        raise ValueError(f"{name} /{route} replied {reply.status} "
                                         f"{observed[1]!r} with {len(body)} bytes")
            finally:
                client.close()
            if soak and allocations(c_count, go_count) < before:
                raise RuntimeError(f"{name} allocation counter went backwards")

    def trial(self, name, route, rate, seconds, label, soak=False):
        print(f"{name} {route} {label}", flush=True, file=sys.stderr)
        with self.server(name, label, soak) as (server, port, c_count, go_count):
            command = ["taskset", "-c", str(self.client_cpu), str(self.loader),
                       "--address", f"127.0.0.1:{port}", "--route", route, "--rate", str(rate),
                       "--seconds", str(seconds), "--connections", str(self.connections)]
            with (self.out / f"{label}.load.stderr").open("wb") as errors:
                load = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=errors, text=True)
                memory = []
                try:
                    if soak:
                        memory = soak_minutes(load, server, seconds, c_count, go_count)
                    stdout, _ = load.communicate()
                    if load.returncode or server.poll() is not None:
                        raise RuntimeError(f"{label} exited early, see its stderr logs")
                finally:
                    stop(load)
                    load.stdout.close()
            row = json.loads(stdout)
            row["Seconds"] = seconds
            row["Rate"] = rate
            row["Memory"] = memory
            (self.out / f"{label}.json").write_text(json.dumps(row) + "\n")
            return row

    def sweep(self, name, route, low_rate, max_rate, dwell, tail, replay=None):
        def sweep_trial(rate):
            return self.trial(name, route, rate, dwell, f"{name}-{route}-sweep-{rate}")

        baseline = sweep_trial(low_rate)
        while not healthy(baseline) and low_rate > 1:
            low_rate //= 2
            baseline = sweep_trial(low_rate)
        if not healthy(baseline):
            raise RuntimeError(f"{name} {route} has no healthy low rate")
        low, high = low_rate, min(max_rate, low_rate * 2)
        knee = baseline
        while high > low:
            row = sweep_trial(high)
            if not healthy(row) or row["P99NS"] > 3 * baseline["P99NS"]:
                break
            low, knee = high, row
            high = min(max_rate, high * 2)
        if low == high:
            raise RuntimeError(f"{name} {route} knee exceeds the sweep range")
        while high > low * 1.10 and high - low > 1:
            rate = (low + high) // 2
            row = sweep_trial(rate)
            if healthy(row) and row["P99NS"] <= 3 * baseline["P99NS"]:
                low, knee = rate, row
            else:
                high = rate
        tails = {}
        for level in TAIL_LEVELS:
            if replay is None:
                rate = max(1, low * level // 100)
                duration = max(tail, math.ceil(MIN_TAIL_REQUESTS / rate))
            else:
                rate, duration = replay[str(level)]["Rate"], replay[str(level)]["Seconds"]
            row = self.trial(name, route, rate, duration, f"{name}-{route}-{level}pct")
            if not healthy(row):
                row["Censored"] = True
            tails[level] = row
        return {"knee": knee, "tails": tails}


def replay_rates(knees, routes=ROUTES):
    expected = {f"{server}/{route}" for route in routes for server in SERVERS}
    if set(knees) != expected:
        raise ValueError(f"HTTP replay requires all {len(expected)} server and route pairs")
    plan = {}
    for pair, row in knees.items():
        tails = row["tails"]
        if set(tails) != {str(level) for level in TAIL_LEVELS}:
            raise ValueError(f"HTTP replay requires both tail levels for {pair}")
        plan[pair] = {"tails": {}}
        for level, trial in tails.items():
            rate, seconds = trial["Rate"], trial["Seconds"]
            if (type(rate) is not int or not 1 <= rate <= 131072 or type(seconds) is not int
                    or seconds < max(TAIL_SECONDS, math.ceil(MIN_TAIL_REQUESTS / rate))):
                raise ValueError(f"invalid offered rate or duration for {pair} at {level}%")
            plan[pair]["tails"][level] = {"Rate": rate, "Seconds": seconds}
    return plan


def healthy(row):
    return (row["Offered"] > 0 and row["Offered"] == row["Rate"] * row["Seconds"]
            and row["Completed"] == row["Offered"]
            and row["OnTime"] >= 0.99 * row["Offered"] and not row["Dropped"] and not row["Failed"])


def read_rss(process):
    values = {}
    for line in Path(f"/proc/{process.pid}/status").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in ("VmHWM", "VmRSS"):
            values[key] = int(value.split()[0])
    return values["VmHWM"], values["VmRSS"]


def allocations(c_count, go_count):
    count = read_count(c_count)
    return count + (int(go_count.read_bytes()) if go_count is not None else 0)


def soak_minutes(load, server, seconds, c_count, go_count):
    start = time.monotonic()
    last_time = time.monotonic()
    last_count = allocations(c_count, go_count)
    samples = []
    for minute in range(1, seconds // 60 + 1):
        at = start + minute * 60
        while (delay := at - time.monotonic()) > 0:
            if load.poll() is not None:
                raise RuntimeError("load generator exited during the soak")
            time.sleep(min(delay, 5))
        now = time.monotonic()
        peak, current = read_rss(server)
        count = allocations(c_count, go_count)
        if count < last_count:
            raise RuntimeError("nonmonotonic allocation counter")
        samples.append({"peak": peak, "rss": current, "allocation_rate": (count - last_count) / (now - last_time)})
        last_time, last_count = now, count
    return samples


def relative(left, right):
    return f"{left / right:.2f}×" if right else "—"


def generator_bound(knees):
    return any(knee["ClientCPU"] > MAX_CLIENT_CPU for knee in knees)


def latency_table(rows, routes=ROUTES, headroom=False):
    print("| Route | Offered load | Metric | Hirsel / Hyper+Axum | Hirsel / Go |")
    print("| --- | --- | --- | ---: | ---: |")
    for route in routes:
        left, axum, go = (rows[name, route] for name in SERVERS)
        knees = [row["knee"] for row in (left, axum, go)]
        spare = [1 - knee["ClientCPU"] for knee in knees]
        if headroom and generator_bound(knees):
            ratios = ["generator-bound"] * 2
        else:
            ratios = [relative(knees[0]["OnTime"] / knees[0]["Seconds"],
                               baseline["OnTime"] / baseline["Seconds"]) for baseline in knees[1:]]
        print(f"| {route} | Knee | Throughput | {' | '.join(ratios)} |")
        if headroom:
            print(f"| {route} | Knee | Generator CPU headroom (Hirsel, Hyper+Axum, Go) | "
                  f"{', '.join(f'{share:.0%}' for share in spare)} | |")
        for level in (50, 90):
            for label, key in LATENCIES:
                data = [row["tails"][level] for row in (left, axum, go)]
                ratios = ["censored" if data[0].get("Censored") or base.get("Censored")
                          else relative(data[0][key], base[key]) for base in data[1:]]
                print(f"| {route} | {level}% of knee | {label} | {' | '.join(ratios)} |")


def soak_table(rows, out):
    print("| Route | Metric | Hirsel / Hyper+Axum | Hirsel / Go |")
    print("| --- | --- | ---: | ---: |")
    per_minute = ["route\tminute\tmetric\tHirsel/Axum\tHirsel/Go"]
    for route in SOAK_ROUTES:
        frames = [rows[name, route]["Memory"] for name in SERVERS]
        if not all(healthy(rows[name, route]) for name in SERVERS):
            print(f"| {route} | Soak completion | censored | censored |")
        for key, metric in (("peak", "Peak RSS"), ("rss", "Current RSS"),
                            ("allocation_rate", "Allocations per second")):
            for minute, (hirsel, axum, go) in enumerate(zip(*frames, strict=True), 1):
                per_minute.append("\t".join([route, str(minute), key,
                                             relative(hirsel[key], axum[key]),
                                             relative(hirsel[key], go[key])]))
            if key == "rss":
                continue
            aggregate = max if key == "peak" else median
            hirsel, axum, go = (aggregate(row[key] for row in samples) for samples in frames)
            print(f"| {route} | {metric} | {relative(hirsel, axum)} | {relative(hirsel, go)} |")
        for name, samples in zip(SERVERS, frames, strict=True):
            span = len(samples) // 3
            if span:
                growth = median(s["rss"] for s in samples[-span:]) / median(s["rss"] for s in samples[:span])
                print(f"\n{route} {name} resident memory last / first third {growth:.2f}×"
                      + (" (growth)" if growth > 1.05 else ""))
    (out / "soak-ratios.tsv").write_text("\n".join(per_minute) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--server-cpu", type=int, default=0)
    parser.add_argument("--client-cpu", type=int, default=1)
    parser.add_argument("--connections", type=int, default=64)
    parser.add_argument("--dwell", type=int, default=8)
    parser.add_argument("--tail-seconds", type=int, default=TAIL_SECONDS)
    parser.add_argument("--replay", type=Path, help="reference knee-tail offered rates and durations")
    parser.add_argument("--minimum-rate", type=int, default=128)
    parser.add_argument("--maximum-rate", type=int, default=131072)
    parser.add_argument("--soak-seconds", type=int, default=7200)
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--bulk", action="store_true", help="sweep only the opt-in bulk route, without soaks")
    args = parser.parse_args()
    pair = {args.server_cpu, args.client_cpu}
    if len(pair) != 2 or not pair <= (ALLOWED_CPUS & os.sched_getaffinity(0)):
        parser.error("select two distinct inherited CPUs within 0-11 or 16-27")
    if not 0 <= args.soak_seconds <= 7200 or args.soak_seconds % 60:
        parser.error("soak must be zero or a whole number of minutes up to two hours")
    try:
        routes = BULK_ROUTES if args.bulk else ROUTES
        replay = replay_rates(json.loads(args.replay.read_text()), routes) if args.replay else {}
    except (OSError, KeyError, ValueError, TypeError) as error:
        parser.error(str(error))
    artifacts = args.artifacts.resolve()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    service = ServiceSet(artifacts, out,
                         args.server_cpu, args.client_cpu, args.connections, args.bulk)
    for name in SERVERS:
        service.probe(name)
    if args.check:
        if not args.bulk:
            for name in SERVERS:
                service.probe(name, soak=True)
        return
    knees = {(name, route): service.sweep(name, route, args.minimum_rate, args.maximum_rate,
                                         args.dwell, args.tail_seconds, replay.get(f"{name}/{route}", {}).get("tails"))
             for route in routes for name in SERVERS}
    (out / ("bulk-knees.json" if args.bulk else "knees.json")).write_text(
        json.dumps({f"{name}/{route}": data for (name, route), data in knees.items()}, indent=2) + "\n")
    latency_table(knees, routes, headroom=args.bulk)
    if args.soak_seconds and not args.bulk:
        soaks = {}
        for route in SOAK_ROUTES:
            for name in SERVERS:
                rate = max(1, knees[name, route]["knee"]["Rate"] * 70 // 100)
                soaks[name, route] = service.trial(name, route, rate, args.soak_seconds,
                                                 f"{name}-{route}-soak", soak=True)
        print()
        soak_table(soaks, out)


if __name__ == "__main__":
    main()
