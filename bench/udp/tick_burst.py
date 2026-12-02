"""Gate the tick-aligned game load: 254 clients each send one datagram per 120 Hz tick.

Every tick's burst must drain with zero kernel drops at the load's configured receive
buffer (load.hirsel TICK_RECV_BYTES). Linux only. Prints one JSON row and exits nonzero
when a datagram is lost.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import time

from receive_mode import child, clock_schedule, port_number, ready, result

CLIENTS = 254
TICK_NS = 1_000_000_000 // 120


def udp_counters():
    """The host's UDP receive-error counters, which count every kernel drop of a datagram."""
    names, values = [line.split()[1:] for line in Path("/proc/net/snmp").read_text().splitlines()
                     if line.startswith("Udp:")]
    counters = dict(zip(names, map(int, values), strict=True))
    return {key: counters[key] for key in ("InErrors", "RcvbufErrors")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("load", type=Path)
    parser.add_argument("flows", type=Path)
    parser.add_argument("--ticks", type=int, default=600, help="ticks to send (600 is 5 s)")
    args = parser.parse_args()
    if not sys.platform.startswith("linux"):
        parser.error("the tick gate measures Linux kernel drops")
    port = port_number()
    start = time.monotonic_ns() + 300_000_000
    stop = start + args.ticks * TICK_NS + 100_000_000
    env = os.environ | {"HIRSEL_UDP_MEASURE_CLOCK": "1"}
    env.pop("HIRSEL_UNTIED", None)
    pipes = {"stdout": subprocess.PIPE, "stderr": subprocess.PIPE, "text": True}
    processes = []
    try:
        rx = child("17", args.load, "tick", port, env=env, stdin=subprocess.PIPE, **pipes)
        processes.append(rx)
        clock_schedule(rx, stop)
        ready(rx)
        before = udp_counters()
        tx = child("16", args.flows, "tick", port, start, args.ticks, env=env, **pipes)
        processes.append(tx)
        ready(tx)
        sent_rows, _ = result(tx)
        receive_rows, _ = result(rx)
        after = udp_counters()
    finally:
        for process in processes:
            if process.poll() is None:
                process.terminate()
                process.wait(timeout=5)
    sent = int(sent_rows[-1].split()[1])
    ticks = [list(map(int, row.split()[1:])) for row in receive_rows if row.startswith("TICK ")]
    if sent != CLIENTS * args.ticks or len(ticks) != 1:
        raise RuntimeError(f"invalid tick run: sent {sent}, receiver {receive_rows}")
    delivered, drain_p99_ns, drain_max_ns = ticks[0]
    kernel = {key: after[key] - before[key] for key in after}
    row = dict(clients=CLIENTS, ticks=args.ticks, sent=sent, delivered=delivered,
               lost=sent - delivered, kernel_drops=kernel["RcvbufErrors"],
               kernel_in_errors=kernel["InErrors"], drain_p99_ns=drain_p99_ns,
               drain_max_ns=drain_max_ns)
    print(json.dumps(row))
    if row["lost"] or row["kernel_drops"] or row["kernel_in_errors"]:
        sys.exit(1)


if __name__ == "__main__":
    main()
