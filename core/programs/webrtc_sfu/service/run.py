#!/usr/bin/env python3
"""Build and run the SFU deployment (webrtc.md N1): the room place, signal.serve and the
TURN relay in one Hirsel process on 127.0.0.1, serving the call page at http://<listen>/.

    python3 core/programs/webrtc_sfu/service/run.py --hirsel <hirsel> --work /tmp/sfu -- \\
        --rooms 1 --participants 17 --unit-bytes 268435456 --down-tracks 12
"""
import argparse
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[4] / 'tools/toolchain-dist'))
import hcfg

PROGRAM = Path(__file__).resolve().parent
ROOT = PROGRAM.parents[3]
N_PLACE = "1048576"


def library(name):
    directory = ROOT / "core" / name
    return [
        {"file": str(file), "modules": list(relative.with_suffix("").parts), "signatures": name == "core"}
        for file in sorted(directory.rglob("*.hirsel"))
        if (relative := file.relative_to(directory)).parts[0] != "tests"
    ]


def inputs(work, root_package=PROGRAM):
    """Core, std and the root package's transitive path dependencies."""
    core, std = {"name": "core", "version": "1"}, {"name": "std", "version": "1"}
    packages = [
        {"package": core, "dependencies": [], "sources": library("core")},
        {"package": std, "dependencies": [core], "sources": library("std")},
    ]
    done = {}

    def visit(directory):
        directory = directory.resolve()
        if directory in done:
            return done[directory]
        manifest = hcfg.package(directory)
        dependencies = [core]
        for name, dep in manifest.get("dependencies", {}).items():
            dependencies.append(visit(directory / dep["path"]) if "path" in dep else {"name": name, "version": str(dep["major"])})
        program = manifest.get("program", {}).get("module")
        package = {"name": manifest["name"], "version": str(manifest["version"].split(".")[0])}
        toolchain = (
            package["name"] in ("runner", "store")
            and package["version"] == "1"
            and directory == (ROOT / "core/programs" / package["name"]).resolve()
        )
        packages.append({"package": package, "dependencies": dependencies, "toolchain": toolchain, "sources": [
            {"file": str(directory / file), "modules": module.split("."), "signatures": False}
            for file, module in manifest["sources"].items()
            if module != program or directory == root_package
        ]})
        done[directory] = package
        return package

    visit(root_package)
    path = work / "inputs.json"
    path.write_text(json.dumps({"core": core, "packages": packages}) + "\n")
    return path


def build(compiler, work, web, prefix=(), *, runtime=None):
    work.mkdir(parents=True, exist_ok=True)
    executable = work / "sfu"
    with tempfile.TemporaryDirectory(prefix="sfu-source-", dir=work) as scratch:
        libraries = Path(scratch)
        package = package_workspace(libraries)
        command = [
            *prefix, compiler, "build", package, "--libraries", libraries,
            "--source-core", "--store", work / "compiler-store", "--grant", f"ReadOnlyDir={web}",
            "--grant", "Tasks", "--grant", "Clock", "--grant", "Random", "--grant", "Telemetry", "--grant", "Stdout",
            "--grant", "Net=Listen 127.0.0.1/32 0-65535;UdpBind 127.0.0.1/32 0-65535;UdpSend 127.0.0.1/32 1-65535;"
                       "Connect 127.0.0.1/32 1-65535",
            "--set", f"build.root_limit={4 << 30}", "-o", executable,
        ]
        if runtime is not None:
            command += ["--runtime", runtime]
        subprocess.run(command, check=True, cwd=ROOT)
    return executable


def package_workspace(libraries):
    """Copy the service with its checked package declarations and path dependencies."""
    programs = libraries / "programs"
    source_root = ROOT / "core/programs"
    members = set()

    def copy(directory):
        relative = directory.relative_to(source_root)
        if relative in members:
            return
        members.add(relative)
        manifest = hcfg.package(directory)
        files = {"hirsel.hcfg", *manifest["sources"], *manifest["tests"]["sources"]}
        for _, module in hcfg.option(manifest["foreign"]) or []:
            fields = module["fields"]
            if module["case"] == "Native":
                files.update(archive["file"] for archive in fields["archives"])
            else:
                files.add(fields["file"])
        for filename in sorted(files):
            dst = programs / relative / filename
            dst.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(directory / filename, dst)
        for dependency in manifest["dependencies"].values():
            if "path" in dependency:
                copy((directory / dependency["path"]).resolve())

    for library_name in ("core", "std"):
        (libraries / library_name).symlink_to(ROOT / "core" / library_name, target_is_directory=True)
    copy(PROGRAM)
    hcfg.workspace(programs, sorted(str(member) for member in members))
    return programs / PROGRAM.relative_to(source_root)


def same_executable(left, right):
    try:
        return os.path.samefile(left, right)
    except OSError:
        return False


def mise_executable(name, mise):
    result = subprocess.run([mise, "which", name], capture_output=True, text=True)
    if result.returncode != 0:
        return None
    candidate = Path(result.stdout.strip())
    if candidate.is_file() and os.access(candidate, os.X_OK):
        return str(candidate)
    return None


def host_executable(name):
    found = shutil.which(name)
    mise = shutil.which("mise")
    if mise and (found is None or same_executable(found, mise)):
        resolved = mise_executable(name, mise)
        if resolved:
            return resolved
    return found or name


def prepare_web(compiler, executable, web):
    """The SDK bindings `hirsel sdk ts` writes for this place, the page, and its bundle."""
    generated = web / "generated"
    generated.mkdir(parents=True, exist_ok=True)
    subprocess.run([compiler, "sdk", "ts", executable, "--output", generated, "--set", f"place.n_place={N_PLACE}"], check=True, cwd=ROOT)
    shutil.copyfile(PROGRAM / "index.html", web / "index.html")
    npm = host_executable("npm")
    subprocess.run([
        npm, "exec", "--yes", "--package=esbuild@0.25.12", "--", "esbuild", PROGRAM / "page.ts", "--bundle",
        "--format=esm", f"--alias:generated={generated}", f"--outfile={web / 'client.js'}",
    ], check=True, cwd=ROOT)


def command(executable, listen, args):
    return [executable, f"--hirsel-n-place={N_PLACE}", "--listen", listen,
            "--origin", f"http://{listen}", "--relay-allocations", "16", *args]


def wait_for_listener(server, listen, seconds=60):
    host, port = listen.rsplit(":", 1)
    end = time.monotonic() + seconds
    while True:
        if server.poll() is not None:
            raise RuntimeError(f"service exited before listening (status {server.returncode})")
        if time.monotonic() > end:
            raise RuntimeError("service did not listen")
        try:
            with socket.create_connection((host, int(port))):
                return
        except OSError:
            time.sleep(0.05)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--hirsel", type=Path, required=True)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--listen", default="127.0.0.1:7800")
    parser.add_argument("--build-only", action="store_true")
    parser.add_argument("service_args", nargs=argparse.REMAINDER,
                        help="after --: --rooms N --participants N --unit-bytes N --down-tracks N, then optional service flags (local TURN allocation default: 16)")
    args = parser.parse_args()
    compiler, work = args.hirsel.resolve(), args.work.resolve()
    web = work / "web"
    web.mkdir(parents=True, exist_ok=True)
    executable = build(compiler, work, web)
    prepare_web(compiler, executable, web / "dist")
    if args.build_only:
        print(executable)
        return 0
    rest = args.service_args[1:] if args.service_args[:1] == ["--"] else args.service_args
    with subprocess.Popen(command(executable, args.listen, rest), cwd=ROOT) as server:
        wait_for_listener(server, args.listen)
        print(f"http://{args.listen}/", flush=True)
        try:
            return server.wait()
        except KeyboardInterrupt:
            return server.wait()


if __name__ == "__main__":
    sys.exit(main())
