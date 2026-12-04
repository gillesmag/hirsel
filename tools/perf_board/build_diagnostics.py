"""Select measured Buck phases from the shared build event log."""
import json
from pathlib import Path
import sys

from perf_board import wire

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "buck2"))
from event_logs import commands


BUILD_PHASES = ("driver", "packing", "bundle")
PACKAGE_TARGET = "toolchain-package-"


def action_groups(graph):
    """Read the exact package action inventory from the build's configured targets."""
    prefix = "root//:" + PACKAGE_TARGET
    names = sorted({label.split(" ", 1)[0].removeprefix(prefix)
                    for label in graph if label.startswith(prefix)})
    return {
        "driver": (("hirsel-core-driver", "rustc", "rlib [pic]"),),
        "packing": tuple((PACKAGE_TARGET + name, "toolchain_packages", name) for name in names),
        "bundle": (("hirsel-toolchain", "toolchain_bundle", ""),),
    }


def observe(log, groups):
    expected = {key: stem for stem, keys in groups.items() for key in keys}
    observed = {stem: {} for stem in groups}
    for command in commands([log]):
        target = command["target"]
        stem = expected.get((target, command["category"], command["phase"]))
        if stem is None:
            continue
        records = observed[stem]
        if target in records:
            if command["cached"]:
                continue
            # The log can carry an original cache receipt and a fresh execution.
            # Exact repeated action metadata is already deduplicated by commands().
            wire.require(records[target]["cached"], f"ambiguous action for {target}")
        records[target] = command
    return observed


def classify(observed, groups):
    """Partition expected build actions into measured, cached, failed, and absent sets."""
    executed, cached, failed, absent = [], [], [], []
    for stem in sorted(groups):
        records = observed[stem]
        if any(command["failed"] for command in records.values()):
            failed.append(stem)
        elif not records or len(records) != len(groups[stem]):
            absent.append(stem)
        elif all(command["cached"] for command in records.values()):
            cached.append(stem)
        else:
            executed.append(stem)
    return {"executed": executed, "cached": cached, "failed": failed, "absent": absent}


def read(log):
    groups = action_groups(json.loads(log.with_name("execution-platforms.json").read_bytes()))
    observed = observe(log, groups)
    return groups, observed, classify(observed, groups)
