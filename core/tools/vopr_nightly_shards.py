"""Split the nightly VOPR across hosted shards and join their evidence into one night.

`.github/workflows/vopr.yml` runs `tools/nightly-vopr.sh shard` once per shard
and `tools/nightly-vopr.sh verdict` once after them. This module holds the
parts of both that are not shell:

- `slice` picks a shard's laws: law j of the inventory goes to shard
  (j + day of year) % shards, so a law changes shard, and runner, every night.
- `pack` makes a shard's night directory self-contained before upload: its
  manifest keeps the recording build of each law with a retained tape, copied
  beside it, and no other machine path.
- `verdict` joins the shards' directories into one night and writes its
  receipt with every gate of a single-machine night (core/tools/vopr_nightly_receipt.py).
- `history` keeps every night's failure groups, newest last, for the next
  night's reds-first replay and for each group's `new` flag.
"""

import argparse
from datetime import date
import json
from pathlib import Path
import shutil
import sys

from sim_campaign import CANARY
from vopr_failure_groups import result_rows
from vopr_nightly_receipt import finish

# A night's phase is its earliest shard's: a later phase means more evidence.
PHASES = ("build", "shard-lost", "inventory", "prepare", "sweep-not-run", "sweep-failed", "finished")
# Evidence that one shard writes for the whole night.
CONTROLS = ("negative.jsonl", "cross-build.jsonl", "ace.json", "second-witness.jsonl",
            "runner-events-witness.jsonl", "cross-build-stage")


def shard_laws(listed, shard, shards, day):
    laws = [law for law in listed if law != CANARY]
    return [law for index, law in enumerate(laws) if (index + day) % shards == shard]


def pack(run, manifest):
    """Rewrite `manifest` into `run/manifest.json` with run-relative recordings."""
    taped = {row["law"] for batch in run.glob("*.jsonl.gz") for row in result_rows(batch) if "sem8_tape" in row}
    entries = []
    for index, prepared in enumerate(json.loads(manifest.read_text())):
        entry = {key: value for key, value in prepared.items() if key not in ("executable", "recording", "coverage")}
        if entry["law"] in taped:
            (run / "recordings").mkdir(exist_ok=True)
            shutil.copy2(manifest.parent / prepared["recording"], run / "recordings" / str(index))
            entry["recording"] = f"recordings/{index}"
        entries.append(entry)
    (run / "manifest.json").write_text(json.dumps(entries, indent=2) + "\n")


def copy(source, target):
    if target.exists():
        raise ValueError(f"two shards wrote {target.name}")
    (shutil.copytree if source.is_dir() else shutil.copy2)(source, target)


def join(night, directories, shards):
    """Join the shards' directories into `night`; return the night's phase and status."""
    states = {}
    inventory = {}
    declarations = {}
    entries = {}
    for directory in directories:
        if not (directory / "shard.json").is_file():
            # A shard stopped before its end (a job timeout): its evidence is incomplete.
            print(f"{directory}: no shard state; the shard is lost", file=sys.stderr)
            continue
        state = json.loads((directory / "shard.json").read_text())
        shard = state["shard"]
        if shard in states or not 0 <= shard < shards:
            raise ValueError(f"{directory}: unexpected shard {shard}")
        states[shard] = state
        tag = f"s{shard}"
        for path in sorted(directory.iterdir()):
            name = path.name
            if name.endswith(".jsonl.gz") or name.endswith(".tapes") and name != "reds-first.tapes":
                copy(path, night / name)
            elif name in CONTROLS:
                copy(path, night / name)
            elif name in ("prepare.jsonl", "reds-first.jsonl"):
                with (night / name).open("a") as joined:
                    joined.write(path.read_text())
            elif name in ("prepared", "coverage", "recordings", "reds-first.tapes"):
                copy(path, night / name / tag)
                if name == "recordings":
                    # Workflow artifacts drop the mode; a replay hint runs these.
                    for recording in (night / name / tag).iterdir():
                        recording.chmod(0o755)
            elif name == "inventory":
                inventory.update(dict.fromkeys(path.read_text().splitlines()))
            elif name == "probe-declarations.json":
                declarations.update(json.loads(path.read_text()))
            elif name == "focused":
                (night / name).touch()
            elif name == "manifest.json":
                for entry in json.loads(path.read_text()):
                    if "recording" in entry:
                        entry["recording"] = f"{Path(entry['recording']).parent}/{tag}/{Path(entry['recording']).name}"
                    if entry["law"] in entries and entry["law"] != CANARY:
                        raise ValueError(f"{entry['law']} ran on two shards")
                    entries.setdefault(entry["law"], entry)
    if inventory:
        (night / "inventory").write_text("".join(f"{law}\n" for law in inventory))
    if declarations:
        (night / "probe-declarations.json").write_text(json.dumps(declarations) + "\n")
    if entries:
        (night / "manifest.json").write_text(json.dumps(list(entries.values()), indent=2) + "\n")
    (night / "shards.json").write_text(json.dumps([states.get(shard) for shard in range(shards)]) + "\n")
    phase, status = "finished", 0
    for shard in range(shards):
        state = states.get(shard, {"phase": "shard-lost", "status": 2})
        if PHASES.index(state["phase"]) < PHASES.index(phase):
            phase = state["phase"]
        status = status or state["status"]
    return phase, status


def verdict(night, directories, shards, commit, build_log, built):
    night.mkdir()
    if build_log is not None and build_log.is_file():
        shutil.copy2(build_log, night / "build.log")
    try:
        phase, status = join(night, directories, shards) if built else ("build", 2)
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f"{night}: could not join the shards: {error}", file=sys.stderr)
        phase, status = "shard-lost", 2
    return finish(night, night / "manifest.json", commit, phase, status, night)


def history(previous, tonight, night):
    """Every earlier group sample and tonight's, one per (group, seed), newest last."""
    entries = {}
    for path, name in ((previous, None), (tonight, night)):
        if path.is_file():
            for line in path.read_text().splitlines():
                entry = json.loads(line)
                if name is not None:
                    entry["night"] = name
                key = json.dumps([entry["group"], entry.get("seed")])
                entries.pop(key, None)
                entries[key] = entry
    return "".join(json.dumps(entry) + "\n" for entry in entries.values())


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    picked = commands.add_parser("slice", help="print one shard's laws")
    picked.add_argument("listed", type=Path, help="sim_campaign.py --list output")
    picked.add_argument("night", help="the night's date, YYYY-MM-DD")
    picked.add_argument("shard", type=int)
    picked.add_argument("shards", type=int)
    picked.add_argument("--inventory", type=Path, required=True,
                        help="write the shard's inventory, its laws and the canary, here if it has a law")
    packed = commands.add_parser("pack", help="make a shard's night directory self-contained")
    packed.add_argument("run", type=Path)
    packed.add_argument("manifest", type=Path, help="the shard's prepared manifest")
    joined = commands.add_parser("verdict", help="join the shards and write the night's receipt")
    joined.add_argument("night", type=Path)
    joined.add_argument("shards", type=int)
    joined.add_argument("commit")
    joined.add_argument("directories", type=Path, nargs="*", help="the shards' uploaded directories")
    joined.add_argument("--build-log", type=Path)
    joined.add_argument("--build-failed", action="store_true")
    kept = commands.add_parser("history", help="print the failure history after tonight")
    kept.add_argument("previous", type=Path)
    kept.add_argument("tonight", type=Path)
    kept.add_argument("night")
    args = parser.parse_args()
    if args.command == "slice":
        day = date.fromisoformat(args.night).timetuple().tm_yday
        laws = shard_laws(args.listed.read_text().splitlines(), args.shard, args.shards, day)
        if laws:
            args.inventory.write_text("".join(f"{law}\n" for law in [*laws, CANARY]))
        sys.stdout.write("".join(f"{law}\n" for law in laws))
        return 0
    if args.command == "pack":
        pack(args.run, args.manifest)
        return 0
    if args.command == "history":
        sys.stdout.write(history(args.previous, args.tonight, args.night))
        return 0
    return verdict(args.night, args.directories, args.shards, args.commit, args.build_log,
                   not args.build_failed)


if __name__ == "__main__":
    sys.exit(main())
