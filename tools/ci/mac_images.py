#!/usr/bin/env python3
"""Export the driver's Mach-O law images on Linux and verify and run them on Mac."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

BUCK = Path(".buck2/bin/buck2")
HARNESS = "root//:hirsel-core-driver-unittest-harness"
KIT = "root//tools/buck2/native-toolchain:kit"
RUNTIME = "root//:core-cranelift-runtime-fixtures[aarch64-apple-darwin]"
COMPILER = "root//:hirsel-cli-bin-hirsel"
MAC_RUNTIME = "root//:hirsel-core-rt-archives[aarch64-apple-darwin]"
CONTAINED = "contained_simd_and_trap"
ARCHIVE = "libcore_cranelift_fixture.a"
LAW_COUNTS = {
    "a_patched_macho_link_is_the_lld_link_of_the_edited_objects": 5,
    "an_edited_weak_copy_is_not_patched_over_the_copy_lld_kept": 1,
    "an_edited_weak_copy_under_a_strong_definition_falls_back": 4,
    "an_edited_static_patches_a_macho_image": 1,
    "a_function_body_edit_patches_a_macho_image": 3,
}
PARTS = {
    "resident": (LAW_COUNTS, (HARNESS, KIT)),
    "contained": ({CONTAINED: 1}, (COMPILER, MAC_RUNTIME, KIT, RUNTIME)),
}


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def images(root, counts):
    result = []
    for law, count in counts.items():
        paths = sorted((root / law).glob("*.macho"))
        if len(paths) != count:
            raise SystemExit(f"{law}: expected {count} images, found {len(paths)}")
        for path in paths:
            with path.open("rb") as stream:
                header = stream.read(32)
            if len(header) != 32:
                raise SystemExit(f"{path}: incomplete Mach-O header")
            magic, cpu, _, kind = struct.unpack_from("<IiiI", header)
            if (magic, cpu, kind) != (0xFEEDFACF, 0x0100000C, 2):
                raise SystemExit(f"{path}: expected an arm64 Mach-O executable")
            result.append(path)
    return result


def export_contained(root, compiler, runtime, kit):
    """Build the pinned SIMD fixture from its recipe and inspect the linked AOT code."""
    target = "aarch64-apple-darwin"
    libraries = Path("core").resolve()
    llvm = Path("tools/buck2/toolchains/llvm-files").resolve()
    image = root / CONTAINED / "simd.0.macho"
    image.parent.mkdir()
    with tempfile.TemporaryDirectory(prefix="hirsel-contained-") as directory:
        work = Path(directory)
        pkg = work / "wasm_laws"
        members = ["wasm_laws", "checkbox_rules", "wasm_numbers"]
        for name in members:
            shutil.copytree(libraries / "programs" / name, work / name)
        (work / "hirsel.hcfg").write_text(f"pkg_v1.Workspace(members: {json.dumps(members)})\n")
        prefix = work / "prefix"
        subprocess.run([compiler, "core-product", "--install", prefix, "--runtime", runtime,
                        "--target", target, "--link-kit", kit], check=True)
        args = ["--store", work / "store", "--package-store", work / "packages",
                "--code-store", work / "code"]
        recipe = subprocess.check_output(
            [prefix / "hirsel", "build", pkg, "--emit", "recipe", "--target", target,
             "--libraries", libraries, "--grant", "Foreign=hirsel.ai/wasm_laws@1/laws/Box",
             *args], cwd=work, text=True).strip()
        shutil.rmtree(pkg)
        subprocess.run([prefix / "hirsel", "build", "--recipe", recipe, "-o", image,
                        *args], cwd=work, check=True)
    symbols = subprocess.check_output([llvm / "bin/llvm-objdump", "--macho", "--syms", image],
                                      text=True)
    rows = [line.split() for line in symbols.splitlines()
            if line.endswith(" _hirsel.contained.artifact.0")]
    if len(rows) != 1 or "__TEXT,__text" not in rows[0] or int(rows[0][0], 16) % 65536:
        raise ValueError(f"{image}: expected one 64 KiB-aligned __TEXT,__text artifact: {rows}")


def export_resident(root, built):
    prefix = Path("tools/buck2/toolchains/llvm-files").resolve()
    env = dict(os.environ, LLVM_SYS_231_PREFIX=str(prefix),
               HIRSEL_LINK_KIT=str(Path(built[KIT]).resolve()), HIRSEL_EXPORT_DARWIN_IMAGES=str(root))
    subprocess.run([built[HARNESS], "resident_link::tests::"], check=True, env=env)


def manifest(root, part, images_only):
    counts, _ = PARTS[part]
    paths = images(root, counts)
    if part == "contained" and not images_only:
        paths.append(root / ARCHIVE)
    return {path.relative_to(root).as_posix(): sha256(path) for path in paths}


def export(root, part, images_only=False):
    root.mkdir(parents=True)
    _, targets = PARTS[part]
    if images_only:
        targets = tuple(target for target in targets if target != RUNTIME)
    built = json.loads(subprocess.check_output(
        [BUCK, "build", "-j4", "--show-json-output", *targets], text=True,
    ))
    if part == "resident":
        export_resident(root, built)
    else:
        export_contained(root, *(Path(built[key]).resolve() for key in (COMPILER, MAC_RUNTIME, KIT)))
        if not images_only:
            shutil.copyfile(built[RUNTIME], root / ARCHIVE)
    rows = manifest(root, part, images_only)
    (root / f"sha256-{part}.json").write_text(json.dumps(rows, indent=2, sort_keys=True) + "\n")


def verify(root, images_only=False):
    count = 0
    for part in PARTS:
        actual = manifest(root, part, images_only)
        expected = json.loads((root / f"sha256-{part}.json").read_text())
        if actual != expected:
            mismatch = sorted(name for name in actual.keys() | expected.keys()
                              if actual.get(name) != expected.get(name))
            raise SystemExit(f"Linux artifact digest mismatch ({part}): {mismatch}")
        count += len(actual)
    if images_only:
        print(f"Verified {count} Linux image digests")
    else:
        print(f"Verified {count - 1} Linux image digests and the native C fixture archive")


def run(root):
    failed = set()
    for source in images(root, {CONTAINED: 1, **LAW_COUNTS}):
        law = source.parent.name
        name, status = source.stem.rsplit(".", 1)
        with tempfile.TemporaryDirectory(prefix="hirsel-mac-law-") as scratch:
            work = Path(scratch)
            image = work / name
            shutil.copyfile(source, image)
            image.chmod(0o755)
            try:
                subprocess.run(["/usr/bin/codesign", "--verify", "--strict", image], check=True)
                if law == CONTAINED:
                    subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", "--options",
                                    "runtime", image], check=True)
                    subprocess.run(["/usr/bin/codesign", "--verify", "--strict", image], check=True)
                actual = subprocess.run([image], cwd=work, timeout=300).returncode
                if actual != int(status):
                    raise ValueError(f"expected exit {status}, saw {actual}")
            except (subprocess.SubprocessError, ValueError, OSError) as error:
                failed.add(law)
                print(f"{law}/{name}: {error}", flush=True)
            else:
                print(f"{law}/{name}: exit {actual}", flush=True)
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"failures={json.dumps(sorted(failed))}", file=output)
    return bool(failed)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("export", "verify", "run"))
    parser.add_argument("root", type=Path)
    parser.add_argument("--part", choices=PARTS)
    parser.add_argument("--images-only", action="store_true", help="omit the release C fixture archive")
    args = parser.parse_args()
    if (args.command == "export") != bool(args.part):
        parser.error("--part is required for export only")
    if args.images_only and args.command == "run":
        parser.error("--images-only applies to export and verify")
    root = args.root.resolve()
    match args.command:
        case "export":
            export(root, args.part, args.images_only)
        case "verify":
            verify(root, args.images_only)
        case "run":
            return run(root)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
