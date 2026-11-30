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
