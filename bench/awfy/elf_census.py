"""File bytes and symbol ownership for paired release ELF images."""
from collections import Counter
import json
from pathlib import Path
import re
import subprocess
import tempfile

from build import sha256

STRIP_FLAGS = ("--strip-all", "-R", ".comment")
RELOCATIONS = {"SHT_REL", "SHT_RELA", "SHT_RELR"}
UNWIND = (".eh_frame", ".gcc_except_table", ".debug_frame", ".ARM.exidx", ".ARM.extab")
DWARF_LINKAGE = re.compile(
    r"DW_AT_name\s+: \(indirect string, offset: [^)]+\): ([^\n]+)\n"
    r"[^\n]+DW_AT_linkage_name: \(indirect string, offset: [^)]+\): ([^\n]+)"
)
TEXT_SYMBOL = re.compile(r"([0-9a-f]+) ([0-9a-f]+) [tT] (.+)")


def source_text_bytes(symbols, dwarf, package):
    """Count each linked text address once, using its DWARF definition name."""
    prefix = package + "/"
    names = {symbol: definition for definition, symbol in DWARF_LINKAGE.findall(dwarf)
             if definition.startswith(prefix)}
    modules = Counter()
    seen = set()
    for row in symbols:
        if match := TEXT_SYMBOL.fullmatch(row.rstrip("\n")):
            address, size, symbol = match.groups()
            if address in seen or symbol not in names:
                continue
            seen.add(address)
            module, _, _ = names[symbol].removeprefix(prefix).split("[", 1)[0].rpartition("/")
            modules[module.replace("/", ".")] += int(size, 16)
    if not modules:
        raise ValueError(f"no linked text in DWARF for {package}")
    return dict(sorted(modules.items()))


def covered_bytes(ranges):
    end = total = 0
    for first, last in sorted(ranges):
        if last > end:
            total += last - max(first, end)
            end = last
    return total


def inspect(path, symbols=False):
    command = ["llvm-readelf", "--elf-output-style=JSON", "--sections", "--relocations"]
    if symbols:
        command.append("--symbols")
    elf, = json.loads(subprocess.check_output([*command, path], text=True))
    indexed = {}
    ranges = []
    for item in elf["Sections"]:
        section = item["Section"]
        if section["Index"] == 0:
            continue
        kind, name = section["Type"]["Name"], section["Name"]["Name"]
        size, offset = section["Size"], section["Offset"]
        size_on_disk = 0 if kind == "SHT_NOBITS" else size
        indexed[section["Index"]] = {
            "name": name, "type": kind, "address": section["Address"], "offset": offset,
            "size": size, "file_bytes": size_on_disk,
        }
        if size_on_disk:
            ranges.append((offset, offset + size_on_disk))

    file_size = path.stat().st_size
    if any(end > file_size for _, end in ranges):
        raise ValueError(f"{path}: ELF section extends past the file")
    section_file_bytes = covered_bytes(ranges)
    relocation_bytes = sum(section["file_bytes"] for section in indexed.values() if section["type"] in RELOCATIONS)
    relocations = Counter(
        record["Relocation"]["Type"]["Name"]
        for group in elf["Relocations"] for record in group["Relocs"]
    )
    unwind = {
        section["name"]: section["file_bytes"]
        for section in indexed.values() if section["name"].startswith(UNWIND)
    }
    owners = []
    for item in elf.get("Symbols", []):
        symbol = item["Symbol"]
        section = indexed.get(symbol["Section"]["Value"])
        if section is None or not symbol["Size"]:
            continue
        owners.append({
            "name": symbol["Name"]["Name"], "type": symbol["Type"]["Name"], "section": section["name"],
            "value": symbol["Value"], "size": symbol["Size"],
        })
    return {
        "file_bytes": file_size, "section_file_bytes": section_file_bytes,
        "headers_and_padding_bytes": file_size - section_file_bytes,
        "sha256": sha256(path), "sections": list(indexed.values()), "relocation_bytes": relocation_bytes,
        "relocations": relocations, "unwind_sections": unwind, "unwind_bytes": sum(unwind.values()),
        "symbol_owners": owners,
    }


def strip_image(source, target, *, timeout=None, strip="strip"):
    subprocess.run([strip, *STRIP_FLAGS, "-o", target, source], check=True, timeout=timeout)


def image(path):
    full = inspect(path, symbols=True)
    with tempfile.TemporaryDirectory(prefix="hirsel-elf-") as scratch:
        stripped = Path(scratch) / "stripped"
        strip_image(path, stripped)
        shipping = inspect(stripped)
    return {"path": str(path.resolve()), "unstripped": full, "stripped": shipping}


def census(before, after):
    left, right = image(before), image(after)
    deltas = {}
    for view in ("unstripped", "stripped"):
        baseline, candidate = left[view], right[view]
        before_sections = Counter()
        after_sections = Counter()
        for sections, data in ((before_sections, baseline), (after_sections, candidate)):
            for section in data["sections"]:
                sections[section["name"]] += section["file_bytes"]
        deltas[view] = {
            key: candidate[key] - baseline[key] for key in
            ("file_bytes", "section_file_bytes", "headers_and_padding_bytes", "relocation_bytes", "unwind_bytes")
        } | {"sections": {name: after_sections[name] - before_sections[name]
                           for name in sorted(before_sections.keys() | after_sections.keys())}}
    return {"baseline": left, "candidate": right, "delta": deltas}


def largest_deltas(result, limit=5):
    def largest(changes):
        return sorted(((name, size) for name, size in changes.items() if size),
                      key=lambda row: (-abs(row[1]), row[0]))[:limit]

    owners = Counter()
    for side, sign in (("baseline", -1), ("candidate", 1)):
        image = result[side]["unstripped"]
        file_sections = {section["name"] for section in image["sections"] if section["file_bytes"]}
        for symbol in image["symbol_owners"]:
            if symbol["section"] not in file_sections:
                continue
            key = (symbol["section"], symbol["name"], symbol["type"])
            owners[key] += sign * symbol["size"]
    return {
        "sections": [{"section": name, "bytes": size}
                     for name, size in largest(result["delta"]["stripped"]["sections"])],
        "symbols": [{"section": section, "symbol": name, "type": kind, "bytes": size}
                    for (section, name, kind), size in largest(owners)],
    }
