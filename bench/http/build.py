"""Build the locked reference servers and the source-based Hirsel fixtures."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from allocations import clang_driver, go_link_flags, link_flags

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT))

MICRO = ROOT / "bench/micro/http"
PINNED_CC = ROOT / "tools/buck2/toolchains/llvm-files/bin/hirsel-clang"
CAPPED = ROOT / "tools/capped"
COMPILER = "//:hirsel-cli-bin-hirsel"
RUNTIME = "//:core-driver-runtime-pic"

sys.path.insert(0, str(ROOT / "core/tools"))
from scratch_xdg import scratch_xdg


def run(command, *, cwd=ROOT, capture=False, extra_env=None):
    env = {**os.environ, "HIRSEL_MEMORY_LIMIT": "2G", **(extra_env or {})}
    return subprocess.run(command, cwd=cwd, env=env, text=True, check=True,
                          stdout=subprocess.PIPE if capture else sys.stderr).stdout


def buck(profile, targets):
    if profile == "release" and "HIRSEL_PERF_ARTIFACTS" in os.environ:
        from measurement_artifacts import dispatched_outputs

        return {label.removeprefix("root"): Path(path) for label, path in dispatched_outputs(targets).items()}
    output = run([ROOT / ".buck2/bin/buck2", "build",
                  "--target-platforms", f"//tools/buck2:{profile}", "--show-output", *targets],
                 capture=True)
    artifacts = dict(line.removeprefix("root").split(maxsplit=1)
                     for line in output.splitlines() if line.startswith("root//:"))
    return {label: ROOT / artifacts[label] for label in targets}


def cargo(workspace, binaries, frame_pointers=False, link=()):
    env = {"RUSTFLAGS": "-Cforce-frame-pointers=yes"} if frame_pointers else {}
    command = [CAPPED, "cargo", "build", "--manifest-path", workspace / "Cargo.toml",
               "--workspace", "--all-targets", "--locked", "--release", "--message-format=json"]
    if link:
        command += ["--config", "build.rustflags=" + json.dumps([f"-Clink-arg={arg}" for arg in link])]
    output = run(command, capture=True, extra_env=env)
    result = {}
    for line in output.splitlines():
        row = json.loads(line)
        if row.get("executable") and not row["profile"]["test"]:
            name = row["target"]["name"]
            if name in binaries:
                result[name] = Path(row["executable"])
    if set(result) != set(binaries):
        raise RuntimeError(f"missing Rust artifacts: {set(binaries).difference(result)}")
    return result


def manifest_for(fixture, source):
    from std_native import Contract, manifest

    return manifest(ROOT, Contract(fixture, 0, "", "", True, test_of="http"), source)


def service_manifest(fixture):
    from store_tests import inputs

    base = inputs(ROOT)
    packages = base["packages"]
    packages.append({
        "package": {"name": "bench", "version": "1"},
        "dependencies": [packages[0]["package"], packages[1]["package"], packages[-1]["package"]],
        "sources": [{"file": str(fixture), "modules": ["service"], "signatures": False}],
    })
    return base


def native(tools, paths, output, entry, document, service=False, cc=PINNED_CC):
    manifest = paths / f"{output.name}-inputs.json"
    manifest.write_text(json.dumps(document))
    command = [CAPPED, tools[COMPILER], "build", "--release", "--backend", "llvm",
               "--source-core", "--inputs", manifest, "--entry", entry,
               "--runtime", tools[RUNTIME], "--cc", cc,
               "--store", paths / "native-build", "-o", output, "--grant", "Clock", "--grant", "Stdout"]
    # Compile in this capped process, without a resident compiler outliving the scratch.
    private_homes = dict(HIRSEL_NO_RESIDENT="1", XDG_DATA_HOME=str(paths / f"{output.name}-data"),
                         **scratch_xdg(paths / f"{output.name}-cache", paths / f"{output.name}-state"))
    if service:
        directory = paths / "hirsel-db"
        directory.mkdir()
        try:
            command += ["--dir", directory, '--set', 'build.root_limit=1073741824',
                        "--grant", "Tasks", "--grant", "Random", "--grant", "Stderr",
                        "--grant", "Net=Connect 127.0.0.1/32 1-65535;Listen 127.0.0.1/32 0-65535"]
            run(command, extra_env=private_homes)
        finally:
            directory.rmdir()
    else:
        # Keep the former 64 MiB default for the B1 server.
        run([*command, '--set', f"build.root_limit={64 << 20}", "--debug-lines", "on", "--grant", "Stderr",
             "--grant", "Net=Listen 127.0.0.1/32 0-65535"],
            extra_env=private_homes)
    return output


def build_b1(paths):
    fixtures = MICRO / "hirsel.hirsel"
    source = paths / "http.hirsel"
    source.write_text((ROOT / "core/std/http.hirsel").read_text() + "\n" + fixtures.read_text())
    tools = buck("profiling", (COMPILER, RUNTIME))
    compare = cargo(MICRO, ("http-b1-tokio", "http-b1-hyper"), frame_pointers=True)
    binaries = {key.removeprefix("http-b1-"): path for key, path in compare.items()}
    binaries["hirsel"] = native(tools, paths, paths / "hirsel-b1", "std@1/http/b1_main",
                                manifest_for(fixtures, source))
    return binaries, source


def build_services(paths, with_allocations):
    tools = buck("release", (COMPILER, RUNTIME))
    axum = cargo(HERE / "rust", ("http-service-axum",))["http-service-axum"]
    shutil.copy2(axum, paths / "axum")
    for package, binary in (("server", "go"), ("load", "load")):
        run([CAPPED, "go", "build", "-mod=readonly", "-o", paths / binary, f"./{package}"],
            cwd=HERE / "go")
    fixture = HERE / "service.hirsel"
    document = service_manifest(fixture)
    native(tools, paths, paths / "hirsel", "bench@1/service/main", document, service=True)
    if with_allocations:
        flags = link_flags(paths)
        axum = cargo(HERE / "rust", ("http-service-axum",), link=flags)["http-service-axum"]
        shutil.copy2(axum, paths / "axum-allocations")
        run([CAPPED, "go", "build", "-mod=readonly", "-o", paths / "go-allocations",
             *go_link_flags(flags), "./server"],
            cwd=HERE / "go")
        native(tools, paths, paths / "hirsel-allocations", "bench@1/service/main", document,
               service=True, cc=clang_driver(paths, PINNED_CC, flags))
