"""Resolve the Store operation symbols the fixed transfer cohort counts."""

import hashlib
import json
import re
import subprocess
from pathlib import Path

OPERATIONS = {
    "fetches": ("store@1/store/fetch", "store@1/store/fetch_bytes"),
    "puts": ("store@1/store/put",),
    "admissions": ("store@1/store/admit_while",),
}
LINKAGE = re.compile(r"^h[0-9a-f]{64}(?:\.[a-z.]+)?$")


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def elf_notes(path):
    return subprocess.check_output(["readelf", "-n", str(path)], text=True)


def build_id(path):
    match = re.search(r"Build ID: ([0-9a-f]+)", elf_notes(path))
    return match[1] if match else None


def debug_file(executable):
    """Find and verify the detached DWARF beside a Hirsel executable."""
    executable = Path(executable).resolve(strict=True)
    note_build = build_id(executable)
    image_digest = None
    if note_build:
        relative = Path(".build-id") / note_build[:2] / f"{note_build[2:]}.debug"
        candidates = [executable.parent / relative, Path("/usr/lib/debug") / relative]
    else:
        domain = b"hirsel.text.v1"
        image = executable.read_bytes()
        prefix = len(domain).to_bytes(8, "little") + domain + len(image).to_bytes(8, "little")
        digest = hashlib.sha256(prefix)
        digest.update(image)
        image_digest = digest.hexdigest()
        candidates = [executable.parent / ".hirsel-debug" / f"{image_digest}.debug"]
    debug = next((path for path in candidates if path.is_file()), None)
    if debug is None:
        raise ValueError(f"{executable}: no matching detached DWARF")
    if note_build and build_id(debug) != note_build:
        raise ValueError(f"{debug}: build ID differs from {executable}")
    if image_digest:
        marker = "Displaying notes found in: .note.hirsel.image-digest"
        note = elf_notes(debug).partition(marker)[2].partition("Displaying notes found in:")[0]
        recorded = re.search(r"description data: ([0-9a-f ]+)", note)
        if not recorded or recorded[1].replace(" ", "") != image_digest:
            raise ValueError(f"{debug}: Hirsel image digest differs from {executable}")
    return debug


def dwarf_functions(debug):
    """Map fully-qualified Hirsel body names to linkage symbols in detached DWARF."""
    process = subprocess.Popen(["llvm-dwarfdump", "--debug-info", str(debug)], text=True,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    assert process.stdout is not None
    functions = {}
    name = linkage = None
    for line in process.stdout:
        if "DW_TAG_subprogram" in line:
            if name and linkage:
                functions.setdefault(name, set()).add(linkage)
            name = linkage = None
            continue
        if match := re.search(r'DW_AT_name\s+\("([^"]+)"\)', line):
            name = match[1]
        elif match := re.search(r'DW_AT_linkage_name\s+\("([^"]+)"\)', line):
            linkage = match[1]
    if name and linkage:
        functions.setdefault(name, set()).add(linkage)
    if process.wait() != 0:
        raise ValueError(f"{debug}: llvm-dwarfdump failed")
    return functions


def executable_symbols(executable):
    output = subprocess.check_output(["nm", "-an", str(executable)], text=True, stderr=subprocess.DEVNULL)
    result = set()
    for line in output.splitlines():
        fields = line.split()
        if len(fields) >= 3 and LINKAGE.fullmatch(fields[-1]):
            result.add(fields[-1])
    if not result:
        raise ValueError(f"{executable}: no Hirsel linkage symbols")
    return result


def stack_switch_symbols(executable):
    """Resolve the actual switch entry addresses in the serving image."""
    command = ["nm", "-an", str(executable)]
    raw = subprocess.check_output(command, text=True)
    demangled = subprocess.check_output([*command[:-1], "--demangle=rust", command[-1]], text=True)
    by_address = {}
    for line in raw.splitlines():
        fields = line.split()
        if len(fields) == 3 and fields[1] in ("t", "T"):
            by_address.setdefault(fields[0], []).append(fields[2])
    switches = {}
    normal = False
    for line in demangled.splitlines():
        match = re.fullmatch(r"([0-9a-f]+) [tT] hirsel_stack::(switch(?:_\w+)?)(?:::[0-9a-fh]+)?", line)
        if match:
            address, entry = match.groups()
            candidates = [name for name in by_address.get(address, ()) if "hirsel_stack" in name]
            if len(candidates) != 1:
                raise ValueError(f"{executable}: ambiguous switch symbol at {address}: {candidates}")
            switches[address] = candidates[0]
            normal |= entry == "switch"
    if not normal:
        raise ValueError(f"{executable}: missing hirsel_stack::switch entry")
    return {"switches": sorted(switches.values())}


def callees(executable, symbol):
    """Direct call-target linkage symbols in one executable symbol's disassembly."""
    try:
        output = subprocess.check_output([
            "llvm-objdump", "-d", "--no-show-raw-insn", f"--disassemble-symbols={symbol}", str(executable),
        ], text=True, stderr=subprocess.DEVNULL)
    except subprocess.CalledProcessError:
        return set()
    found = set()
    for line in output.splitlines():
        if re.search(r"\b(callq?|jmp)\b", line):
            for match in re.finditer(r"<(h[0-9a-f]{64}(?:\.[a-z.]+)?)(?:[+-]0x[0-9a-f]+)?>", line):
                found.add(match[1])
    return found - {symbol}


def operation_symbols(executable):
    """Resolve count symbols from the transfer body's emitted direct calls where possible.

    The release compiler may inline the public typed wrapper. Counting a wrapper and its
    implementation would double-count one logical operation, so a direct wrapper match wins;
    otherwise the first distinct operation body the transfer reaches is used. Admissions are
    not generic: their folded entry has one linkage body, plus optional checked clones. The
    resolver keeps exactly one spelling of each function instance.
    """
    debug = debug_file(executable)
    functions = dwarf_functions(debug)
    present = executable_symbols(executable)
    by_linkage = {}
    for name, symbols in functions.items():
        for symbol in symbols & present:
            by_linkage.setdefault(symbol, name)

    transfer_symbols = sorted({symbol for name, symbols in functions.items()
                               if name.endswith("/transfer") for symbol in symbols & present})
    selected = {"fetches": [], "puts": [], "admissions": []}
    if transfer_symbols:
        seen = set()
        queue = list(transfer_symbols)
        fetch_names, put_names = OPERATIONS["fetches"], OPERATIONS["puts"]
        reached_fetch = reached_put = False
        while queue and not (reached_fetch and reached_put):
            current = queue.pop(0)
            if current in seen:
                continue
            seen.add(current)
            for target in sorted(callees(executable, current)):
                name = by_linkage.get(target, "")
                if not reached_fetch and name in fetch_names:
                    selected["fetches"].append(target)
                    reached_fetch = True
                    continue
                if not reached_put and name in put_names:
                    selected["puts"].append(target)
                    reached_put = True
                    continue
                queue.append(target)

    # If transfer was inlined past recognition, use the operation bodies that are unique in
    # this fixture. `fetch` is monomorphised; the account table instantiation is selected by
    # execution below only when exactly one spelling exists. A release build normally exposes
    # the transfer direct calls, and an ambiguity is a refusal rather than a guessed count.
    for metric, names in OPERATIONS.items():
        if selected[metric]:
            continue
        candidates = sorted({symbol for name in names for symbol in functions.get(name, set()) & present})
        base = [symbol for symbol in candidates if "." not in symbol[65:]]
        chosen = candidates if metric == "admissions" else base or candidates
        if len(chosen) == 1 or metric == "admissions" and chosen:
            # Checked clones are alternative entry spellings, not callees of the base body.
            # Counting all spellings remains one count per admission because exactly one is entered.
            selected[metric] = chosen

    missing = [metric for metric, symbols in selected.items() if not symbols]
    if missing:
        raise ValueError(f"could not resolve count symbols for {', '.join(missing)}")
    if any(not symbols or any(not LINKAGE.fullmatch(symbol) for symbol in symbols)
           for symbols in selected.values()):
        raise ValueError("invalid resolved ELF symbol list")
    return {"counts": selected, "debug": str(debug),
            "executable_sha256": sha256(executable), "debug_sha256": sha256(debug)}


def write_symbols(executable, output):
    resolved = operation_symbols(Path(executable))
    Path(output).write_text(json.dumps(resolved["counts"], indent=2) + "\n")
    return resolved
