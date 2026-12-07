"""Signed Depot records for exact deterministic Linux pool test leaves."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
from tempfile import TemporaryDirectory

from test_qualification import BUCK_LEAF, canonical_label, configured_targets, fresh_result, fresh_producer, may_count, rot_day, utc_day

DOMAIN = BUCK_LEAF
SENTINEL_JOBS = 16
# These libtest bodies and Store evaluator byte laws consume fixed inputs. Host service, I/O,
# simulation and other unreviewed suites continue to run on every cycle.
ELIGIBLE = {"//:hirsel-zstd-unittest", "//:hirsel-data-unittest",
            *(f"//:core-store-s1-eval-{index}" for index in range(1, 9))}
HEX = re.compile(r"[0-9a-f]{64}")


def digest(value):
    return hashlib.sha256(json.dumps(value, separators=(",", ":"), sort_keys=True).encode()).hexdigest()


def clean(root, sha):
    git = ["git", "-C", root]
    return (subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip() == sha
            and not subprocess.check_output([*git, "status", "--porcelain", "--untracked-files=all"]))


def requirements(root, buck, configured, jobs, sha, *, build_jobs=None):
    selected = sorted(ELIGIBLE & configured.keys())
    if not selected or os.uname().sysname != "Linux" or os.uname().machine != "x86_64" or not clean(root, sha):
        return {}
    # Buck hashes declared sources, rule attributes and transitive dependencies.
    # Bind rule implementations, effective config (including executor image,
    # CPU class and budgets) and supervisor invocation separately.
    config = json.loads(subprocess.check_output([buck, "audit", "config", "--json"], cwd=root))
    properties = dict(item.strip().split("=", 1) for item in config.get("hirsel.remote_properties", "").split(",")
                      if "=" in item)
    if (config.get("hirsel.execution", "remote") != "remote" or config.get("hirsel.tests", "pool") != "pool"
            or properties.get("cpu_arch", "x86_64") != "x86_64" or properties.get("OSFamily", "linux") != "linux"
            or not re.fullmatch(r"kiln-runtime-sha256-[0-9a-f]{64}", properties.get("kiln_executor_runtime", ""))):
        return {}
    rules = subprocess.check_output(["git", "ls-tree", "-r", sha, "--", "tools/buck2", ".buckconfig",
                                     "tools/toolchain-dist/full-tests", "tools/main-sentinel"], cwd=root)
    hashes = subprocess.check_output([buck, "targets", "--show-target-hash", "--target-hash-function", "strong",
                                      "--target-hash-recursive", "true", "--target-hash-file-mode",
                                      "paths_and_contents", *selected], cwd=root, text=True)
    by_label = {}
    for line in hashes.splitlines():
        target, value = line.split()
        name = canonical_label(target)
        if name in by_label or not re.fullmatch(r"[a-f0-9]{32}", value):
            raise ValueError("ambiguous Buck leaf hash")
        by_label[name] = value
    if set(by_label) != set(selected):
        raise ValueError("missing Buck leaf hash")
    # Bind the actual configured command and executable bytes, including build
    # script outputs and the evaluator/exporter used by Store byte laws.
    attrs = json.loads(subprocess.check_output(
        [buck, "cquery", "--json", "--output-attribute",
         "^(harness|args|cwd|pool|request|extra_env|files_env|bin_exes|release_bin_exes|front_observer_bin_exes)$",
         f"set({' '.join(selected)})"], cwd=root))
    commands, tools = {}, {}
    for label in selected:
        cmd = attrs[f"root{label} ({configured[label]})"]
        if cmd["pool"] is not True:
            continue
        commands[label] = cmd
        targets = [cmd["harness"], *(v for field in ("bin_exes", "files_env") for v in cmd[field].values())]
        # Reviewed tools use the leaf's own target configuration. A release
        # transition needs a separately configured build before it can count.
        if (cmd["release_bin_exes"] or cmd["front_observer_bin_exes"]
                or not all(v.endswith(f" ({configured[label]})") for v in targets)):
            continue
        tools[label] = [v.split(" ", 1)[0] for v in targets]
    if not tools:
        return {}
    binaries = sorted({target for targets in tools.values() for target in targets})
    outputs = json.loads(subprocess.check_output([buck, "build", "-j", build_jobs or jobs, "--show-full-json-output", *binaries],
                                                 cwd=root))
    hashes_by_target = {}
    for target in binaries:
        with (root / outputs[target]).open("rb") as binary:
            hashes_by_target[target] = hashlib.file_digest(binary, "sha256").hexdigest()
    runner = config.get("test.v2_test_executor")
    if runner == str(root.resolve() / "tools/buck2/test_executor.py"):
        config["test.v2_test_executor"] = "tools/buck2/test_executor.py"
    policy = digest([DOMAIN, hashlib.sha256(rules).hexdigest(), config, jobs])
    today = utc_day()
    claims = {}
    for label, inputs in tools.items():
        config_hash = digest([policy, configured[label], label, commands[label]])
        rotation = rot_day(label, today)
        key = digest([DOMAIN, label, by_label[label], [hashes_by_target[t] for t in inputs], config_hash, rotation])
        claims[label] = dict(domain=DOMAIN, key=key, config=config_hash, outcome="Passed", label=label,
                             platform=configured[label], rotation=rotation)
    return claims


class Depot:
    """The CLI opens the operator policy. Only the Sentinel controller calls put."""
    def __init__(self):
        self.binary = shutil.which("hirsel") or shutil.which(str(Path.home() / ".hirsel/bin/hirsel"))
        self.epochs = {}

    def read(self, claim):
        self.epochs.pop(claim["key"], None)
        return self._get(claim) if self.binary else None

    def command(self, verb, claim):
        return [self.binary, "cache", "verdict", verb, "--domain", claim["domain"], "--key", claim["key"],
                "--config", claim["config"], "--tier", "sentinel", "--json"]

    def _get(self, claim):
        with TemporaryDirectory(prefix="sentinel-witness-") as raw:
            witness = Path(raw) / "producer.json"
            env = os.environ.copy()
            config = Path(env.pop("HIRSEL_DEPOT_CONFIG", "/run/hirsel-test-depot/trust.hcfg"))
            if config.name == "trust.hcfg" and config.is_absolute() and config.is_file():
                env["HIRSEL_VERDICT_MIRROR"] = str(config.with_name("depot"))
            original = ["--stdout", witness] if claim["domain"] == BUCK_LEAF else []
            run = subprocess.run([*self.command("get", claim), "--signed-only", *original],
                                 capture_output=True, env=env)
            try:
                reply = json.loads(run.stdout)
                row = reply["result"]
                if (reply["v"] != 2 or reply["exit"] != run.returncode or row["key"] != claim["key"]
                        or row["domain"] != claim["domain"] or type(row["epoch"]) is not int):
                    return None
                if run.returncode == 1 and (reply.get("error") or {}).get("code") == "verdict_missing":
                    self.epochs[claim["key"]] = row["epoch"]
                    return None
                if (run.returncode != 0 or row["hit"] is not True
                        or not HEX.fullmatch(row["origin"]) or not row["basis"]["testers"] or not row["evidence"]):
                    return None
                self.epochs[claim["key"]] = row["epoch"]
                return dict(row, producer=json.loads(witness.read_bytes())) if original else row
            except (OSError, ValueError, KeyError, TypeError):
                return None

    def publish(self, claim, producer):
        if not self.binary:
            return
        self.read(claim)
        if self.epochs.get(claim["key"]) != producer["epoch"]:
            return
        with TemporaryDirectory(prefix="sentinel-publish-") as raw:
            path = Path(raw) / "producer.json"
            path.write_text(json.dumps(producer))
            # The signed writer runs only on the controller, after its SSH
            # receipt has qualified. No publisher credentials go to Buck.
            done = subprocess.run([*self.command("put", claim), "--outcome", '"Passed"', "--stdout", path],
                                  stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
            if done.returncode:
                print("sentinel: leaf publication unavailable", flush=True)


def candidate_claims(root, labels, jobs, sha):
    """Resolve the verifier's own configured commands and input bytes at the candidate."""
    selected = sorted(ELIGIBLE.intersection(labels))
    if not selected:
        return {}
    buck = root / ".buck2/bin/buck2"
    configured = configured_targets(root, buck, selected)
    claims = requirements(root, buck, configured, str(jobs), sha, build_jobs="2")
    if not clean(root, sha):
        raise ValueError("candidate checkout changed during leaf verification")
    return claims


def confirmed(report, gate, depot, required):
    """Check every passing leaf against its execution or independently required signed claim."""
    verdicts, configured = report["verdicts"], report["configured"]
    evidence, executions = report.get("leaf_evidence"), report.get("executions")
    if not isinstance(evidence, dict) or not isinstance(executions, dict) or configured.keys() != verdicts.keys():
        raise ValueError("missing per-leaf execution evidence")
    passed = {label for label, outcome in verdicts.items() if outcome == "pass"}
    fresh, reused = evidence.get("fresh"), evidence.get("reused")
    if (not isinstance(fresh, dict) or not isinstance(reused, dict) or fresh.keys() & reused.keys()
            or fresh.keys() | reused.keys() != passed or not passed <= executions.keys()
            or not executions.keys() <= verdicts.keys()):
        raise ValueError("execution evidence does not cover the passing leaves exactly")
    for label, row in fresh.items():
        if (executions[label] != "fresh" or not fresh_result(row, label, configured[label])
                or row.get("revision") != report["sha"]):
            raise ValueError(f"{label}: no fresh passing execution")
    for label, row in reused.items():
        claim = required.get(label)
        if (executions[label] != "depot" or not claim or claim != evidence.get("claims", {}).get(label)
                or claim["platform"] != configured[label] or not may_count(row, gate, claim, depot)):
            raise ValueError(f"{label}: no current signed producer for the required {gate} configuration")


def retained_receipt(report, required):
    """Persist the controller's requirements and the execution that decided each passing leaf."""
    receipt = {key: report[key] for key in ("sha", "shard", "configured", "verdicts", "executions", "local_changes", "partial")}
    evidence = report["leaf_evidence"]
    receipt["leaf_evidence"] = dict(fresh=evidence["fresh"], reused=evidence["reused"],
                                    claims={label: required[label] for label in required.keys() & receipt["configured"].keys()})
    return receipt


def publish_passes(report, sha, depot, required):
    evidence = report.get("leaf_evidence", {})
    for label, producer in evidence.get("producers", {}).items():
        claim = required.get(label, {})
        if (label in ELIGIBLE and claim.get("domain") == DOMAIN and claim.get("outcome") == "Passed"
                and HEX.fullmatch(claim.get("key", "")) and HEX.fullmatch(claim.get("config", ""))
                and report["executions"].get(label) == "fresh" and report["verdicts"].get(label) == "pass"
                and claim.get("label") == label and claim.get("platform") == report["configured"][label]
                and producer.get("result") == evidence["fresh"].get(label)
                and fresh_producer(producer, claim, producer.get("epoch"))
                and producer["sha"] == sha and producer["day"] == utc_day()):
            depot.publish(claim, producer)
