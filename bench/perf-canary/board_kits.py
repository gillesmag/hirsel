"""Build the inputs of a scheduled suite inside its Buck action."""

from argparse import Namespace
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile


def store_kit(name, kit, work, artifacts, llvm):
    from measurement_artifacts import sha256
    import store_bench
    import store_disk_bench

    kit.mkdir()
    build = work / "store"
    build.mkdir()
    if name == "store-memory":
        store_bench.prepare_inputs(build)
        images = {}
        for profile in store_bench.PROFILES:
            store_bench.build_hirsel(artifacts, build, ".", profile, os.environ, admit=False)
            images[profile] = f"hirsel-{profile}"
    else:
        manifest = store_disk_bench.disk_inputs(build)
        images = {}
        for profile in store_disk_bench.PROFILES:
            binary = store_disk_bench.build_hirsel(
                artifacts["compiler"], artifacts["runtime"], llvm / "bin/hirsel-clang",
                build, manifest, profile, ".", os.environ, launcher=(),
            )
            images[profile] = binary.name
    pins = {"toolchain": artifacts["compiler_sha256"], "runtime": artifacts["runtime_archive_sha256"]}
    for profile, image in images.items():
        shutil.copy2(build / image, kit / image)
        shutil.copy2(build / f"{image}-build.json", kit / f"{image}-build.json")
        pins[profile] = sha256(kit / image)
    return {"images": images, "pins": pins}


def vendor(rust, inputs):
    """Lay out Cargo directory sources from the exact package archives in Buck."""
    from measurement_artifacts import sha256

    crates = rust / "vendor"
    crates.mkdir()
    config = ['[source.crates-io]', 'replace-with = "locked"', '[source.locked]', 'directory = "vendor"']
    packages = tomllib.loads((rust / "Cargo.lock").read_text())["package"]
    for package in packages:
        origin = package.get("source")
        if origin is None:
            continue
        name = package["name"]
        key = f"{name}-{package['version']}"
        checksum = package.get("checksum")
        target = crates / key
        if checksum:
            if origin != "registry+https://github.com/rust-lang/crates.io-index":
                raise ValueError(f"unknown registry for {name}: {origin}")
            shutil.copytree(inputs / "crates" / key, target)
        else:
            url, _, revision = origin.removeprefix("git+").partition("?rev=")
            requested, _, locked = revision.partition("#")
            if requested != locked or not locked:
                raise ValueError(f"unpinned Git crate {name}")
            source = inputs / f"git-{locked}"
            if name == "tokio":
                source /= "tokio"
            shutil.copytree(source, target)
            manifest = target / "Cargo.toml"
            body = manifest.read_text()
            stripped = body.removesuffix("[lints]\nworkspace = true\n")
            if stripped != body:
                manifest.chmod(0o644)
                manifest.write_text(stripped)
            config.extend([f'[source."{url}?rev={locked}"]', f'git = "{url}"',
                           f'rev = "{locked}"', 'replace-with = "locked"'])
        checks = {str(path.relative_to(target)): sha256(path) for path in target.rglob("*") if path.is_file()}
        (target / ".cargo-checksum.json").write_text(json.dumps({"package": checksum, "files": checks}))
    (rust / ".cargo").mkdir()
    (rust / ".cargo/config.toml").write_text("\n".join(config) + "\n")


def checkbox_kit(kit, work, source, artifacts, cargo, inputs):
    from checkbox_perf import prepare
    from measurement_artifacts import sha256

    kit.mkdir()
    from library_root import library_root

    libraries = library_root(work / "libraries", ("checkbox", "checkbox_rules", "wasm_numbers", "runner", "store", "claim_rule"), {})
    executable, wants = prepare(work / "checkbox", artifacts, libraries=libraries)
    rust = source / "bench/wire"
    vendor(rust, inputs)
    target = work / "wire-target"
    subprocess.run([cargo, "build", "--offline", "--release", "--locked", "--target-dir", target, "-j2",
                    "--bin", "wire-reference", "--bin", "wire-load"], cwd=rust, check=True)
    for path in (executable, wants, target / "release/wire-reference", target / "release/wire-load"):
        shutil.copy2(path, kit / path.name)
    images = {"hirsel": "checkbox", "rust": "wire-reference"}
    pins = {engine: sha256(kit / image) for engine, image in images.items()}
    pins.update(client=sha256(kit / "wire-load"), sdk=sha256(kit / "wants.bin"))
    return {"images": images, "loader": "wire-load", "wants": "wants.bin", "pins": pins}


def build_kit(name, inputs, kit, work):
    source = work / "source"
    shutil.copytree(inputs / "source", source)
    for directory in ("bench/awfy", "core/tools", "tools", "tools/tests"):
        sys.path.insert(0, str(source / directory))
    from measurement_artifacts import SHIPPING, sha256
    from scratch_xdg import scratch_xdg

    llvm = source / "tools/buck2/toolchains/llvm-files"
    rust = inputs / "rustc"
    rustc = rust / "bin/rustc"
    cargo = inputs / "cargo/bin/cargo"
    clang = llvm / "bin"
    peer = inputs / "peer-tools"
    os.environ.update(
        PATH=f"{rust / 'bin'}:{peer / 'bin'}:{clang}:{inputs / 'node/bin'}:{os.defpath}",
        LD_LIBRARY_PATH=f"{llvm / 'engine'}:{llvm / 'lib'}",
        HIRSEL_CONFIG_EXPORTER=str(source / "config-exporter"),
        HIRSEL_JOBS="2", HIRSEL_MEMORY_LIMIT="2G",
        XDG_DATA_HOME=str(work / "data"),
        HOME=str(work), TMPDIR=str(work), CARGO_HOME=str(work / "cargo"),
        HIRSEL_PERF_CARGO=str(cargo), RUSTC=str(rustc),
        RUSTFLAGS="-C linker=cc",
        SOURCE_DATE_EPOCH="946684800", LC_ALL="C",
        **scratch_xdg(work / "cache", work / "state"),
    )
    compiler = (inputs / "native-tools/hirsel").resolve(strict=True)
    runtime = inputs / "runtime/x86_64-unknown-linux-gnu/libhirsel_core_rt.a"
    identity = dict(compiler=str(compiler), runtime=str(runtime), compiler_build_profile="release",
                    runtime_archive_profile=SHIPPING, compiler_sha256=sha256(compiler),
                    runtime_archive_sha256=sha256(runtime), diagnostic=False, target="x86_64-unknown-linux-gnu")
    if name.startswith("store-"):
        data = store_kit(name, kit, work, identity, llvm)
    elif name == "checkbox":
        data = checkbox_kit(kit, work, source, identity, cargo, inputs)
    elif name == "frames":
        from pair_frames import prepare

        prepare(source, identity, rustc, kit)
        return
    else:
        from perf_suites import prepare

        suite, _, shard = name.partition("-")
        artifacts = work / "shipping.json"
        artifacts.write_text(json.dumps(identity))
        tools = {"ld": clang / "ld.lld", "rustc": rustc, "cargo": cargo,
                 "clang": clang / "clang", "clang++": clang / "clang++", "cmake": inputs / "cmake/bin/cmake"}
        tools = {key: sha256(path) for key, path in tools.items() if path.is_file()}
        prepare(Namespace(
            suite=suite, shard=shard or None, artifacts=artifacts, kit=kit, work=work, jobs=2,
            sources={peer: inputs / peer for peer in ("awfy", "resid", "langarena", "goose-source")},
            goose=inputs / "goose/goose", tools=tools, strip=inputs / "strip",
            probe_bundle=inputs / "probe-bundle", packages=None,
            sdk_node_dist=inputs / "node", sdk_tarballs=[inputs / key for key in ("typescript", "node-types", "undici-types")],
            rust_toolchain=rust, cargo=cargo, peer_tools=peer, vendor=lambda project: vendor(project, inputs),
        ))
        return
    (kit / "sr-inputs.json").write_text(json.dumps(data))


def peer_tools(inputs, output):
    sys.path.insert(0, str(inputs))
    from deb_unpack import unpack_deb

    output.mkdir()
    sysroot = output / "sysroot"
    sysroot.mkdir()
    for package in sorted(inputs.glob("*.deb")):
        unpack_deb(package, sysroot, rooted_links=True)
    # Ubuntu's linker scripts use the merged-/usr aliases created by the base image.
    for directory in ("lib", "lib64"):
        (sysroot / directory).symlink_to(f"usr/{directory}", target_is_directory=True)
    # The gcc-13 dev packages link sanitizer, OpenMP and shared libstdc++ runtimes
    # (and share docs) from packages the sysroot does not carry. No peer links
    # them, and the board snapshots kits by following every link, so the sysroot
    # holds only links that resolve inside it.
    for path in sorted(sysroot.rglob("*")):
        if path.is_symlink() and not path.exists():
            path.unlink()
    shutil.copytree(inputs / "llvm", output / "llvm")
    bin_dir = output / "bin"
    bin_dir.mkdir()
    commands = {"cc": ("clang", ""), "c++": ("clang++", "-static-libstdc++")}
    for name, (clang, flags) in commands.items():
        wrapper = bin_dir / name
        wrapper.write_text(f'''#!/bin/sh
set -eu
root="$(cd "${{0%/*}}/.." && pwd)"
exec "$root/llvm/bin/{clang}" -Qunused-arguments --sysroot="$root/sysroot" \
    --gcc-install-dir="$root/sysroot/usr/lib/gcc/x86_64-linux-gnu/13" \
    --ld-path="$root/llvm/bin/ld.lld" {flags} "$@"
''')
        wrapper.chmod(0o755)


def unpack(archive, output, prefix):
    if archive.suffix == ".zip":
        output.mkdir()
        with zipfile.ZipFile(archive) as package:
            target = output / prefix
            target.write_bytes(package.read(prefix))
            target.chmod(0o755)
        return
    with tempfile.TemporaryDirectory(dir=output.parent) as temp, tarfile.open(archive) as package:
        package.extractall(temp, filter="data")
        shutil.move(Path(temp) / prefix, output)


if __name__ == "__main__":
    if sys.argv[1] == "unpack":
        archive, destination, prefix = sys.argv[2:]
        unpack(Path(archive), Path(destination), prefix)
    elif sys.argv[1] == "peer-tools":
        provided, destination = sys.argv[2:]
        peer_tools(Path(provided).absolute(), Path(destination).absolute())
    else:
        name, provided, destination = sys.argv[1:]
        kit = Path(destination).absolute()
        with tempfile.TemporaryDirectory(dir=kit.parent) as work:
            build_kit(name, Path(provided).absolute(), kit, Path(work))
