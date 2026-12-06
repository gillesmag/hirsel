"""Use the native toolchain proof's real linker and the audited symbol lists."""

import json
import os
from pathlib import Path
import re
import subprocess
import sys


def run(*command, **kwargs):
    return subprocess.run(command, check=True, text=True, **kwargs)


def darwin_symbols(clang, lld, kit, work):
    target = "aarch64-apple-darwin"
    row = json.loads((kit / "manifest.json").read_text())["targets"][target]
    platform, floor = row["platform_version_name"], row["floor"]

    def link(library, symbol):
        stub = kit / target / f"{library}.tbd"
        obj = work / "desktop.o"
        run(clang, f"--target={row['llvm_triple']}", "-x", "assembler", "-c", "-", "-o", obj,
            input=f".data\n.globl _probe\n_probe:\n.quad {symbol}\n")
        command = [lld, "-flavor", "darwin", "-arch", "arm64", "-platform_version", platform, floor, floor,
                   "-dylib", obj, stub, "-o", work / "desktop.dylib"]
        return subprocess.run(command, text=True, capture_output=True)

    for library, symbol in (
        ("QuartzCore", "_OBJC_CLASS_$_CAMetalLayer"),
        ("Foundation", "_OBJC_CLASS_$_NSMutableData"),
        ("Foundation", "_OBJC_CLASS_$_NSOperationQueue"),
        ("AudioToolbox", "_AudioUnitRender"),
        ("CoreFoundation", "_NSRunLoopCommonModes"),
        ("ScreenCaptureKit", "_OBJC_CLASS_$_SCStream"),
        ("CoreMedia", "_CMSampleBufferGetImageBuffer"),
        ("ApplicationServices", "_AXIsProcessTrusted"),
        ("Carbon", "_TISCopyCurrentKeyboardLayoutInputSource"),
        ("CoreServices", "_UCKeyTranslate"),
    ):
        outcome = link(library, symbol)
        if outcome.returncode:
            raise SystemExit(outcome.stderr)
    for library, symbol in (
        ("QuartzCore", "_OBJC_METACLASS_$_CAMetalLayer"),
        ("Foundation", "_NSRunLoopCommonModes"),
        ("ApplicationServices", "_CGEventPost"),
    ):
        outcome = link(library, symbol)
        if not outcome.returncode or f"undefined symbol: {symbol}" not in outcome.stderr:
            raise SystemExit(f"{library}: expected a refused reference to {symbol}: {outcome.stderr}")
    print("Mach-O: literal class, private audio reexport, and public ownership links passed")


def version_binding(readelf, image, libraries, *, glibc_floor=None):
    sections = run(readelf, "--version-info", "--dyn-syms", "--wide", image, capture_output=True).stdout
    owners = {}
    for line in sections.splitlines():
        if match := re.search(r"File: (\S+)", line):
            soname = match[1]
        if match := re.search(r"Name: (\S+).*Version: (\d+)", line):
            owners[match[2]] = (soname, match[1])
    if glibc_floor is not None:
        for owner, version in sorted(set(owners.values())):
            if version.startswith("GLIBC_"):
                match = re.fullmatch(r"GLIBC_(\d+(?:\.\d+)+)", version)
                if match is None or tuple(map(int, match[1].split("."))) > glibc_floor:
                    floor = ".".join(map(str, glibc_floor))
                    raise SystemExit(f"{image}: {owner} requires {version}, outside the glibc {floor} floor")
    resolved = {}
    for name, version, index in re.findall(r"\bUND\s+([^@\s]+)@(\S+) \((\d+)\)", sections):
        if index in owners:
            owner, node = owners[index]
            if node != version:
                raise SystemExit(f"{image}: {name} has inconsistent version {version} / {node}")
            resolved[name] = (owner, node)
    compared = {}
    for soname, rows, imports in libraries:
        expected = {}
        for spelling in rows:
            name, marker, version = spelling.partition("@@")
            if marker and name in imports:
                expected[name] = (soname, version)
        actual = {name: resolved.get(name) for name in imports}
        if actual != expected:
            raise SystemExit(f"{image}: version bindings {actual} differ from {expected}")
        compared.update(actual)
    print(f"ELF: linked version needs {compared}")


def glibc_math_abi(clang, kit, work, targets):
    manifest = json.loads((kit / "manifest.json").read_text())["targets"]
    for triple, rows in targets.items():
        target = manifest[triple]
        loader = Path(target["interpreter"]).name
        imports = [
            ("libc.so.6", rows["libc.so.6"], {"getauxval", "eventfd", "memfd_create", "pipe", "pipe2"}),
            ("libm.so.6", rows["libm.so.6"], {"logf", "sqrtf", "roundf", "llrint"}),
            (loader, rows[loader], {"__tls_get_addr"}),
        ]
        obj = work / f"{triple}-glibc-math-abi.o"
        image = obj.with_suffix(".so")
        assembly = ".data\n" + "".join(f".quad {symbol}\n" for _, _, names in imports for symbol in sorted(names))
        run(clang, f"--target={triple}", "-x", "assembler", "-c", "-", "-o", obj, input=assembly)
        run(kit / "ld.lld", "-shared", "-z", "defs", obj,
            *(kit / triple / library for library in target["libraries"]), "-o", image)
        print(f"{triple}: glibc math and ABI imports")
        version_binding("readelf", image, imports, glibc_floor=(2, 28))


def sqlite_floor(kit, work, sqlite, glibc):
    libraries = kit / "x86_64-unknown-linux-gnu" / "lib"
    image = work / "sqlite-floor.so"
    # Link every member against the audited DSOs alone. libc_nonshared.a can
    # satisfy fstat even though a host DSO only provides it at GLIBC_2.33.
    run(kit / "ld.lld", "-shared", "-z", "defs", "--whole-archive", sqlite, "--no-whole-archive",
        libraries / "libc.so.6", libraries / "libm.so.6", libraries / "libpthread.so.0", "-o", image)
    version_binding("readelf", image, [("libc.so.6", glibc, {"__fxstat"})], glibc_floor=(2, 28))
    print("ELF: every SQLite archive member links within the glibc 2.28 floor")


def linux_image(llvm, kit, work, source, sqlite, glibc, xkb):
    triple = "x86_64-unknown-linux-gnu"
    clang, ar = (llvm / "bin" / name for name in ("clang", "llvm-ar"))
    readelf = "readelf"
    kit = kit / triple
    runner = work / "system-runner.c"
    runner.write_text("int hfl_system_libraries(void); int main(void) { return hfl_system_libraries(); }\n")
    obj = work / "system-libraries.o"
    start = work / "system-runner.o"
    archive = work / "system-libraries.a"
    run(clang, "-x", "c", "-std=c11", "-O2", "-fno-pic", "-fno-pie", "-c", source, "-o", obj)
    run(clang, "-std=c11", "-O2", "-fno-pic", "-fno-pie", "-c", runner, "-o", start)
    run(ar, "rcsD", archive, obj)
    image = work / "system-libraries"
    run(kit.parent / "ld.lld", "-dynamic-linker", "/lib64/ld-linux-x86-64.so.2",
        kit / "Scrt1.o", kit / "crti.o", start, archive, "--whole-archive", sqlite, "--no-whole-archive",
        kit / "lib/libwayland-client.so.0", kit / "lib/libxkbcommon.so.0", kit / "lib/libc.so.6",
        kit / "lib/libm.so.6", kit / "lib/libpthread.so.0", kit / "libc_nonshared.a", kit / "crtn.o", "-o", image)
    version_binding(readelf, image, [
        ("libc.so.6", glibc, {"malloc", "fcntl"}),
        (xkb["soname"], xkb["symbols"], {"xkb_context_new", "xkb_context_unref"}),
    ])
    relocations = run(readelf, "--relocs", "--wide", image, capture_output=True).stdout
    copied = set(re.findall(r"\bR_X86_64_COPY\s+\w+\s+(wl_\w+_interface)\b", relocations))
    expected = {"wl_registry_interface", "wl_surface_interface"}
    symbols = run(readelf, "--dyn-syms", "--wide", image, capture_output=True).stdout
    copy_sizes = {
        name: int(size) for size, name in re.findall(r"\b(\d+)\s+OBJECT\s+GLOBAL\s+DEFAULT\s+\d+\s+(wl_\w+_interface)\b", symbols)
        if name in copied
    }
    if copy_sizes != dict.fromkeys(expected, 40):
        raise SystemExit(f"Wayland protocol has 40-byte interfaces on LP64, linked copy relocations: {copy_sizes}")
    print(f"ELF: Wayland copy relocations {copy_sizes}")
    return image


def main():
    llvm, kit, work, source, sqlite, glibc, xkb = map(Path, sys.argv[1:])
    os.environ["LD_LIBRARY_PATH"] = str(llvm / "lib")
    os.environ["LC_ALL"] = "C"
    darwin_symbols(llvm / "bin/clang", kit / "ld.lld", kit, work)
    glibc_targets = json.loads(glibc.read_text())["targets"]
    glibc_math_abi(llvm / "bin/clang", kit, work, glibc_targets)
    libc = glibc_targets["x86_64-unknown-linux-gnu"]["libc.so.6"]
    sqlite_floor(kit, work, sqlite, libc)
    linux_image(llvm, kit, work, source, sqlite, libc, json.loads(xkb.read_text()))


if __name__ == "__main__":
    main()
