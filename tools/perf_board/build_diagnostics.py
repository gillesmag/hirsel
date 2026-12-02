"""Select measured Buck phases from the shared build event log."""
from pathlib import Path
import sys

from perf_board import wire

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "buck2"))
from event_logs import commands


BUILD_PHASES = {
    ("hirsel-core-driver", "rustc", "rlib [pic]"): "driver",
    ("toolchain-packages", "toolchain_packages", ""): "packing",
    ("hirsel-toolchain", "toolchain_bundle", ""): "bundle",
}


def observe(log):
    observed = {}
    for command in commands([log]):
        stem = BUILD_PHASES.get((command["target"], command["category"], command["phase"]))
        if stem is None:
            continue
        if stem in observed and command["cached"]:
            continue
        if stem in observed:
            # The log can carry an original cache receipt and a fresh execution.
            # Exact repeated action metadata is already deduplicated by commands().
            wire.require(observed[stem]["cached"], f"ambiguous action for {stem}")
        observed[stem] = command
    return observed


def classify(observed):
    """Partition expected build actions into measured, cached, failed, and absent sets."""
    executed, cached, failed, absent = [], [], [], []
    for stem in sorted(BUILD_PHASES.values()):
        command = observed.get(stem)
        if command is None:
            absent.append(stem)
        elif command["failed"]:
            failed.append(stem)
        elif command["cached"]:
            cached.append(stem)
        else:
            executed.append(stem)
    return {"executed": executed, "cached": cached, "failed": failed, "absent": absent}
