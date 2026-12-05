#!/usr/bin/env python3
"""Export one Swift package consumed by Mac CI."""

import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
IOS_TARGETS = ("aarch64-apple-ios", "aarch64-apple-ios-sim")
PACKAGES = {
    "SimGate": ("fixture.hirsel", "sim_gate"),
    "SimGateAlternate": ("fixture.hirsel", "sim_gate"),
    "CounterGate": ("counter_embed.hirsel", "counter_gate"),
}
PACKAGE = '''pkg_v1.Package(
    name: "local/sim_gate",
    version: "1.0.0",
    min_hirsel: "0.4.4",
    charge: ChargeV1,
    sources: [("fixture.hirsel", "main"), ("counter.hirsel", "counter"),
              ("ingress_fixture.hirsel", "ingress_fixture")],
    dependencies: [
        ("std", Toolchain(package: "std", major: 1, authority: [])),
        ("store", Path(package: "store", major: 1, path: "../store", authority: [Dir, Clock, Random, Tasks, Telemetry])),
        ("runner", Path(
            package: "runner",
            major: 1,
            path: "../runner",
            authority: [Dir, Net, Clock, Random, Stderr, Process, Tasks, Args, Secret, Cred, Telemetry],
        )),
    ],
)
'''


def export(compiler, package, output):
    output.mkdir(parents=True, exist_ok=True)
    filename, package_name = PACKAGES[package]
    source = (HERE / filename).read_text()
    if package == "SimGateAlternate":
        alternate = source.replace("n + 7u64", "n + 8u64")
        assert source != alternate
        source = alternate
    with tempfile.TemporaryDirectory(prefix="hirsel-swift-inputs-") as directory:
        workspace = Path(directory)
        libraries = workspace / "libraries"
        programs = libraries / "programs"
        programs.mkdir(parents=True)
        (workspace / "hirsel.hcfg").write_text(
            'pkg_v1.Workspace(members: ["claim_rule", "store", "runner", "app"])\n'
        )
        for name in ("core", "std"):
            (libraries / name).symlink_to(ROOT / "core" / name, target_is_directory=True)
        for name in ("runner", "store", "claim_rule"):
            staged = workspace / name
            shutil.copytree(ROOT / "core/programs" / name, staged)
            (programs / name).symlink_to(staged, target_is_directory=True)

        app = workspace / "app"
        app.mkdir()
        (app / "hirsel.hcfg").write_text(PACKAGE.replace('name: "local/sim_gate"', f'name: "local/{package_name}"'))
        (app / "fixture.hirsel").write_text(source)
        shutil.copyfile(HERE / "counter.hirsel", app / "counter.hirsel")
        shutil.copyfile(ROOT / "core/programs/runner/fixtures/ingress.hirsel",
                        app / "ingress_fixture.hirsel")
        subprocess.run(
            [compiler, "sdk", "swift", app, "--libraries", libraries,
             "--store", workspace / "compiler-store", '--set', 'build.root_limit=1073741824',
             "-o", output / package],
            # Scratch package cache and store-key state: build actions have no HOME.
            env={**os.environ, "XDG_CACHE_HOME": str(workspace / "cache"),
                 "XDG_STATE_HOME": str(workspace / "state")},
            check=True,
        )
    kernel, = output.glob("hirsel-client-*")
    (output / "kernel-name").write_text(kernel.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", choices=PACKAGES)
    parser.add_argument("output", type=Path)
    for name in ("driver", "kit", "mac-runtime", "mac-embed", "ios-embed"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="hirsel-swift-installation-") as directory:
        prefix = Path(directory) / "prefix"
        install = [args.driver.resolve(), "core-product", "--install", prefix,
                   "--link-kit", args.kit.resolve()]
        subprocess.run(
            [*install, "--target", "aarch64-apple-darwin", "--runtime", args.mac_runtime.resolve(),
             "--embed-runtime", args.mac_embed.resolve()],
            cwd=ROOT, check=True,
        )
        for triple in IOS_TARGETS:
            archive = args.ios_embed.resolve() / triple / "libhirsel_core_rt.a"
            subprocess.run([*install, "--target", triple, "--embed-runtime", archive],
                           cwd=ROOT, check=True)
        export(prefix / "hirsel", args.package, args.output.resolve())


if __name__ == "__main__":
    main()
