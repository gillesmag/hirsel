"""The nightly i9 planner: picks BASE and HEAD, builds HEAD's kits on Kiln, writes and stages the plans, drives
the box over ssh and records every night it starts. Entered through `tools/perf-nightly run` and `qualify`.

All tooling comes from this checkout; only the kits come from BASE and HEAD."""

from contextlib import contextmanager
from datetime import datetime, time, timedelta, timezone
import fcntl
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from uuid import uuid4

from lib.atomic import atomic_write_json
from perf_board import controller, wire
from perf_board.nightly import (COUNT, PAIR_COUNT, QUALIFY_COUNT, admit, anchor, control_spreads, eligibility,
                                i9_host, pair_receipt, read_json, row_metrics, summarize, windows)

ROOT = Path(__file__).resolve().parents[2]
KITS = ("awfy", "langarena", "frames", "cross-place")
TARGET = "root//bench/perf-canary:board-"
PREP_DEADLINE = time(20, 0)
LAST_START = time(23, 35)
QUALIFY_HOURS = 3
FETCH_SECONDS = 25 * 60
FETCH_RETRY_SECONDS = 60
EVIDENCE_KEPT = 14
# The box account's staging area: rsync reads it relative to that home, ssh commands through $HOME.
BOX_STAGE = ".local/state/hirsel-perf-nightly"
STAGE = "$HOME/" + BOX_STAGE
BOX_OUTCOMES = ("complete", "stale-admission", "deferred-capacity", "timeout", "infrastructure")
BOX_ENVIRONMENT = ("HIRSEL_I9_HOST", "HIRSEL_I9_SCHEDULER_ADDRESS", "HIRSEL_I9_LOCK")
SSH = ("ssh", "-T", "-o", "BatchMode=yes", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=4")
ROSTER_BOUNDS = (0.03,)
FRAMES_BOUNDS = (0.03, 0.05, 0.10)


class Ended(Exception):
    """The night or qualification ends here with this outcome."""

    def __init__(self, outcome, reason):
        super().__init__(reason)
        self.outcome = outcome
        self.reason = " ".join(str(reason).split())


def _pair_tools():
    for directory in ("bench/awfy", "core/tools"):
        if str(ROOT / directory) not in sys.path:
            sys.path.insert(0, str(ROOT / directory))
    import pair_frames
    import perf_pair
    return perf_pair, pair_frames


def remove_tree(path):
    """Removes a tree that may hold read-only kits: its directories get u+w first."""
    if not path.exists():
        return
    for directory, _, _ in os.walk(path):
        os.chmod(directory, os.stat(directory).st_mode | 0o200)
    shutil.rmtree(path)


def bounds(row):
    """The admission ladder of a row's family: none for a count row."""
    if COUNT in row_metrics(row).values():
        return []
    return list(FRAMES_BOUNDS if row.startswith("frames/") else ROSTER_BOUNDS)


@contextmanager
def runner_lock(root):
    """Yields the locked descriptor, or None if another runner holds it."""
    with (root / "runner.lock").open("a") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            yield None
            return
        yield lock.fileno()


def _one_line(error):
    return " ".join(str(error).split()) or type(error).__name__


class Kiln:
    """Builds one commit's kits in the planner's own checkout, remote-only at release."""

    def __init__(self, state, scratch):
        self.checkout = state / "nightly-checkout"
        self.scratch = scratch

    def _run(self, *args, **options):
        env = os.environ | {"TMPDIR": str(self.scratch)}
        return subprocess.run([str(arg) for arg in args], cwd=self.checkout, env=env, **options)

    def head(self):
        line = subprocess.run(["git", "-C", ROOT, "ls-remote", "origin", "refs/heads/main"], check=True,
                              capture_output=True, text=True, timeout=60).stdout.split()
        wire.require(len(line) == 2, "origin has no main")
        return wire.digest(line[0], "origin main", (40,))

    def kill(self):
        if (self.checkout / ".buck2/bin/buck2").exists():
            self._run(".buck2/bin/buck2", "kill", capture_output=True)

    def build(self, commit, run):
        """{name: (kit output, producer, action)}; raises Ended('producer-failed')."""
        if not self.checkout.exists():
            subprocess.run(["git", "-C", ROOT, "worktree", "add", "--detach", self.checkout], check=True,
                           capture_output=True)
        # A warm daemon that already built this commit reports no action in what-ran.
        self.kill()
        with (run / "build.log").open("ab") as log:
            for step in (("git", "fetch", "origin", "main"), ("git", "switch", "--detach", commit),
                         (sys.executable, "tools/buck2/project_config.py"),
                         (sys.executable, "tools/buck2/prepare.py")):
                if self._run(*step, stdout=log, stderr=log).returncode:
                    raise Ended("producer-failed", f"{' '.join(step[:3])} failed in the nightly checkout")
            source = self._run("git", "rev-parse", "HEAD", capture_output=True, text=True).stdout.strip()
            wire.require(source == commit, "the nightly checkout is not at HEAD")
            with (run / "outputs.json").open("wb") as outputs:
                status = self._run(".buck2/bin/buck2", "build", "--write-build-id", run / "build-id",
                                   "--event-log", run / "build.pb.zst", "-j2", "--remote-only",
                                   "--target-platforms", "//tools/buck2:release", "--show-full-json-output",
                                   *(TARGET + name for name in KITS), stdout=outputs, stderr=log)
        producer = (run / "build-id").read_text().strip() if (run / "build-id").exists() else "no build id"
        if status.returncode:
            raise Ended("producer-failed", f"build {producer}: {self._failed(run)}")
        ran = self._run(".buck2/bin/buck2", "log", "what-ran", "--format", "json", run / "build.pb.zst",
                        capture_output=True, text=True)
        (run / "what-ran.jsonl").write_text(ran.stdout)
        try:
            outputs = json.loads((run / "outputs.json").read_text())
            return {name: (Path(outputs[TARGET + name]), producer, action(ran.stdout, name)) for name in KITS}
        except (KeyError, ValueError) as error:
            raise Ended("producer-failed", f"build {producer}: kit output or pin missing: {error}") from None

    def _failed(self, run):
        failed = self._run(".buck2/bin/buck2", "log", "what-failed", "--format", "json", run / "build.pb.zst",
                           capture_output=True, text=True).stdout
        identities = [json.loads(line).get("identity", "") for line in failed.splitlines() if line.strip()]
        return identities[0] if identities else "no failing action reported"


def action(what_ran, name):
    """The action digest of kit `name`'s genrule in a `what-ran` log: run remotely or served by the cache."""
    found = []
    for line in what_ran.splitlines():
        entry = json.loads(line)
        identity = entry.get("identity", "")
        if identity.startswith(f"{TARGET}{name} (") and identity.endswith("(genrule)"):
            found.append(entry)
    wire.require(len(found) == 1, f"{name}: expected one kit action in what-ran, found {len(found)}")
    reproducer = found[0]["reproducer"]
    wire.require(reproducer["executor"] in ("Re", "Cache"), f"{name}: kit action ran on {reproducer['executor']}")
    return wire.digest(reproducer["details"]["digest"].split(":")[0], "kit action")


class Box:
    """The reserved i9 over ssh. Holds no ledger: it stages, preflights, measures and seals."""

    def __init__(self):
        self.target = f"ops@{i9_host()}"

    def _ssh(self, command, **options):
        return subprocess.run([*SSH, self.target, command], **options)

    def _env(self):
        return "env " + " ".join(f"{name}={os.environ[name]}" for name in BOX_ENVIRONMENT)

    def leftover(self):
        """The lease id of an ownership record left on the box, or None."""
        found = self._ssh(f"find {STAGE}/nights -name lease-owned.json -print -quit 2>/dev/null | xargs -r cat",
                          capture_output=True, check=True, timeout=60).stdout
        return wire.decode(found).get("id", "unknown") if found.strip() else None

    def clean(self, name=None):
        path = f"{STAGE}/nights/{name}" if name else f"{STAGE}/nights"
        self._ssh(f"if [ -e {path} ]; then chmod -R u+w {path} && rm -rf {path}; fi", check=True, timeout=300)

    @staticmethod
    def tools_path(name, commit):
        return f"{STAGE}/nights/{name}/tools-{commit}"

    def stage_tools(self, name, commit):
        tools = self.tools_path(name, commit)
        with subprocess.Popen(["git", "-C", ROOT, "archive", commit, "bench", "core/tools", "tools"],
                              stdout=subprocess.PIPE) as archive:
            try:
                unpack = self._ssh(f"mkdir -p {tools} && tar -x -C {tools}", stdin=archive.stdout, timeout=600)
            finally:
                archive.stdout.close()
            wire.require(archive.wait() == 0 and unpack.returncode == 0, "staging the tools on the box failed")

    def stage(self, name, plans, commit):
        """The controller's tools (git archive) and the night's plans, kits read-only (rsync -a)."""
        self.stage_tools(name, commit)
        subprocess.run(["rsync", "-a", f"{plans}/", f"{self.target}:{BOX_STAGE}/nights/{name}/plans/"],
                       check=True, timeout=1800)

    def preflight(self, name, plans, commit):
        tools = self.tools_path(name, commit)
        results = []
        for plan in plans:
            remote = f"{STAGE}/nights/{name}/plans/{plan.name}"
            status = self._ssh(f"{self._env()} python3 {tools}/bench/awfy/perf_pair.py pair {remote} "
                               f"{STAGE}/nights/{name}/unused --preflight "
                               f"--plan-sha256 {sha256(plan.read_bytes()).hexdigest()}",
                               capture_output=True, text=True, timeout=600)
            if status.returncode:
                raise Ended("invalid-input", f"box preflight of {plan.name}: {_last_line(status.stderr)}")
            results.append(wire.decode(status.stdout.encode()))
        return results

    def drive(self, name, plans, commit, last_start, environments, log):
        tools = self.tools_path(name, commit)
        command = [f"{self._env()} {tools}/tools/perf-i9-lease windows {STAGE}/nights/{name}/evidence",
                   f"--last-start {last_start}", *(f"--environment {e}" for e in sorted(environments)),
                   *(f"{STAGE}/nights/{name}/plans/{plan.name}" for plan in plans)]
        with log.open("ab") as output:
            self._ssh(" ".join(command), stdin=subprocess.DEVNULL, stdout=output, stderr=output)

    def fetch(self, name, destination):
        destination.mkdir(parents=True, exist_ok=True)
        subprocess.run(["rsync", "-a", f"{self.target}:{BOX_STAGE}/nights/{name}/evidence/", f"{destination}/"],
                       capture_output=True, timeout=1800)
        return (destination / "acquired.json").exists()


class Clock:
    def now(self):
        return datetime.now(timezone.utc)

    def sleep(self, seconds):
        import time as clock
        clock.sleep(seconds)


def _last_line(text):
    lines = [line for line in text.splitlines() if line.strip()]
    return lines[-1] if lines else "no output"


def preflight(plan, scratch):
    """The local preflight result of one plan, or ValueError with the refusal."""
    status = subprocess.run([sys.executable, ROOT / "bench/awfy/perf_pair.py", "pair", plan, scratch / "unused",
                             "--preflight", "--plan-sha256", sha256(plan.read_bytes()).hexdigest()],
                            capture_output=True, text=True)
    if status.returncode:
        raise ValueError(_last_line(status.stderr))
    return wire.decode(status.stdout.encode())


def write_plans(directory, store, reservation, base, head, orders):
    """One read-only plan per order; kits are hard links of the store's read-only kits."""
    directory.mkdir(parents=True)
    places = {"base": "base" if base != head else "head", "head": "head"}
    arms = {}
    for arm, commit in (("base", base), ("head", head)):
        pins = wire.decode((store / commit / "pins.json").read_bytes())
        wire.object_fields(pins, set(KITS))
        if places[arm] == arm:
            for name in KITS:
                (directory / arm / name).mkdir(parents=True)
                subprocess.run(["cp", "-al", store / commit / name / "kit", directory / arm / name / "kit"],
                               check=True)
        arms[arm] = {"commit": commit,
                     "kits": {name: pins[name] | {"path": f"{places[arm]}/{name}/kit"} for name in KITS}}
    plans = []
    for index, order in enumerate(orders, 1):
        plan = directory / f"plan-{index}.json"
        plan.write_bytes(wire.canonical({"lease": str(uuid4()), "order": order, "reservation": reservation,
                                         "arms": arms}))
        plan.chmod(0o444)
        plans.append(plan)
    return plans


def record_night(state, night, base, head, fetched, *, kits=None, reason=None):
    """Records a night from the box's evidence: its acquired.json outcome and every fetched pair.

    A refusal of that record becomes an `infrastructure` record of the pairs that are this night's, and failing
    that one of none: a night that reached the box always gets a record."""
    outcome, waits = "infrastructure", []
    reason = reason or "box session lost"
    files = sorted(fetched.glob("*/pair.json"), key=lambda path: int(path.parent.name))
    if (fetched / "acquired.json").exists():
        try:
            acquired = wire.decode((fetched / "acquired.json").read_bytes())
            wire.object_fields(acquired, {"outcome", "reason", "sealed", "waits"})
            wire.require(acquired["outcome"] in BOX_OUTCOMES and isinstance(acquired["waits"], list),
                         "invalid box outcome")
            outcome, reason, waits = acquired["outcome"], acquired["reason"], acquired["waits"]
        except (KeyError, OSError, ValueError) as error:
            reason = f"box record refused: {_one_line(error)}"
    try:
        return summarize(state, night, base, head, outcome, files, reason=reason, waits=waits, kits=kits)
    except (KeyError, OSError, ValueError) as error:
        refusal = _one_line(error)
    ours = []
    for file in files:
        try:
            pair = pair_receipt(file)
        except (KeyError, OSError, ValueError):
            continue
        if ((pair["base"], pair["head"]) == (base, head)
                and pair["started_at"][:10] == night == pair["restored_at"][:10]):
            ours.append(file)
    try:
        return summarize(state, night, base, head, "infrastructure", ours, reason=refusal, waits=waits, kits=kits)
    except (KeyError, OSError, ValueError) as error:
        return summarize(state, night, base, head, "infrastructure", [], reason=f"{refusal}; {_one_line(error)}",
                         kits=kits)


def prune(root):
    """Keeps the anchor's kits and the 14 newest evidence directories."""
    kept = anchor(root)
    if (root / "kits").exists():
        for kits in (root / "kits").iterdir():
            if kept is None or kits.name != kept["head"]:
                remove_tree(kits)
    if (root / "evidence").exists():
        for evidence in sorted((root / "evidence").iterdir(), reverse=True)[EVIDENCE_KEPT:]:
            remove_tree(evidence)


class Planner:
    def __init__(self, state, *, kiln=None, box=None, clock=None, closure=None):
        self.state = state
        self.root = state / "nightly"
        self.root.mkdir(parents=True, exist_ok=True)
        self.store = self.root / "kits"
        self.kiln, self.box, self.clock = kiln, box, clock or Clock()
        self.closure = closure

    def reservation(self):
        return wire.decode((self.state / "deployment.json").read_bytes())["placements"]["kiln-language"]["reservation"]

    def produce(self, commit, run):
        """HEAD's kits in the store with their pins, built unless a qualify already stored them today."""
        cached = read_json(self.store / commit / "pins.json", {})
        if cached.keys() == set(KITS):
            return cached
        run.mkdir(parents=True, exist_ok=True)
        built = self.kiln.build(commit, run)
        perf_pair, _ = _pair_tools()
        remove_tree(self.store / commit)
        pins = {}
        for name, (output, producer, action_digest) in built.items():
            kit = self.store / commit / name / "kit"
            kit.parent.mkdir(parents=True)
            subprocess.run(["cp", "-a", "--reflink=auto", output, kit], check=True)
            subprocess.run(["chmod", "-R", "a-w", kit], check=True)
            pins[name] = {"source_commit": commit, "producer": producer, "action": action_digest,
                          "manifest": sha256((kit / "kit.json").read_bytes()).hexdigest(),
                          "tree": perf_pair.tree_digest(kit)}
        atomic_write_json(self.store / commit / "pins.json", pins)
        return pins

    def self_check(self, head, run):
        """Preflight of an A/A plan with HEAD in both arms, then the Frames closure check."""
        plans = write_plans(run / "self-check", self.store, self.reservation(), head, head, [["base", "head"]])
        try:
            preflight(plans[0], run / "self-check")
        except ValueError as error:
            raise Ended("invalid-input", f"HEAD self-check: {error}") from None
        try:
            if self.closure:
                self.closure(self.store / head / "frames/kit", run / "closure")
            else:
                _, pair_frames = _pair_tools()
                pair_frames.closure(self.store / head / "frames/kit", run / "closure")
        except (OSError, ValueError) as error:
            raise Ended("invalid-input", f"HEAD Frames closure: {error}") from None

    def stage(self, name, plans, local):
        """Stages the plans and requires the box to preflight them exactly as the controller did."""
        controller.require_clean()
        commit = controller.revision()
        self.box.stage(name, plans[0].parent, commit)
        if self.box.preflight(name, plans, commit) != local:
            raise Ended("invalid-input", "the box preflight differs from the controller's")
        return commit

    def finish(self, name, evidence):
        """Fetches the box evidence, retrying until acquired.json arrives; cleans the box when it may."""
        fetched = evidence / "box"
        deadline = self.clock.now() + timedelta(seconds=FETCH_SECONDS)
        while not self.box.fetch(name, fetched) and self.clock.now() < deadline:
            self.clock.sleep(FETCH_RETRY_SECONDS)
        if (fetched / "acquired.json").exists() and not any(fetched.glob("*/lease-owned.json")):
            self.box.clean(name)
        return fetched

    def run(self):
        """Plans, measures and records today's night. Returns the record, or None when it is not this run's."""
        now = self.clock.now()
        night = now.date().isoformat()
        with runner_lock(self.root) as lock:
            if lock is None or (self.root / "nights" / f"{night}.json").exists():
                print(f"perf-nightly: {night} is recorded or another run holds the runner lock", flush=True)
                return None
            head = self.kiln.head()
            previous = anchor(self.root)
            base = previous["head"] if previous else None
            evidence = self.root / "evidence" / night
            remove_tree(evidence)
            evidence.mkdir(parents=True)
            kits = None
            try:
                if base == head:
                    return summarize(self.state, night, base, head, "unchanged", [])
                history = sorted((self.root / "nights").glob("*.json"))
                eligible, _ = eligibility(self.root, read_json(history[-1], {}) if history else {})
                if not eligible:
                    raise Ended("stale-admission", "no eligible rows")
                lease = self.box.leftover()
                if lease:
                    raise Ended("infrastructure", f"unrestored lease {lease}")
                self.box.clean()
                pins = self.produce(head, evidence / "build")
                kits = {name: {key: pins[name][key] for key in ("producer", "action", "tree", "manifest")}
                        for name in KITS}
                self.self_check(head, evidence)
                if base is None:
                    raise Ended("rebased", "no base")
                if not (self.store / base / "pins.json").exists():
                    raise Ended("rebased", "base kits missing")
                first = ["base", "head"] if now.date().toordinal() % 2 == 0 else ["head", "base"]
                orders = [first if index % 2 == 0 else first[::-1] for index in range(PAIR_COUNT)]
                try:
                    plans = write_plans(evidence / "plans", self.store, self.reservation(), base, head, orders)
                    results = [preflight(plan, evidence) for plan in plans]
                    wire.require(all(result == results[0] for result in results)
                                 and (results[0]["base"], results[0]["head"]) == (base, head),
                                 "the night's plans preflight to different inputs")
                except ValueError as error:
                    # HEAD is sound against itself, so BASE cannot be compared under today's rules.
                    raise Ended("rebased", error) from None
                staged = self.stage(night, plans, results)
                deadline = datetime.combine(now.date(), PREP_DEADLINE, timezone.utc)
                if self.clock.now() > deadline:
                    raise Ended("deferred-capacity", "prep-late")
                self.clock.sleep((deadline - self.clock.now()).total_seconds())
                environments = {rules["environment"] for rules in eligible.values()}
                controller.dispatch(lock, name=night, plans=plans, expected=results, staged=staged,
                                    last_start=f"{night}T{LAST_START:%H:%M}:00Z", environments=environments,
                                    log=evidence / "session.log")
                return record_night(self.state, night, base, head, self.finish(night, evidence), kits=kits)
            except Ended as end:
                return summarize(self.state, night, base, head, end.outcome, [], reason=end.reason, kits=kits)
            except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
                # The box or a host tool failed before the windows: still one record for the night.
                return summarize(self.state, night, base, head, "infrastructure", [], reason=_one_line(error),
                                 kits=kits)
            finally:
                try:
                    prune(self.root)
                except OSError as error:
                    print(f"perf-nightly: prune failed: {error}", file=sys.stderr, flush=True)

    def qualify(self, prefix, count):
        """Three A/A windows of HEAD that admit every matching row not eligible in this environment; one window
        is a proof pair and admits nothing. Writes and returns the qualification report."""
        now = self.clock.now()
        last = datetime.combine(now.date(), LAST_START, timezone.utc)
        wire.require(now < last, "qualify starts before 23:35 UTC")
        stamp = now.strftime("%Y-%m-%dT%H%M%SZ")
        with runner_lock(self.root) as lock:
            wire.require(lock is not None, "a nightly run or qualify holds the runner lock")
            head = self.kiln.head()
            evidence = self.root / "evidence" / f"{stamp}-qualify"
            evidence.mkdir(parents=True)
            report = {"head": head, "windows": count, "rows": prefix, "outcome": None, "reason": None,
                      "results": {}}
            try:
                lease = self.box.leftover()
                if lease:
                    raise Ended("infrastructure", f"unrestored lease {lease}")
                self.produce(head, evidence / "build")
                self.self_check(head, evidence)
                plans = write_plans(evidence / "plans", self.store, self.reservation(), head, head,
                                    [["base", "head"]] * count)
                try:
                    local = [preflight(plan, evidence) for plan in plans]
                except ValueError as error:
                    raise Ended("invalid-input", error) from None
                name = f"{stamp}-qualify"
                staged = self.stage(name, plans, local)
                last_start = min(self.clock.now() + timedelta(hours=QUALIFY_HOURS), last)
                controller.dispatch(lock, name=name, plans=plans, expected=local, staged=staged,
                                    last_start=last_start.strftime("%Y-%m-%dT%H:%M:%SZ"), environments=(),
                                    log=evidence / "session.log")
                fetched = self.finish(name, evidence)
                acquired = read_json(fetched / "acquired.json", {"outcome": "infrastructure",
                                                                  "reason": "box session lost"})
                wire.require(acquired.get("outcome") in BOX_OUTCOMES, "invalid box outcome")
                report |= {"outcome": acquired["outcome"], "reason": acquired.get("reason")}
                if acquired["outcome"] == "complete" and count == QUALIFY_COUNT:
                    report["results"] = self.admit_rows(prefix, sorted(fetched.glob("*/pair.json")))
            except Ended as end:
                report |= {"outcome": end.outcome, "reason": end.reason}
            except (KeyError, OSError, ValueError, subprocess.SubprocessError) as error:
                report |= {"outcome": "infrastructure", "reason": _one_line(error)}
            finally:
                (self.root / "qualifications").mkdir(exist_ok=True)
                atomic_write_json(self.root / "qualifications" / f"{stamp}.json", report)
                try:
                    prune(self.root)
                except OSError as error:
                    print(f"perf-nightly: prune failed: {error}", file=sys.stderr, flush=True)
            return report

    def admit_rows(self, prefix, files):
        pairs = windows(files, QUALIFY_COUNT, "aa")
        environment = pairs[0]["environment"]
        history = sorted((self.root / "nights").glob("*.json"))
        eligible, _ = eligibility(self.root, read_json(history[-1], {}) if history else {})
        results = {}
        for row, sample in sorted(pairs[0]["arms"]["base"]["samples"].items()):
            rules = eligible.get(row)
            if not row.startswith(prefix) or (rules and rules["environment"] == environment
                                               and rules["contract"] == sample["contract"]):
                continue
            try:
                entry = admit(self.state, row, bounds(row), files)
                results[row] = {"result": "admitted", "bound": entry["bound"]}
            except ValueError as error:
                try:
                    spreads = control_spreads(pairs, row)[1]
                except (KeyError, ValueError):
                    spreads = None
                results[row] = {"result": "rejected", "reason": _one_line(error), "spreads": spreads}
        return results


@contextmanager
def scratch():
    """A scratch directory this run owns, never the inherited TMPDIR itself."""
    directory = Path(tempfile.mkdtemp(prefix="hirsel-perf-nightly-", dir="/dev/shm"))
    try:
        yield directory
    finally:
        remove_tree(directory)
