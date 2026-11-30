"""Run the generated package in a hosted XCTest on macOS and a fresh iOS simulator."""

import argparse
from contextlib import contextmanager
import json
import os
import re
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import threading
import time

from tls_fixture import serve

HERE = Path(__file__).resolve().parent


def run(*command, **kwargs):
    return subprocess.run(command, check=True, **kwargs)


def simctl(*args, **kwargs):
    return run("xcrun", "simctl", *args, **kwargs)


@contextmanager
def simulator(cert=None):
    simctl("list", "runtimes")
    runtimes = json.loads(simctl("list", "runtimes", "--json", capture_output=True, text=True).stdout)
    ios = [row for row in runtimes["runtimes"]
           if row["isAvailable"] and row["identifier"].startswith("com.apple.CoreSimulator.SimRuntime.iOS-")
           and tuple(int(n) for n in row["version"].split(".")) >= (26, 0)]
    runtime = max(ios, key=lambda row: tuple(int(n) for n in row["version"].split(".")))
    devices = json.loads(simctl("list", "devicetypes", "--json", capture_output=True, text=True).stdout)
    phones = [device for device in devices["devicetypes"] if device["productFamily"] == "iPhone"]
    # Prefer the newest phone supported by the installed runtime.
    version = [int(n) for n in runtime["version"].split(".")]
    major, minor, patch = (version + [0, 0])[:3]
    encoded = (major << 16) | (minor << 8) | patch
    device = next(row for row in phones if row["minRuntimeVersion"] <= encoded <= row["maxRuntimeVersion"])
    udid = simctl("create", "Hirsel-CI", device["identifier"], runtime["identifier"],
                  capture_output=True, text=True).stdout.strip()
    try:
        print(f"Simulator {udid} pinned to {runtime['identifier']}, {device['identifier']}", flush=True)
        simctl("boot", udid)
        simctl("bootstatus", udid, "-b")
        if cert is not None:
            simctl("keychain", udid, "add-root-cert", cert)
        yield udid
    finally:
        simctl("delete", udid)


def write_symbols(work):
    framework = work / "SimGate/SimGateCore.xcframework"
    prefixes = {}
    for slice_name in ("ios-arm64-simulator", "macos-arm64"):
        header = (framework / slice_name / "Headers/hirsel_product.h").read_text()
        anchor = re.search(r"require_anchor_([a-f0-9]{16})", header)[1]
        prefixes[slice_name] = f"_hirsel_{anchor}_"
    (work / "GateSymbols.h").write_text(
        "#include <TargetConditionals.h>\n"
        "#if TARGET_OS_SIMULATOR\n"
        f'#define HIRSEL_HARNESS_PREFIX "{prefixes["ios-arm64-simulator"]}"\n'
        "#else\n"
        f'#define HIRSEL_HARNESS_PREFIX "{prefixes["macos-arm64"]}"\n'
        "#endif\n"
    )


@contextmanager
def suspender(folder):
    """Serve probe 10: SIGSTOP the requesting test host for 6 s, then resume it."""
    folder.mkdir(parents=True, exist_ok=True)
    request, resumed = folder / "request", folder / "resumed"
    finished = threading.Event()

    def serve_requests():
        while not finished.wait(0.02):
            if not request.exists():
                continue
            pid = int(request.read_text())
            request.unlink()
            os.kill(pid, signal.SIGSTOP)
            print(f"Probe 10: stopped test host {pid} for 6 s", flush=True)
            time.sleep(6)
            os.kill(pid, signal.SIGCONT)
            resumed.write_text("resumed\n")

    thread = threading.Thread(target=serve_requests, daemon=True)
    thread.start()
    try:
        yield folder
    finally:
        finished.set()
        thread.join()


def test(work, logs, platform, destination, sanitizer=None):
    name = f"{platform}-{sanitizer}" if sanitizer else platform
    result = logs / f"{name}.xcresult"
    logfile = logs / f"{name}.log"
    command = [
        "xcodebuild", "test", "-project", work / "HirselSimulatorGate.xcodeproj",
        "-scheme", f"Gate-{platform}", "-destination", destination, "-parallel-testing-enabled", "NO",
        "-derivedDataPath", work / f"build-{name}", "-resultBundlePath", result,
    ]
    if sanitizer is not None:
        command.extend([f"-enable{sanitizer}Sanitizer", "YES"])
    folder = work / f"suspend-{name}"
    # xcodebuild hands TEST_RUNNER_-prefixed variables to the test host without the prefix.
    environment = {**os.environ, "TEST_RUNNER_HIRSEL_SUSPEND_DIR": str(folder)}
    with suspender(folder), subprocess.Popen(
            command, cwd=work, env=environment, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            text=True, errors="replace") as process, logfile.open("w") as stream:
        for line in process.stdout:
            print(line, end="", flush=True)
            stream.write(line)
        status = process.wait()

    measurements = [line.split("HIRSEL_MEASUREMENT ", 1)[1].strip()
                    for line in logfile.read_text().splitlines() if "HIRSEL_MEASUREMENT " in line]
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with Path(summary).open("a") as stream:
            print(f"### {name}\n", file=stream)
            if measurements:
                for line in measurements:
                    print(f"- `{line}`", file=stream)
            else:
                print("No measurement samples emitted.", file=stream)
    return status == 0


def record_environment(logs):
    with (logs / "apple-environment.txt").open("w") as stream:
        run("sw_vers", stdout=stream)
        run("xcodebuild", "-version", stdout=stream)
        for sdk in ("macosx", "iphonesimulator", "iphoneos"):
            run("xcodebuild", "-version", "-sdk", sdk, stdout=stream)


def record_test_results(logs):
    for result in sorted(logs.glob("*.xcresult")):
        for section in ("summary", "tests"):
            receipt = logs / f"{result.stem}-{section}.json"
            with receipt.open("w") as stream:
                subprocess.run(
                    ["xcrun", "xcresulttool", "get", "test-results", section, "--path", result],
                    stdout=stream, check=True,
                )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifacts", type=Path)
    parser.add_argument("logs", type=Path)
    args = parser.parse_args()
    logs = args.logs.resolve()
    logs.mkdir(parents=True, exist_ok=True)
    record_environment(logs)
    with tempfile.TemporaryDirectory(prefix="hirsel-xctest-") as directory:
        work = Path(directory)
        for name in ("project.yml", "Host.swift", "Tests.swift", "AbiTests.swift", "AbiTests.h",
                     "Workers.c", "Memory.h", "TLSTests.swift"):
            shutil.copyfile(HERE / name, work / name)
        kernel, = args.artifacts.resolve().glob("hirsel-client-*")
        (work / kernel.name).symlink_to(kernel, target_is_directory=True)
        (work / "SimGate").symlink_to((args.artifacts / "SimGate").resolve(), target_is_directory=True)
        corpus = HERE.parents[2] / "core/programs/runner/tests"
        for name in ("client_corpus_peer.swift", "client_room_playout.swift", "client-room-playout.json"):
            shutil.copyfile(corpus / name, work / name)
        shutil.copyfile(corpus / "client_corpus_feature.swift",
                        work / "Feature.swift")
        project = work / "project.yml"
        project.write_text(project.read_text().replace("KERNEL_PACKAGE", kernel.name))
        write_symbols(work)
        resources = work / "TLS"
        resources.mkdir()
        certs = work / "certificates"
        certs.mkdir()
        with serve(certs, resources) as cert:
            run("xcodegen", "generate", cwd=work)
            asan = test(work, logs, "macOS", "platform=macOS,arch=arm64", "Address")
            tsan = test(work, logs, "macOS", "platform=macOS,arch=arm64", "Thread")
            with simulator(cert) as udid:
                ios = test(work, logs, "iOS", f"platform=iOS Simulator,id={udid}")
        record_test_results(logs)
    return 0 if asan and tsan and ios else 1


if __name__ == "__main__":
    raise SystemExit(main())
