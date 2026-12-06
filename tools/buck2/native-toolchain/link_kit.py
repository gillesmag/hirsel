#!/usr/bin/env python3
"""Build the link kit: every input of a shipped link except the program and runtime.

For each target the kit holds the glibc 2.28 ABI floor (link-only stub DSOs
and glibc 2.28's own Scrt1.o, crti.o, crtn.o and libc_nonshared.a), LLVM's crtbegin/crtend and a static LLVM
libunwind, both compiled here from the pinned LLVM sources by the pinned clang.
`manifest.json` names every file with its SHA-256, its source and the exact
command that made it; `digest` is the manifest's SHA-256, the kit's identity.

The stubs follow Zig's technique (src/libs/glibc.zig): assembly placeholders
named by `.symver`, linked as a DSO with the library's SONAME. Their ABI source
is the pinned glibc 2.28 release itself: each public versioned definition of
its library with its kind, size, binding and default version, so a symbol that
became compat-only (`matherr` in 2.27) cannot bind a new link. Zig's pinned
`abilists` at 2.28 must name exactly the same versioned symbols, and the linked
stub must define exactly them.

The Apple kit generates TBD v4 stubs from Hirsel's own symbol lists. Zig's
pinned libSystem.tbd checks the macOS libSystem names. The iOS SDK link checks
the iOS names using a generated symbol-reference object. No Apple file is copied.
"""
from pathlib import Path
import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

FLOOR = (2, 28, 0)

# Zig's library order (src/libs/glibc.zig `libs`): the index an abilists
# inclusion names. Pre-2.34 floors also have pthread, dl, rt and util.
LIBRARIES = [("m", 6), ("c", 6), ("ld", 2), ("resolv", 2), ("pthread", 0), ("dl", 2), ("rt", 1), ("util", 1)]
# The order a link names the stubs, which is the dynamic loader's search order:
# libc first, so a symbol libc and an add-on both define (read, write, close,
# clock_gettime, ...) binds to libc as on glibc 2.34 and later, where they are one
# library: an add-on is NEEDED only for what libc lacks at the floor (pthread_create,
# dladdr), librt not at all, and each load-time lookup ends at libc instead of
# walking the add-ons first (print-0 start: 48K fewer loader instructions). The
# add-ons' copies are the same cancellation-point wrappers, and Hirsel never cancels
# a thread. The loader also exports `malloc`, `realloc` and `free` (its minimal
# startup allocator), so it stays last.
LINK_ORDER = ["c", "m", "pthread", "dl", "rt", "util", "resolv", "ld"]

TARGETS = {
    "x86_64-unknown-linux-gnu": {
        "clang": "x86_64-unknown-linux-gnu",
        "zig": "x86_64-linux-gnu",
        "deb": "amd64",
        "multiarch": "x86_64-linux-gnu",
        "loader": "ld-linux-x86-64.so.2",
        "interpreter": "/lib64/ld-linux-x86-64.so.2",
        "options": [],
    },
    "aarch64-unknown-linux-gnu": {
        "clang": "aarch64-unknown-linux-gnu",
        "zig": "aarch64-linux-gnu",
        "deb": "arm64",
        "multiarch": "aarch64-linux-gnu",
        "loader": "ld-linux-aarch64.so.1",
        "interpreter": "/lib/ld-linux-aarch64.so.1",
        # GNU toolchains for aarch64-linux enable this erratum workaround by default.
        "options": ["--fix-cortex-a53-843419"],
    },
}

# Symbols abilists lists that the floor release no longer exports at all:
# abilists records when a symbol appeared, not when it went away. glibc 2.26
# stopped exporting `__libc_memalign` from the loader.
REMOVED = {("ld", "__libc_memalign")}

# The native runtime also uses CoreFoundation and Security for Trust.System.
APPLE_RUNTIME_LIBRARIES = ("libSystem", "CoreFoundation", "Security")
DARWIN_LIBRARIES = {
    "libSystem": "/usr/lib/libSystem.B.dylib",
    "objc": "/usr/lib/libobjc.A.dylib",
    **{
        name: f"/System/Library/Frameworks/{name}.framework/Versions/{letter}/{name}"
        for letter, names in (
            ("A", ("ApplicationServices", "AudioToolbox", "Carbon", "CoreAudio", "CoreFoundation",
                   "CoreGraphics", "CoreMedia", "CoreServices", "CoreVideo", "GameController",
                   "IOKit", "Metal", "QuartzCore", "ScreenCaptureKit", "Security")),
            ("C", ("AppKit", "Foundation")),
        )
        for name in names
    },
}
LINUX_LIBRARIES = {
    "vulkan": "libvulkan.so.1",
    "wayland-client": "libwayland-client.so.0",
    "xkbcommon": "libxkbcommon.so.0",
    "pipewire-0.3": "libpipewire-0.3.so.0",
}
DARWIN_BANNED = {"_fsync": "fcntl(F_FULLFSYNC)", "_fdatasync": "fcntl(F_FULLFSYNC)"}
LOADER_NAMES = {"dlopen", "dlsym", "dlvsym", "dlmopen", "__libc_dlopen_mode", "__libc_dlsym"}
# The compiler worker uses dlsym to resolve pinned guest exports. The hosted
# TLS provider uses AWS-LC, which links these libc and pthread entry points.
# Keep both sets of imports outside the foreign archive base list.
DARWIN_RUNTIME_EXPORTS = (
    "___cxa_atexit",
    "___memcpy_chk",
    "___memset_chk",
    "_bsearch",
    "_dlsym",
    "_pthread_getspecific",
    "_pthread_key_create",
    "_pthread_rwlock_destroy",
    "_pthread_rwlock_init",
    "_pthread_rwlock_rdlock",
    "_pthread_rwlock_unlock",
    "_pthread_rwlock_wrlock",
    "_pthread_setspecific",
    "_recvfrom",
    "_sscanf",
    "_strpbrk",
    "_strtol",
    "_strtoul",
    "_time",
)

# Both iOS archive variants use these AWS-LC imports. The foreign allowlist
# remains the audited subset of the macOS foreign list.
IOS_RUNTIME_EXPORTS = (
    "___cxa_atexit",
    "___memcpy_chk",
    "___memset_chk",
    "___stdinp",
    "_bsearch",
    "_clearerr",
    "_feof",
    "_ferror",
    "_fgets",
    "_fileno",
    "_fputc",
    "_fread",
    "_fseek",
    "_ftell",
    "_pthread_getspecific",
    "_pthread_key_create",
    "_pthread_key_delete",
    "_pthread_rwlock_destroy",
    "_pthread_rwlock_init",
    "_pthread_rwlock_rdlock",
    "_pthread_rwlock_tryrdlock",
    "_pthread_rwlock_unlock",
    "_pthread_rwlock_wrlock",
    "_pthread_setspecific",
    "_recvfrom",
    "_sscanf",
    "_strpbrk",
    "_strtol",
    "_strtoul",
    "_time",
)

CRT_FLAGS = ["-std=c11", "-O2", "-fPIC", "-DCRT_HAS_INITFINI_ARRAY", "-Wno-pedantic"]
# LLVM's own static libunwind configuration (libunwind/CMakeLists.txt defaults
# for a native, threaded, static, symbol-hiding build), without debug info.
UNWIND_FLAGS = [
    "-O2", "-fPIC", "-DNDEBUG", "-D_LIBUNWIND_IS_NATIVE_ONLY", "-D_LIBUNWIND_HIDE_SYMBOLS",
    "-fvisibility=hidden", "-funwind-tables", "-Werror=return-type",
]
UNWIND_C_FLAGS = ["-std=c99", "-fexceptions"]
UNWIND_CXX_FLAGS = ["-std=c++17", "-nostdinc++", "-fno-exceptions", "-fno-rtti", "-fstrict-aliasing"]
UNWIND_SOURCES = ["libunwind.cpp", "UnwindLevel1.c", "UnwindLevel1-gcc-ext.c", "UnwindRegistersRestore.S", "UnwindRegistersSave.S"]


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for chunk in iter(lambda: file.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def tool_env(**values):
    """A pinned environment that keeps the LLVM tree's library path: RUNPATH
    finds libLLVM, but not its own dependencies (libedit's libbsd), which the
    tree ships and a pool worker's image does not."""
    return {"LD_LIBRARY_PATH": os.environ.get("LD_LIBRARY_PATH", ""), "LC_ALL": "C", **values}


def run(command, **kwargs):
    subprocess.run([str(c) for c in command], check=True, env=tool_env(PATH="/usr/bin:/bin", SOURCE_DATE_EPOCH="0"), **kwargs)


class Abilists:
    """Zig's `lib/libc/glibc/abilists` (format: src/libs/glibc.zig `loadMetaData`)."""

    def __init__(self, data):
        self.data = data
        self.at = 0
        names = [self.string() for _ in range(self.byte())]
        if names != [name for name, _ in LIBRARIES]:
            raise ValueError(f"abilists libraries {names}")
        self.versions = [tuple(self.take(3)) for _ in range(self.byte())]
        self.targets = [self.string() for _ in range(self.byte())]
        self.inclusions = self.at

    def byte(self):
        self.at += 1
        return self.data[self.at - 1]

    def take(self, n):
        self.at += n
        return self.data[self.at - n:self.at]

    def string(self):
        end = self.data.index(0, self.at)
        value = self.data[self.at:end].decode()
        self.at = end + 1
        return value

    def leb128(self):
        value = shift = 0
        while True:
            byte = self.byte()
            value |= (byte & 0x7F) << shift
            shift += 7
            if not byte & 0x80:
                return value

    def symbols(self, target, floor):
        """{library index: {name: (kind, {version: size}, default version)}} at `floor`."""
        bit = 1 << self.targets.index(target)
        top = self.versions.index(floor)
        self.at = self.inclusions
        result = {i: {} for i in range(len(LIBRARIES))}
        for kind in ("function", "object"):
            count = int.from_bytes(self.take(2), "little")
            name, chosen = None, {}
            for _ in range(count):
                if name is None:
                    name, chosen = self.string(), {}
                targets = self.leb128()
                size = self.leb128() if kind == "object" else None
                library = self.byte()
                terminal = library & 0x80
                library &= 0x7F
                while True:
                    byte = self.byte()
                    version = byte & 0x7F
                    if targets & bit and version <= top:
                        chosen.setdefault(library, {})[version] = size
                    if byte & 0x80:
                        break
                if terminal:
                    for index, versions in chosen.items():
                        result[index][name] = (kind, versions, max(versions))
                    name = None
        return result

    def version_name(self, index):
        major, minor, patch = self.versions[index]
        return f"GLIBC_{major}.{minor}" + (f".{patch}" if patch else "")


def dynamic_symbols(readelf, library, glibc=False):
    """Public dynamic definitions, excluding version-node markers."""
    printed = subprocess.check_output([str(readelf), "--dyn-syms", "--wide", str(library)], text=True, env=tool_env())
    found = {}
    for line in printed.splitlines():
        fields = line.split()
        if (len(fields) < 8 or not fields[0][:-1].isdigit()
                or fields[4] == "LOCAL" or fields[6] in ("UND", "ABS")):
            continue
        kind, size, binding, symbol = fields[3], int(fields[2], 0), fields[4], fields[7]
        name, at, version = symbol_version(symbol)
        if glibc and not re.fullmatch(r"GLIBC_[0-9.]+", version):
            continue
        kind = {"FUNC": "function", "IFUNC": "function", "OBJECT": "object", "TLS": "tls"}[kind]
        found[(name, version)] = (kind, size if kind != "function" else 0, binding, at != "@")
    return found


def symbol_version(spelling):
    name, at, version = spelling.partition("@")
    if version.startswith("@"):
        return name, "@@", version[1:]
    return name, at, version


def elf_list_symbols(rows):
    symbols = {}
    for spelling, row in rows.items():
        name, at, version = symbol_version(spelling)
        kind = row["kind"]
        size = row.get("size", 0)
        if (not re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9]*", name)
                or name in LOADER_NAMES
                or at and not re.fullmatch(r"[a-zA-Z_][a-zA-Z_0-9.]*", version)
                or kind not in ("function", "object")
                or kind == "object" and (type(size) is not int or size <= 0)
                or kind == "function" and size != 0
                or (name, version) in symbols):
            raise SystemExit(f"invalid ELF system symbol {spelling}: {row}")
        symbols[(name, version)] = (kind, size, "GLOBAL", at != "@")
    return symbols


def stub_assembly(symbols, library):
    """Zig's stub technique (src/libs/glibc.zig `buildSharedObjects`): one
    placeholder definition per versioned symbol, named by `.symver`, with the
    real library's kind, size, binding and default version."""
    sections = {"function": [".text"], "object": [".data"], "tls": [".section .tbss,\"awT\",@nobits"]}
    for index, ((name, version), (kind, size, binding, default)) in enumerate(sorted(symbols.items())):
        label = f"__hirsel_stub_symbol_{index}" if version else name
        lines = sections[kind]
        lines += [".balign 8", (".weak " if binding == "WEAK" else ".globl ") + label]
        if kind == "function":
            lines += [f".type {label}, %function"]
        else:
            lines += [f".type {label}, %{'tls_object' if kind == 'tls' else 'object'}", f".size {label}, {size}"]
        if version:
            lines += [f".symver {label}, {name}{'@@' if default else '@'}{version}, remove"]
        lines += [f"{label}: .quad 0" if kind == "function" else f"{label}: .zero {max(size, 1)}"]
    if library == "c":
        # As Zig: a strong reference keeps `_IO_stdin_used` in the dynamic
        # symbol table, so glibc does not assume a pre-2.1 FILE layout.
        sections["object"] += [".balign 8", ".globl _IO_stdin_used", ".quad _IO_stdin_used"]
    return "\n".join(sections["function"] + sections["object"] + sections["tls"]) + "\n"


def elf_stub(clang, lld, readelf, triple, scratch, stub, symbols, library, versions):
    assembly = scratch / f"{triple}-{stub.name}.s"
    assembly.write_text(stub_assembly(symbols, library))
    obj = assembly.with_suffix(".o")
    run([clang, f"--target={triple}", "-c", assembly, "-o", obj])
    script = scratch / f"{stub.name}.map"
    script.write_text("".join(f"{version} {{ }};\n" for version in versions))
    version_flag = [f"--version-script={script}"] if versions else []
    run([lld, "-shared", f"-soname={stub.name}", *version_flag, "--build-id=none",
         "-z", "noexecstack", "--hash-style=gnu", obj, "-o", stub])
    exports = dynamic_symbols(readelf, stub)
    if exports != symbols:
        difference = set(exports.items()) ^ set(symbols.items())
        raise SystemExit(f"{triple} {stub.name}: export ABI differs from its list: {sorted(difference)}")


def cross_check(abilists, zig, index, ours, name):
    """Zig's abilists at the floor names the same versioned symbols. Defaults may
    differ: abilists cannot say a symbol became compat-only (e.g. `matherr`)."""
    theirs = {(symbol, abilists.version_name(v)) for symbol, (_, versions, _) in zig[index].items() for v in versions
              if (LIBRARIES[index][0], symbol) not in REMOVED}
    problems = [f"{name}: {s}@{v} only in abilists" for s, v in sorted(theirs - set(ours))]
    problems += [f"{name}: {s}@{v} only in glibc 2.28" for s, v in sorted(set(ours) - theirs)]
    if problems:
        raise SystemExit("\n".join(problems))


def tbd_exports(text, platform):
    """Every symbol a TBD v4 file exports for the arm64 or arm64e platform."""
    found = set()
    item = re.compile(r"-\s*targets:\s*\[([^\]]*)\]((?:\s*[a-z-]+:\s*\[[^\]]*\])*)")
    for targets, lists in item.findall(text.partition("\nexports:")[2]):
        if not {t.strip() for t in targets.split(",")} & {f"arm64-{platform}", f"arm64e-{platform}"}:
            continue
        for kind, names in re.findall(r"([a-z-]+):\s*\[([^\]]*)\]", lists):
            if kind in ("symbols", "weak-symbols", "thread-local-symbols"):
                found.update(name.strip().strip("'\"") for name in names.split(",") if name.strip())
            elif kind == "objc-classes":
                for name in names.split(","):
                    name = name.strip().strip("'\"")
                    if name:
                        found.update((f"_OBJC_CLASS_$_{name}", f"_OBJC_METACLASS_$_{name}"))
    return found


def sdk_exports(sdk, install_name, pending, seen=None):
    """Public symbols from this install name, its subframeworks and its private reexports."""
    seen = set() if seen is None else seen
    if install_name in seen:
        return set()
    seen.add(install_name)
    path = (sdk / install_name.lstrip("/")).with_suffix(".tbd")
    if not path.is_file():
        return set()
    text = path.read_text().split("\n--- ", 1)[0]
    exports = tbd_exports(text, "macos")
    pending = pending - exports
    if not pending:
        return exports
    reexports = text.partition("\nreexported-libraries:")[2].split("\nexports:", 1)[0]
    # An umbrella framework's subframeworks cannot be linked by name, so the umbrella owns
    # their symbols as it owns those of a private framework.
    subframeworks = install_name.rsplit("/", 1)[0] + "/Frameworks/"
    for names in re.findall(r"libraries:\s*\[([^\]]*)\]", reexports):
        for name in names.split(","):
            name = name.strip().strip("'\"")
            if name.startswith(("/System/Library/PrivateFrameworks/", subframeworks)):
                exports.update(sdk_exports(sdk, name, pending, seen))
                pending -= exports
                if not pending:
                    return exports
    return exports


def darwin_sdk_check(argv):
    parser = argparse.ArgumentParser(description="Check desktop symbols against a macOS floor SDK.")
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--lists", type=Path, required=True)
    args = parser.parse_args(argv)
    for library, install_name in DARWIN_LIBRARIES.items():
        if library in ("libSystem", "Security"):
            continue
        path = args.lists / f"{library}.symbols"
        row = json.loads(path.read_text())
        names = set(row["symbols"])
        missing = names - sdk_exports(args.sdk, install_name, names)
        if missing:
            raise SystemExit(f"{path}: absent from the SDK install name and private reexports: {sorted(missing)}")
    audio = "_AudioUnitRender"
    run_loop = "_NSRunLoopCommonModes"
    if (audio not in sdk_exports(args.sdk, DARWIN_LIBRARIES["AudioToolbox"], {audio})
            or run_loop in sdk_exports(args.sdk, DARWIN_LIBRARIES["Foundation"], {run_loop})):
        raise SystemExit("SDK ownership differs for AudioToolbox or Foundation")
    print("macOS floor SDK: desktop symbols resolve through their public install names")


def symbol_names(path):
    return [line for line in map(str.strip, Path(path).read_text().splitlines())
            if line and not line.startswith("#")]


def system_list(path, library, identity, floor=None):
    row = json.loads(path.read_text())
    if row["install_name" if floor else "soname"] != identity or floor and row["floor"] != floor:
        raise SystemExit(f"{path}: wrong install name or floor for {library}")
    return row


def darwin_library(library, names, zig_tbd, platform, install_name, weak=()):
    """Generate a stub from a sorted allowlist of unique Mach-O names."""
    problems = [f"{name}: never importable on Darwin; use {use}" for name, use in DARWIN_BANNED.items() if name in names]
    if names != sorted(set(names)):
        problems.append(f"{library}.symbols is not sorted and unique")
    if list(weak) != sorted(set(weak)) or set(names) & set(weak):
        problems.append(f"{library}.symbols has unordered or duplicated weak exports")
    if library == "libSystem" and zig_tbd is not None:
        exported = tbd_exports(zig_tbd, platform)
        problems += [f"{name}: not exported by libSystem for arm64 macOS (Zig's libSystem.tbd)"
                     for name in names if name not in exported]
    if problems:
        raise SystemExit("\n".join(problems))
    listed = ", ".join(f"'{name}'" for name in names)
    text = (f"--- !tapi-tbd\ntbd-version: 4\ntargets: [ arm64-{platform} ]\n"
            f"install-name: '{install_name}'\ncurrent-version: 1\nexports:\n"
            f"  - targets: [ arm64-{platform} ]\n    symbols: [ {listed} ]\n")
    if weak:
        listed_weak = ", ".join(f"'{name}'" for name in weak)
        text += f"    weak-symbols: [ {listed_weak} ]\n"
    text += "...\n"
    if tbd_exports(text, platform) != set(names) | set(weak):
        raise SystemExit(f"{library}: TBD exports differ from its symbol list")
    return text


def darwin_compiler_stubs(output, base, zig, system, cxx):
    """The host compiler's sysroot adds LLVM imports to the runtime kit."""
    output = Path(output)
    output.mkdir()
    platform = "macos"
    system_names = sorted(tbd_exports(Path(base).read_text(), platform) | set(symbol_names(system)))
    (output / "libSystem.tbd").write_text(darwin_library(
        "libSystem", system_names, Path(zig).read_text(), platform, DARWIN_LIBRARIES["libSystem"]))
    cxx_names = symbol_names(cxx)
    strong = [name for name in cxx_names if not name.startswith("weak ")]
    weak = [name.removeprefix("weak ") for name in cxx_names if name.startswith("weak ")]
    (output / "libc++.tbd").write_text(darwin_library(
        "libc++", strong, None, platform, "/usr/lib/libc++.1.dylib", weak=weak))


def darwin_kit(output, allowlists, zig_tbd, apple):
    """Write one Apple target's stubs under `output` and return its manifest row."""
    ios = apple["family"] == "ios"
    lists = "ios" if ios else "darwin"
    if ios:
        zig_tbd = None  # Zig has no iOS exports to check against.
    libraries = APPLE_RUNTIME_LIBRARIES if ios else DARWIN_LIBRARIES
    if set(allowlists) != set(libraries):
        raise SystemExit(f"{lists} symbol lists must name exactly {sorted(libraries)}")
    target = output / apple["triple"]
    target.mkdir()
    platform = apple["platform_version_name"]
    files = {}
    audited = {}
    for library in libraries:
        install_name = DARWIN_LIBRARIES[library]
        path = allowlists[library]
        if ios or library == "Security":
            names = symbol_names(path)
            if ios and library == "libSystem":
                names = sorted([*names, *IOS_RUNTIME_EXPORTS])
        else:
            row = system_list(path, library, install_name, apple["floor"])
            names = sorted(row["symbols"])
            for name in names:
                if (not re.fullmatch(r"_[a-zA-Z_0-9$]+", name)
                        or name[1:] in LOADER_NAMES
                        or row["symbols"][name]["kind"] not in ("function", "object")
                        or name in audited):
                    raise SystemExit(f"{path}: invalid or duplicated Darwin import {name}")
                audited[name] = library
            if library == "libSystem":
                names = sorted([*names, *DARWIN_RUNTIME_EXPORTS])
        stub = target / f"{library}.tbd"
        if ios:
            # iOS frameworks have a flat bundle layout.
            install_name = install_name.replace("/Versions/A/", "/")
            checked = "Apple SDK link in the simulator gate"
        elif library == "libSystem":
            checked = "exported for arm64 macOS by Zig's libSystem.tbd; no fsync or fdatasync"
        else:
            checked = "no Zig stub; checked on the Mac day"
        stub.write_text(darwin_library(library, names, zig_tbd, platform, install_name))
        files[stub.name] = {
            "sha256": sha256(stub), "symbols": len(names),
            "source": f"tools/native-toolchain/{lists}/{library}.symbols",
            "checked": checked,
        }
    return {
        "floor": apple["floor"],
        "llvm_triple": apple["llvm_triple"],
        "platform_version_name": platform,
        "libraries": [f"{library}.tbd" for library in APPLE_RUNTIME_LIBRARIES],
        "system": {} if ios else {
            library: f"{library}.tbd" for library in libraries if library not in ("libSystem", "Security")
        },
        "files": files,
    }


def symbol_fixture(clang, kit, triple, output):
    """Write a Mach-O object with a retained relocation to every stub export."""
    row = json.loads((kit / "manifest.json").read_text())["targets"][triple]
    names = set()
    for library in row["libraries"]:
        names.update(tbd_exports((kit / triple / library).read_text(), row["platform_version_name"]))
    if not names:
        raise SystemExit(f"{triple}: no stub exports for symbol fixture")
    table = "_hirsel_ios_symbol_references"
    assembly = [".data", ".p2align 3", f".globl {table}", f".no_dead_strip {table}", f"{table}:"]
    assembly.extend(f".quad {name}" for name in sorted(names))
    run([clang, f"--target={row['llvm_triple']}", "-x", "assembler", "-c", "-", "-o", output],
        input="\n".join(assembly) + "\n", text=True)


def fixture_main(argv):
    parser = argparse.ArgumentParser(description="Generate an iOS object for an SDK symbol link.")
    parser.add_argument("--llvm", type=Path, required=True)
    parser.add_argument("--install-tools", type=Path, help="ship tools for this target from a different LLVM tree")
    parser.add_argument("--kit", type=Path, required=True)
    parser.add_argument("--target", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args(argv)
    os.environ["LD_LIBRARY_PATH"] = str(args.llvm / "lib")
    symbol_fixture(args.llvm / "bin/clang", args.kit, args.target, args.output)


def write_manifest(output, manifest):
    text = json.dumps(manifest, indent=2, sort_keys=True) + "\n"
    (output / "manifest.json").write_text(text)
    (output / "digest").write_text(hashlib.sha256(text.encode()).hexdigest() + "\n")


def main():
    from deb_unpack import unpack_deb

    parser = argparse.ArgumentParser()
    parser.add_argument("--llvm", type=Path, required=True)
    parser.add_argument("--install-tools", type=Path, help="ship tools for this target from a different LLVM tree")
    parser.add_argument("--arm-sysroot", type=Path, required=True)
    parser.add_argument("--abilists", type=Path, required=True)
    parser.add_argument("--libunwind", type=Path, required=True)
    parser.add_argument("--compiler-rt", type=Path, required=True)
    parser.add_argument("--darwin-symbols", action="append", type=str, required=True,
                        help="<library>=<allowlist>, once for each of DARWIN_LIBRARIES")
    parser.add_argument("--ios-symbols", action="append", required=True,
                        help="<library>=<exports>, once for each of APPLE_RUNTIME_LIBRARIES")
    parser.add_argument("--linux-symbols", action="append", required=True,
                        help="<library>=<allowlist>, including the glibc base list")
    parser.add_argument("--zig-libsystem", type=Path, required=True, help="Zig's libSystem.tbd")
    parser.add_argument("--apple-targets", type=Path, required=True)
    parser.add_argument("--deb", action="append", default=[], help="<role>:<arch>=<deb>")
    parser.add_argument("--pins", type=Path, required=True, help="the lock naming each input's URL")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    linux_symbols = {name: Path(path) for name, path in (spec.split("=", 1) for spec in args.linux_symbols)}
    if set(linux_symbols) != set(LINUX_LIBRARIES) | {"glibc"}:
        raise SystemExit("the Linux lists must name glibc and each supported system library")
    glibc_list = json.loads(linux_symbols.pop("glibc").read_text())
    if glibc_list["floor"] != ".".join(map(str, FLOOR[:2])) or set(glibc_list["targets"]) != set(TARGETS):
        raise SystemExit("the glibc base list has the wrong floor or target set")
    linux_lists = {
        library: system_list(linux_symbols[library], library, soname)
        for library, soname in LINUX_LIBRARIES.items()
    }
    llvm = args.llvm.resolve()
    clang, ar, lld, readelf = (llvm / "bin" / tool for tool in ("clang", "llvm-ar", "ld.lld", "llvm-readelf"))
    os.environ["LD_LIBRARY_PATH"] = str(llvm / "lib")
    debs = {}
    for spec in args.deb:
        key, path = spec.split("=", 1)
        debs[key] = Path(path)
    output = args.output
    output.mkdir(parents=True)
    archive_tools = {name: llvm / "bin" / name for name in ("llvm-ar", "llvm-objcopy")}
    installed_tools = {"ld.lld": lld, **archive_tools}
    if args.install_tools:
        installed_tools = {name: args.install_tools / "bin" / name for name in installed_tools}
    for name, tool in installed_tools.items():
        shutil.copy2(tool, output / name)
    pins = json.loads(args.pins.read_text())
    manifest = {
        "schema": 1,
        "floor": "glibc " + ".".join(map(str, FLOOR[:2])),
        "tools": {
            "clang": subprocess.check_output([str(clang), "--version"], text=True).splitlines()[0],
            "ld.lld": subprocess.check_output([str(lld), "--version"], text=True).strip(),
            # The linker every kit line runs: its executable and the LLVM library it loads.
            "ld.lld.sha256": sha256(lld),
            **{f"{name}.sha256": sha256(path) for name, path in archive_tools.items()},
            "libLLVM.sha256": sha256(next(llvm.glob("lib/libLLVM.so.*"))),
        },
        "sources": pins,
        "targets": {},
    }
    if args.install_tools:
        manifest["installed_tools"] = {name: sha256(path) for name, path in installed_tools.items()}
    abilists = Abilists(args.abilists.read_bytes())
    with tempfile.TemporaryDirectory(prefix="hirsel-link-kit-") as scratch:
        scratch = Path(scratch)
        with tarfile.open(args.libunwind) as archive:
            members = [m for m in archive.getmembers() if "/libunwind/" in m.name]
            archive.extractall(scratch, members=members, filter="data")
        with tarfile.open(args.compiler_rt) as archive:
            members = [m for m in archive.getmembers() if "/compiler-rt/lib/builtins/" in m.name]
            archive.extractall(scratch, members=members, filter="data")
        (source,) = scratch.iterdir()
        unwind = source / "libunwind"
        builtins = source / "compiler-rt/lib/builtins"
        for triple, target in TARGETS.items():
            root = scratch / ("root-" + target["deb"])
            for role in ("glibc-dev", "glibc", "linux-headers"):
                unpack_deb(debs[f"{role}:{target['deb']}"], root, rooted_links=True)
            files = {}
            directory = output / triple
            (directory / "lib").mkdir(parents=True)

            def record(name, **facts):
                files[name] = {"sha256": sha256(directory / name), **facts}

            # glibc 2.28's own startup objects and nonshared archive, unchanged.
            development = root / "usr/lib" / target["multiarch"]
            # Static libc needs built-in files/DNS NSS modules: glibc 2.36
            # nss/nss_module.c:174-180. The 2.28 static resolver instead loads
            # host modules with incompatible private libc symbols. Arm's pinned
            # sysroot already supplies these and its static CRT. Keep the
            # dynamic ABI floor at 2.28 on both targets.
            static_root = scratch / ("static-" + target["deb"])
            if target["deb"] == "amd64":
                unpack_deb(debs["glibc-static:amd64"], static_root, rooted_links=True)
            static_development = (args.arm_sysroot / "usr/lib64" if target["deb"] == "arm64" else
                                  static_root / "usr/lib" / target["multiarch"])
            static_source = ("Arm GNU Toolchain 14.3.rel1 sysroot: usr/lib64" if target["deb"] == "arm64" else
                             f"libc6-dev 2.36-9+deb12u14 {target['deb']}: usr/lib/{target['multiarch']}")
            for name in ("Scrt1.o", "crti.o", "crtn.o", "libc_nonshared.a"):
                shutil.copyfile(development / name, directory / name)
                record(name, source=f"libc6-dev {target['deb']}: usr/lib/{target['multiarch']}/{name}")
            # The static PIE startup and archives come from one sysroot, apart
            # from the link-only DSOs used by hosts, images and shared foreign
            # calls. In particular libm.a may be an absolute-path linker script;
            # select the actual archives it names, never the invoking sysroot.
            (directory / "static").mkdir()
            for name in ("rcrt1.o", "crti.o", "crtn.o"):
                shutil.copyfile(static_development / name, directory / "static" / name)
                record("static/" + name, source=f"{static_source}/{name}")
            static_libraries = []
            # Static glibc before 2.34 needs pthread's private definitions to
            # precede libc's archive fallbacks, as on GCC's -lpthread -lc line.
            for library in [library for library in LINK_ORDER if library != "c"] + ["c"]:
                if library == "ld":
                    continue
                names = ([f"lib{library}.a"] if library != "m" else
                         [path.name for pattern in ("libm.a", "libm-*.a", "libmvec.a")
                          for path in sorted(static_development.glob(pattern))])
                for name in names:
                    original = static_development / name
                    if not original.read_bytes().startswith(b"!<arch>\n"):
                        if library == "m" and name == "libm.a":
                            continue
                        raise SystemExit(f"{triple} {name}: static library is not an archive")
                    shutil.copyfile(original, directory / "static" / name)
                    static_libraries.append("static/" + name)
                    record("static/" + name, source=f"{static_source}/{name}")
            shutil.copyfile(static_development / "libc_nonshared.a", directory / "static/libc_nonshared.a")
            static_libraries.append("static/libc_nonshared.a")
            record("static/libc_nonshared.a", source=f"{static_source}/libc_nonshared.a")
            # Link-only stubs at the floor: the release's own dynamic symbol
            # tables, cross-checked against Zig's abilists.
            zig = abilists.symbols(target["zig"], FLOOR)
            versions = [abilists.version_name(i) for i in range(abilists.versions.index(FLOOR) + 1)]
            base = glibc_list["targets"][triple]
            remaining_base = dict(base)
            for index, (library, sover) in enumerate(LIBRARIES):
                soname = target["loader"] if library == "ld" else f"lib{library}.so.{sover}"
                real = root / "lib" / target["multiarch"] / soname
                symbols = dynamic_symbols(readelf, real, glibc=True)
                cross_check(abilists, zig, index, symbols, f"{triple} {soname}")
                stub = directory / "lib" / soname
                elf_stub(clang, lld, readelf, target["clang"], scratch, stub,
                         symbols, library, versions)
                reviewed = elf_list_symbols(remaining_base.pop(soname, {}))
                for key, (kind, size, _, default) in reviewed.items():
                    if key not in symbols or (kind, size, default) != (*symbols[key][:2], symbols[key][3]):
                        raise SystemExit(f"{triple} {soname}: {key} differs from glibc {glibc_list['floor']}")
                record(f"lib/{soname}", source=f"libc6 {target['deb']}: lib/{target['multiarch']}/{soname}, public versions",
                       symbols=len(symbols), checked="abilists at GLIBC_2.28")
            if remaining_base:
                raise SystemExit(f"{triple}: glibc base list names unknown sonames {sorted(remaining_base)}")
            system = {}
            claimed = {spelling.split("@", 1)[0] for rows in base.values() for spelling in rows}
            for library, row in linux_lists.items():
                symbols = elf_list_symbols(row["symbols"])
                names = {name for name, _ in symbols}
                if claimed & names:
                    raise SystemExit(f"{library}: overlaps other lists: {sorted(claimed & names)}")
                claimed.update(names)
                path = f"lib/{row['soname']}"
                versions = sorted({version for _, version in symbols if version})
                elf_stub(clang, lld, readelf, target["clang"], scratch, directory / path,
                         symbols, library, versions)
                system[library] = path
                record(path, source=f"tools/native-toolchain/linux/{library}.symbols",
                       floor=row["floor"], symbols=len(symbols))
            # LLVM crtbegin/crtend: __dso_handle and the init/fini array hooks,
            # against the floor's headers, never the invoking host's.
            floor_headers = ["-nostdlibinc", "-isystem", root / "usr/include" / target["multiarch"], "-isystem", root / "usr/include"]
            for name, source in (("crtbeginS.o", "crtbegin.c"), ("crtendS.o", "crtend.c")):
                command = [clang, f"--target={target['clang']}", *CRT_FLAGS, *floor_headers, "-c", builtins / source, "-o", directory / name]
                run(command)
                record(name, source=f"compiler-rt lib/builtins/{source}", flags=CRT_FLAGS)
            # Static LLVM libunwind, compiled against the floor's headers.
            headers = [*floor_headers, "-I", unwind / "include", f"-ffile-prefix-map={unwind}=libunwind"]
            objects = []
            for source in UNWIND_SOURCES:
                language = UNWIND_CXX_FLAGS if source.endswith(".cpp") else UNWIND_C_FLAGS if source.endswith(".c") else []
                obj = scratch / f"{triple}-{source}.o"
                run([clang, f"--target={target['clang']}", *UNWIND_FLAGS, *language, *headers, "-c", unwind / "src" / source, "-o", obj])
                objects.append(obj)
            run([ar, "rcsD", directory / "libunwind.a", *objects])
            record("libunwind.a", source="libunwind " + " ".join(UNWIND_SOURCES), flags=UNWIND_FLAGS,
                   c_flags=UNWIND_C_FLAGS, cxx_flags=UNWIND_CXX_FLAGS, headers="libc6-dev and linux-libc-dev at the floor")
            (directory / "libgcc_s.so").write_text("INPUT(libunwind.a)\n")
            record("libgcc_s.so", source="Linker script selecting the kit's LLVM unwinder")
            # C cleanup frames in static glibc use this personality. The Rust
            # runtime supplies its own language personality and builtins; never
            # resolve this remaining symbol from the host's libgcc_eh.
            personality = scratch / f"{triple}-gcc_personality_v0.o"
            personality_flags = ["-std=c11", "-O2", "-fPIC", "-fvisibility=hidden"]
            run([clang, f"--target={target['clang']}", *personality_flags, *floor_headers,
                 "-I", unwind / "include", "-c", builtins / "gcc_personality_v0.c", "-o", personality])
            run([ar, "rcsD", directory / "libcompiler_rt_personality.a", personality])
            record("libcompiler_rt_personality.a", source="compiler-rt lib/builtins/gcc_personality_v0.c",
                   flags=personality_flags, headers="libc6-dev, linux-libc-dev and LLVM libunwind")
            sonames = {library: target["loader"] if library == "ld" else f"lib{library}.so.{sover}" for library, sover in LIBRARIES}
            manifest["targets"][triple] = {
                # What a link names, in order around the program, runtime and foreign inputs.
                "interpreter": target["interpreter"],
                "options": target["options"],
                "start": ["Scrt1.o", "crti.o", "crtbeginS.o"],
                "unwind": "libunwind.a",
                "unwind_script": "libgcc_s.so",
                "libraries": [f"lib/{sonames[library]}" for library in LINK_ORDER],
                "system": system,
                "nonshared": "libc_nonshared.a",
                "end": ["crtendS.o", "crtn.o"],
                "static": {
                    "start": ["static/rcrt1.o", "static/crti.o", "crtbeginS.o"],
                    "end": ["crtendS.o", "static/crtn.o"],
                    "libraries": static_libraries,
                    "personality": "libcompiler_rt_personality.a",
                },
                "files": files,
            }
    allowlists = {
        family: {name: Path(path) for name, path in (spec.split("=", 1) for spec in rows)}
        for family, rows in (("macos", args.darwin_symbols), ("ios", args.ios_symbols))
    }
    zig_tbd = args.zig_libsystem.read_text()
    for apple in json.loads(args.apple_targets.read_text()).values():
        manifest["targets"][apple["triple"]] = darwin_kit(output, allowlists[apple["family"]], zig_tbd, apple)
    write_manifest(output, manifest)


if __name__ == "__main__":
    if sys.argv[1:2] == ["symbol-fixture"]:
        fixture_main(sys.argv[2:])
    elif sys.argv[1:2] == ["darwin-sdk-check"]:
        darwin_sdk_check(sys.argv[2:])
    elif sys.argv[1:2] == ["darwin-compiler-stubs"]:
        darwin_compiler_stubs(*sys.argv[2:])
    else:
        main()
