"""Validate nightly size rows and diagnose archived ELF growth."""
import argparse
import json
from pathlib import Path
import re
import subprocess

import awfy_measure
from board_baseline import rows_by_label
from build import ROOT
import elf_census

SIZE_ROW = "AWFY original-14 harness"
SIZE_IDENTITY = ("strip_version", "strip_flags", "verified_workloads", "pins")
# DECISIONS.md#2026-11-30-runtime-crate-split-size-cap
RUNTIME_SPLIT_SIZE_CAP = 513_520
# Checkbox release text plus the larger of 1 KiB and 0.5% per module.
STORE_TEXT_BUDGETS = {
    "capture": 14_140,
    "catalog": 34_745,
    "directory_blocks": 59_458,
    "format": 162_119,
    "head_directory": 83_336,
    "history": 202_733,
    "host_stream": 71_974,
    "indexes": 68_660,
    "journal": 105_533,
    "main": 1_024,
    "maintenance": 68_082,
    "manifest": 652_204,
    "object_writer": 413_689,
    "pager": 609_228,
    "pages": 123_841,
    "read": 340_753,
    "status": 1_024,
    "store": 2_490_365,
    "transfer": 228_238,
    "txn": 509_227,
    "types": 12_944,
}


def check_store_text_budgets(modules, declared_modules):
    budgets = STORE_TEXT_BUDGETS
    missing = (declared_modules | modules.keys()) - budgets.keys()
    violations = [f"{name}: missing budget" for name in sorted(missing)]
    violations += [f"{name}: {size:,} B exceeds {budgets[name]:,} B"
                   for name, size in modules.items() if name in budgets and size > budgets[name]]
    if violations:
        raise ValueError("Checkbox Store linked text budgets\n" + "\n".join(violations))


def build_checkbox(checkbox, compiler, out, *, prefix, flags, env):
    with (out / "build.json").open("wb") as log:
        binary = checkbox.build(compiler, out, prefix=prefix, flags=flags, env=env, stdout=log)
    debug_files = sorted((binary.parent / ".hirsel-debug").glob("*.debug"))
    if len(debug_files) != 1:
        raise ValueError(f"{binary}: expected one detached debug file, got {len(debug_files)}")
    dwarf = subprocess.check_output(["readelf", "--debug-dump=info", debug_files[0]], text=True)
    with subprocess.Popen(["nm", "-S", "-n", binary], stdout=subprocess.PIPE, text=True) as symbols:
        modules = elf_census.source_text_bytes(symbols.stdout, dwarf, "store@1")
        if symbols.wait():
            raise ValueError(f"{binary}: nm failed")
    binary.with_name("store-text-by-module.json").write_text(json.dumps(modules, indent=2) + "\n")
    manifest = ROOT / "core/programs/store/hirsel.hcfg"
    package = json.loads(subprocess.check_output(
        [compiler, "config", "export", manifest, "--json"], env=env))["value"]
    check_store_text_budgets(modules, {module for _, module in package["sources"]})
    return binary


def size_changes(reference, candidate, *, sides=None):
    previous_measurement = reference.get("size_measurement", {})
    current_measurement = candidate.get("size_measurement", {})
    for field in SIZE_IDENTITY:
        previous = previous_measurement.get(field)
        if not previous or previous != current_measurement.get(field):
            raise ValueError(f"size identity differs: {field}")
    left, right = (rows_by_label(report)["Size", SIZE_ROW] for report in (reference, candidate))
    changes = []
    for side in awfy_measure.SIDES if sides is None else sides:
        previous, current = (row["samples"][side] for row in (left, right))
        for sample in (previous, current):
            if (sample["status"] != "ok" or type(sample["bytes"]) is not int or sample["bytes"] <= 0
                    or not all(re.fullmatch("[a-f0-9]{64}", sample[field])
                               for field in ("image_sha256", "binary_sha256"))):
                raise ValueError(f"{side} lacks a verified size sample")
        before, after = previous["bytes"], current["bytes"]
        if previous["image_sha256"] == current["image_sha256"] and before != after:
            raise ValueError(f"{side} has inconsistent byte counts for the same stripped image")
        changes.append((side, before, after))
    return changes


def check_runtime_split(reference, candidate):
    for field in ("flags", "manifest_sha256", "workload_sources_sha256", "std_sha256", "clang_sha256"):
        before = reference.get("provenance", {}).get(field)
        if not before or before != candidate.get("provenance", {}).get(field):
            raise ValueError(f"split size provenance differs: {field}")
    [(_, before, after)] = size_changes(reference, candidate, sides=("hirsel",))
    verified = candidate["size_measurement"]["verified_workloads"]
    if sorted(verified) != sorted(awfy_measure.EXPECTED["AWFY original"]):
        raise ValueError("split size receipt must verify all 14 original AWFY workloads")
    summary = f"AWFY stripped: {before:,} -> {after:,} B ({after - before:+,} B)"
    if after > before or after > RUNTIME_SPLIT_SIZE_CAP:
        raise ValueError(f"{summary}. Candidate must be at most its parent and {RUNTIME_SPLIT_SIZE_CAP:,} B.")
    return summary


def size_census(baseline, candidate, reference, report, side):
    baseline_dir = baseline.parent
    if baseline.name != "board.json":
        # A promoted receipt is copied without its workload logs or binaries.
        bounce = rows_by_label(reference)["AWFY original", "Bounce"]["samples"][side]
        baseline_dir = Path(bounce["directory"]).parents[2]
    archives = [path / "awfy" / f"{side}-harness" for path in (baseline_dir, candidate.parent)]
    result = elf_census.census(*archives)
    for name, board in (("baseline", reference), ("candidate", report)):
        sample = rows_by_label(board)["Size", SIZE_ROW]["samples"][side]
        image = result[name]
        if (image["unstripped"]["sha256"] != sample["binary_sha256"]
                or image["stripped"]["sha256"] != sample["image_sha256"]
                or image["stripped"]["file_bytes"] != sample["bytes"]):
            raise ValueError(f"{name} archived ELF does not match its size sample")
    return elf_census.largest_deltas(result)


def census_markdown(census):
    lines = ["", "### Hirsel size failure ELF census", ""]
    if "error" in census:
        return lines + [f"Unavailable ({census['error']})."]
    lines += ["Largest stripped section deltas:", ""]
    lines += [f"- `{row['section']}` {row['bytes']:+,} B" for row in census["sections"]]
    lines += ["", "Largest file-backed symbol deltas (unstripped):", ""]
    lines += [f"- `{row['symbol']}` in `{row['section']}` {row['bytes']:+,} B"
              for row in census["symbols"]]
    return lines


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Check a matched pair of AWFY runtime split size receipts.")
    parser.add_argument("parent", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    try:
        print(check_runtime_split(json.loads(args.parent.read_text()), json.loads(args.candidate.read_text())))
    except (ValueError, KeyError, OSError) as error:
        parser.exit(1, f"{error}\n")
