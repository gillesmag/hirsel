"""Fingerprint repeatable release preparation failures from their Git inputs."""
import hashlib
import json
import subprocess
import time

from release_queue import read_json, write_json

COOLDOWN = 6 * 3600
EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
GRAPH = (".buckconfig", ".buckroot", ".cargo", "Cargo.lock", "rust-toolchain.toml",
         "tools/buck2", "tools/native-toolchain", "tools/toolchain-dist/build",
         "tools/toolchain-dist/product.hcfg", "tools/toolchain-dist/product.py",
         ":(glob)**/BUCK", ":(glob)**/Cargo.toml", ":(glob)**/*.bzl")


def fingerprint(repository, commit, gate, error, inputs):
    entries = subprocess.check_output(
        ["git", "-C", repository, "diff", "--raw", "-z", "--no-renames", "--abbrev=40", EMPTY_TREE, commit,
         "--", *inputs])
    input_digest = hashlib.sha256(entries).hexdigest()
    digest = hashlib.sha256(json.dumps([gate, error, input_digest]).encode()).hexdigest()
    return digest, input_digest


def remember(path, checkout, commit, gate, error, inputs):
    error = error.replace(str(path.parent), "<candidate>").replace(str(checkout), "<checkout>")
    key, digest = fingerprint(checkout, commit, gate, error, inputs)
    write_json(path, dict(gate=gate, error=error, inputs=inputs,
                                               input_sha256=digest, fingerprint=key, failed_at=time.time()))


def matching_failure(queue, commit, now):
    for directory in queue.candidates.iterdir():
        for path in directory.glob("failure-*.json"):
            failed = read_json(path)
            if not failed or now >= failed["failed_at"] + COOLDOWN:
                continue
            key, _ = fingerprint(queue.repository, commit, failed["gate"], failed["error"], failed["inputs"])
            if key == failed["fingerprint"]:
                return failed
    return None


def build_failure(checkout, work, invoke):
    """Use a Buck user action's declared source closure and build graph inputs."""
    for name in ("bundle-buck.json", "helpers-buck.json"):
        report = read_json(work / name)
        if not report or report.get("error_category") != "USER":
            continue
        messages = {}
        for result in report["results"].values():
            for configured in result["configured"].values():
                for error in configured["errors"]:
                    action = error.get("action_error")
                    if action and "ACTION_COMMAND_FAILURE" in error["error_tags"]:
                        owner = action["key"]["owner"].partition(" ")[0]
                        if owner.startswith("root//"):
                            messages[owner] = error.get("message") or owner
        if not messages:
            continue
        targets = " ".join(map(json.dumps, sorted(messages)))
        sources = json.loads(invoke(".buck2/bin/buck2", "uquery", f"inputs(deps(set({targets})))", "--json",
                                    stdout=subprocess.PIPE, text=True).stdout)
        tracked = subprocess.check_output(["git", "-C", checkout, "ls-tree", "-rtz", "--name-only", "HEAD"],
                                          text=True).split("\0")
        inputs = {f":(literal){source}" for source in set(tracked).intersection(sources)}
        if inputs:
            return dict(gate=name, error=json.dumps(messages, sort_keys=True), inputs=sorted(inputs | set(GRAPH)))
    return None
