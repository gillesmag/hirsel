"""Build and qualify exact release candidates in retained Linux worktrees."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from functools import partial
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

import linux_cut
from release_failure import build_failure, remember
import pre_evidence
from release_queue import read_json, sync_directory, sync_files, write_bytes, write_json
from release_record import check, decode, sha

DIST = Path("tools/toolchain-dist")
BUCK = Path(".buck2/bin/buck2")
X86, ARM = linux_cut.TARGETS
MEMORY_FLOOR = 25 * 10**9
# tools/main-sentinel's state: a prerelease judges its finished test cycle at the candidate's commit.
SENTINEL = Path.home() / ".local/share/hirsel-main-sentinel/state.json"
TOOLCHAIN = "root//:hirsel-toolchain"


def available_memory():
    for line in Path("/proc/meminfo").read_text().splitlines():
        if line.startswith("MemAvailable:"):
            return int(line.split()[1]) * 1024
    raise ValueError("no MemAvailable in /proc/meminfo")


def run_in(checkout, lock, *args, **kwargs):
    # A surviving command still owns the warm worktree after an interrupted coordinator.
    inherited = kwargs.pop("env", os.environ)
    env = {name: value for name, value in inherited.items()
           if not name.startswith(("AWS_", "CLOUDFLARE_", "HIRSEL_CONFIG_"))
           and name not in ("GH_TOKEN", "GITHUB_TOKEN")}
    kwargs.setdefault("check", True)
    return subprocess.run(args, cwd=checkout, pass_fds=(lock,), env=env, **kwargs)


def checkout_at(queue, name, commit):
    path = queue.directory / name
    if not (path / ".git").exists():
        queue.git("worktree", "add", "--detach", str(path), commit)
    status = queue.git("-C", str(path), "status", "--porcelain", "--untracked-files=all")
    check(not status, f"retained builder has local inputs: {path}")
    if queue.git("-C", str(path), "rev-parse", "HEAD") != commit:
        queue.git("-C", str(path), "checkout", "--quiet", "--detach", commit)
    return path


@contextmanager
def disk_tests(run):
    """Give the nightly delta and the workspace law board a Buck2 daemon whose TMPDIR is on disk, and stop it after.

    Test scratch reached 12 GiB in /dev/shm in the 0.4.5-pre prepare, and a daemon keeps
    the TMPDIR it started with. Keep the path no longer than the sentinel's /var/tmp/hirsel-sentinel:
    tests bind AF_UNIX sockets under it, and sun_path holds 107 bytes.
    """
    with TemporaryDirectory(prefix="hrt-", dir="/var/tmp") as scratch:
        run(BUCK, "kill")
        try:
            yield dict(os.environ, TMPDIR=scratch)
        finally:
            run(BUCK, "kill")


def listed(run, *flags):
    """The canonical labels `full-tests --list` selects in the checkout."""
    out = run(sys.executable, DIST / "full-tests", "--list", *flags, stdout=subprocess.PIPE, text=True).stdout
    return [label.removeprefix("root") for label in out.split()]


def workspace_tests(run, checkout, delta, report, labels, jobs):
    """Run the nightly delta's leaves, writing their verdicts to `report`, and the workspace law board,
    writing its red labels to `labels`, whatever either's exit status."""
    with disk_tests(run) as env:
        if delta:
            run(sys.executable, DIST / "full-tests", "--gate", "release", "-j", jobs, "--keep-going", "--verdict-report", report,
                *(word for label in delta for word in ("--target", label)), env=env, check=False)
        built = run(BUCK, "build", "-j", jobs, "--show-full-json-output", TOOLCHAIN,
                    env=env, stdout=subprocess.PIPE, text=True)
        compiler = checkout / json.loads(built.stdout)[TOOLCHAIN] / "hirsel"
        with TemporaryDirectory(prefix="release-laws-", dir=checkout / "buck-out") as raw:
            work = Path(raw)
            run(sys.executable, "core/tools/law_board.py", "workspace", "--compiler", compiler,
                "--logs", work / "logs", "--compiler-scratch", work, "--test-cache", work / "cache",
                "--labels", labels, env=dict(env, HIRSEL_JOBS=jobs, HIRSEL_LAWS_SCRATCH_DIR=env["TMPDIR"]),
                check=False)


def gates(directory, request, checkout, lock):
    gate_path = directory / "gates.json"
    if result := read_json(gate_path):
        try:
            if request["kind"] == "pre":
                pre_evidence.check_release_witnesses(result, request["commit"])
            return result
        except ValueError:
            gate_path.unlink()
    started = time.monotonic()
    run = partial(run_in, checkout, lock)
    failure = directory / "gate-failure.json"
    if request["kind"] == "pre":
        # The primary Buck test verdicts are the sentinel's finished cycle at this commit, and the cut runs
        # the rest of the universe; refuse before any gate runs.
        sentinel = read_json(SENTINEL) or {}
        commit = request["commit"]
        cycle = pre_evidence.finished_cycle(sentinel, commit)
        run(sys.executable, "tools/buck2/prepare.py")
        primary_claims = pre_evidence.requirements(checkout, cycle["leaf_receipts"],
                                                   pre_evidence.sentinel_depot.SENTINEL_JOBS, commit)
        primary_reds = pre_evidence.sentinel_reds(sentinel, commit, primary_claims)
        universe, primary = listed(run), listed(run, "--primary")
        delta = pre_evidence.nightly_delta(sentinel, request["commit"], universe, primary)
    try:
        run(DIST / "release-gates", "--tag", request["tag"], "--work", directory, "--failure", failure)
    except subprocess.CalledProcessError as error:
        if request["kind"] == "canary" and (reported := read_json(failure)):
            remember(directory / "failure-gates.json", checkout, request["commit"],
                     reported["check"], f"release-gates exit {error.returncode}", reported["inputs"])
        raise
    result = {"release_gates": "passed"}
    if request["kind"] == "pre":
        # Every delta leaf and law runs; their verdicts and labels decide, not the exit statuses.
        laws, report = directory / "law-labels.json", directory / "nightly-delta.json"
        laws.unlink(missing_ok=True)
        report.unlink(missing_ok=True)
        jobs = "2" if os.getloadavg()[0] > 24 else "4"
        workspace_tests(run, checkout, delta, report, laws, jobs)
        delta_report = read_json(report) or {}
        delta_claims = pre_evidence.requirements(checkout, [delta_report], jobs, commit)
        reds = pre_evidence.delta_reds(delta_report, commit, universe, primary, delta_claims)
        known = pre_evidence.judge(primary_reds, reds, laws, request["tag"], checkout)
        result.update(selected_tests="passed", workspace_laws="passed", known_reds=known,
                      sentinel={key: cycle[key] for key in ("sha", "selection", "chunks", "finished_at")},
                      nightly_delta=delta, leaf_manifest=dict(commit=commit, universe=universe, primary=primary,
                          cycle=cycle, delta_report=delta_report, delta_jobs=jobs, primary_claims=primary_claims, delta_claims=delta_claims))
    result["seconds"] = round(time.monotonic() - started, 3)
    write_json(gate_path, result)
    return result


def build_one(directory, request, checkout, target, lock, cache, *, docs_signing_key=None):
    finished = directory / target
    if finished.is_dir():
        return read_json(finished / "build.json")
    start = time.monotonic()
    run = partial(run_in, checkout, lock)
    if target == ARM:
        # The ARM sysroot is needed before the distribution build starts.
        run(sys.executable, "tools/buck2/prepare.py")
    with TemporaryDirectory(prefix=f".{target}-", dir=directory) as raw:
        scratch = Path(raw)
        destination = scratch / target
        assets = destination / "assets"
        assets.mkdir(parents=True)
        work = destination / "build"
        try:
            linux_cut.build_host(checkout, target, request["tag"], work, assets,
                                 invoke=run, rolling=request["kind"] == "canary", archive_cache=cache,
                                 docs_signing_key=docs_signing_key)
        except subprocess.CalledProcessError:
            if request["kind"] == "canary":
                try:
                    if failure := build_failure(checkout, work, run):
                        remember(directory / f"failure-{target}.json", checkout, request["commit"], **failure)
                except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
                    print(f"cut: cannot fingerprint {target} build failure: {error}", file=sys.stderr)
            raise
        result = dict(seconds=round(time.monotonic() - start, 3),
                      assets={path.name: sha(path) for path in assets.iterdir()})
        write_json(destination / "build.json", result)
        sync_files(assets)
        sync_files(destination / "build")
        sync_directory(destination)
        destination.replace(finished)
        sync_directory(directory)
        return result


def seal(directory, request, checkout, lock, timed):
    with TemporaryDirectory(prefix=".qualify-", dir=directory) as raw:
        work = Path(raw)
        release = work / "release"
        release.mkdir()
        for target in linux_cut.TARGETS:
            host = directory / target
            (work / target).mkdir()
            (work / target / "fault-worker").hardlink_to(host / "build/fault-worker")
            for asset in (host / "assets").iterdir():
                (release / asset.name).hardlink_to(asset)
        assets = {}
        for build in timed["builds"].values():
            check(assets.keys().isdisjoint(build["assets"]), "duplicate host output in the candidate")
            assets.update(build["assets"])
        start = time.monotonic()
        candidate = linux_cut.qualify(checkout, linux_cut.TARGETS, request["tag"], request["commit"],
                                      work, release, rolling=request["kind"] == "canary",
                                      invoke=partial(run_in, checkout, lock), asset_digests=assets)
        candidate_body = (candidate / "candidate.json").read_bytes()
        sealed = decode(candidate_body)
        sync_files(release)
        sync_files(candidate)
        release.replace(directory / "release")
        candidate.replace(directory / "candidate")
        if request["kind"] == "canary":
            write_bytes(directory / "qualified.json", (work / "qualified.json").read_bytes())
        sync_directory(directory)
        return dict(candidate=sealed, install_run_at=time.time(),
                    install_run_seconds=round(time.monotonic() - start, 3), **timed)


def prepare(queue, directory, request, lock, *, docs_signing_key=None):
    if ready := read_json(directory / "ready.json"):
        try:
            if request["kind"] == "pre":
                pre_evidence.check_release_witnesses(ready["gates"], request["commit"])
            return ready
        except ValueError:
            (directory / "ready.json").unlink()
    status = directory / "preparation.json"
    started = time.time()
    write_json(status, {"started_at": started, "result": "running"})
    try:
        if docs_signing_key is not None:
            ready = build_candidate(queue, directory, request, lock, docs_signing_key=docs_signing_key)
        else:
            ready = build_candidate(queue, directory, request, lock)
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        write_json(status, {"started_at": started, "finished_at": time.time(),
                            "result": "failed", "reason": str(error)})
        raise
    write_json(directory / "ready.json", ready)
    write_json(status, {"started_at": started, "finished_at": time.time(), "result": "ready"})
    return ready


def build_candidate(queue, directory, request, lock, *, docs_signing_key=None):
    check(available_memory() >= MEMORY_FLOOR, "release builder is short of memory")
    check(shutil.disk_usage(directory).free >= 12 * 1024**3, "release builder needs 12 GiB free")
    for scratch in directory.iterdir():
        if scratch.is_dir() and scratch.name.startswith("."):
            shutil.rmtree(scratch)
    for name in ("candidate", "release"):
        shutil.rmtree(directory / name, ignore_errors=True)
    source = request["commit"]
    x86 = checkout_at(queue, "checkout-x86-64", source)
    arm = checkout_at(queue, "checkout-arm64", source)
    started = time.monotonic()
    proven = gates(directory, request, x86, lock)
    cache = queue.directory / "archives"
    if (directory / X86).is_dir():
        # A resumed generation may have retained outputs while its checkout
        # moved on. The sealer still needs projections for this exact source.
        run_in(x86, lock, sys.executable, "tools/buck2/prepare.py")
    with ThreadPoolExecutor(max_workers=2) as pool:
        x86_build = pool.submit(build_one, directory, request, x86, X86, lock, cache,
                                docs_signing_key=docs_signing_key)
        arm_build = pool.submit(build_one, directory, request, arm, ARM, lock, cache,
                                docs_signing_key=docs_signing_key)
        builds = {X86: x86_build.result(), ARM: arm_build.result()}
    ready = seal(directory, request, x86, lock, {"gates": proven, "builds": builds})
    ready["attempt_seconds"] = round(time.monotonic() - started, 3)
    return ready


def evidence(directory, request):
    ready = read_json(directory / "ready.json")
    check(ready is not None, f"{request['tag']} is still awaiting qualification")
    record = (directory / "candidate/candidate.json").read_bytes()
    checksums = directory / "release/SHA256SUMS"
    check(decode(record) == ready["candidate"] and ready["candidate"]["sums_sha256"] == sha(checksums),
          "sealed candidate metadata or inventory changed")
    check(all(ready["candidate"][key] == request[key] for key in ("tag", "commit"))
          and ready["candidate"]["class"] == request["kind"], "ready evidence names another candidate")
    proof = ready["gates"]
    check(proof["release_gates"] == "passed", "release gates did not pass")
    if request["kind"] == "pre":
        pre_evidence.check_release_witnesses(proof, request["commit"])
        check(all(proof.get(key) == "passed" for key in ("selected_tests", "workspace_laws"))
              and isinstance(proof.get("known_reds"), list),
              "prerelease requires complete selected tests and workspace laws")
    return ready
