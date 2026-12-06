"""Validate the shared LLVM pin before selecting any record."""
from pathlib import Path
import re
import sys


# Records of the form `<key> <sha256> <size> <asset>`: built or retained binaries fetched by digest.
ASSETS = frozenset({
    "bootstrap_llvm", "bootstrap_llvm_aarch64", "static_lld_aarch64", "bolt_tools", "bolt_tools_aarch64",
    "static_lld", "engine_llvm", "engine_llvm_aarch64",
    "engine_llvm_guard_xml_aarch64", "engine_llvm_guard_z3_aarch64",
    "darwin_llvm", "darwin_clang", "engine_llvm_guard_deb", "engine_llvm_guard_deb_aarch64",
})


def parse_lock(text: str) -> dict[str, list[str]]:
    assets = ASSETS
    scalars = {
        "llvm_version", "llvm_sys_version", "llvm_sys_checksum", "prefix", "shared_library",
        "release_tag", "release_commit", "source_url", "source_sha256", "asset_pool",
        "engine_llvm_guard", "engine_llvm_guard_aarch64", "engine_llvm_guard_source",
    }
    known = assets | scalars | {"targets"}
    records = {}
    for number, line in enumerate(text.splitlines(), 1):
        fields = line.split("#", 1)[0].split()
        if not fields:
            continue
        key, *values = fields
        where = f"llvm-23.lock:{number}"
        if key not in known:
            raise SystemExit(f"{where}: unknown record {key!r}")
        if key in records:
            raise SystemExit(f"{where}: duplicate record {key!r}")
        if key in assets:
            if (len(values) != 3 or not re.fullmatch(r"[0-9a-f]{64}", values[0])
                    or not re.fullmatch(r"[1-9][0-9]*", values[1])):
                raise SystemExit(f"{where}: {key!r} needs a SHA-256, positive byte size and asset location")
            location = values[2]
            if key == "darwin_clang":
                if not location.startswith("https://"):
                    raise SystemExit(f"{where}: {key!r} needs an HTTPS asset URL")
            elif "/" in location or location in {".", ".."}:
                raise SystemExit(f"{where}: {key!r} needs an asset filename")
        elif not values or (key in scalars and len(values) != 1):
            raise SystemExit(f"{where}: invalid value for {key!r}")
        records[key] = values
    if missing := known - records.keys():
        raise SystemExit(f"llvm-23.lock: missing records: {', '.join(sorted(missing))}")
    return records


if __name__ == "__main__":
    for key, values in parse_lock(Path(sys.argv[1]).read_text(encoding="utf-8")).items():
        print(key, *values)
