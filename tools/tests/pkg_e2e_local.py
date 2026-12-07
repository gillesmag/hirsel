#!/usr/bin/env python3
"""pkg-e2e-local: the shipped CLI against a real registry on loopback (plan Tier A, §3.3).

The registry is `hirsel-lang/registry`'s local-boot release tarball (the writer and Front with the
toolchain the writer compiles uploads with), pinned by sha256 as //tools/buck2:registry-local-boot;
Buck verifies the digest before it unpacks the archive. Its `boot` serves HTTPS on 127.0.0.1 at an
ephemeral port with a CA, signing keys and a state directory made for the run, prints one JSON line
(`url`, `ca`, `release_key`, `status_key`, `legal_key`, `state`), and on SIGTERM stops both
processes and removes the state directory. Each client is a separate user (HOME, ssh key, config,
caches) whose config routes every scope to that registry, trusting its keys and CA.

Each step names the bug it catches:
- A1 pack: the dry-run root differs from the root the registry accepts.
- A2 publish: a second publish of the same version moves its release, a changed source under the
  same version is accepted, a key the scope never granted publishes into it, a granted key cannot,
  or a revoked grant still publishes.
- A3 cooldown: a floating `add` takes a release younger than the client's wait (the 72 h default,
  in human output naming the exact add that works, or `host.registry.min_age_s`), a refusal
  writes files, or the wait never ends against the real checkpoint's publication time.
- A4 transitive and conflict: an exact add pins its dependency's dependency with a root other than
  the one published, or an add whose closure binds one major to two roots is not refused by name, or
  the refusal writes files.
- A5 path and workspace: `--root` is taken on a registry release instead of its logged root, or a
  workspace lock misses rows reached through a member path or a workspace-root (`Inherit`) binding.
- A6 update: `update --plan` writes files; `update --locked` or `update --frozen` is not refused by
  name (in both forms) while an update is pending, or writes files; or `update` does not move an
  exact binding to the newest release of its major. The CLI refuses both flags outright (cli.md,
  "Updating dependencies"); the two refusals differ only in the flag they name.
- A7 remove: rows only the removed binding reached stay in the lock.
- A8 fetch, offline and tamper: a cold store under --offline is not refused by name, `fetch` does not
  fill it from the registry, a byte flipped in a fetched archive passes, or an edited lock root is
  accepted.
- A9 audit: an advisory, its withdrawal or a retirement signed into the registry does not change
  `audit`'s exit and reason.
- A10 use: a resolved dependency does not check, test or build in its consumer.
- A11: every step's report or refusal is read in both the human and --json forms (a mutation's
  second form is an idempotent rerun or its --plan/--dry-run), and every --json document conforms
  to the result contract the shipped CLI publishes for its command in `hirsel CMD --help --json`:
  one document, an exit the contract lists, and where it is the v1 finite envelope, its `v`,
  `contract` (the flag's mode under --plan/--dry-run), `outcome.effect`, payload variant and
  payload fields. `new` and `fetch` have no --json form.
Last, SIGTERM must stop the registry with exit 0, remove its state directory and close its port.

Not reachable through the shipped CLI, so not here: a publish with a bad signature (the CLI always
signs with the key it names); the registry's own laws own that refusal.
"""
import argparse
import base64
import json
import os
from pathlib import Path
import platform
import re
import selectors
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time

VERSION = "1.0.0"
# A3: the client wait for the floating add that succeeds, in seconds. Steps between the alpha publish
# and that add overlap most of it.
AGE = 15
BOOT_SECONDS = 120
STEP_SECONDS = 180
STOP_SECONDS = 30
RATE_LIMIT_RETRIES = 30
BOOT_KEYS = ("url", "ca", "release_key", "status_key", "legal_key", "state")
DIGEST = re.compile(r"sha256:[0-9a-f]{64}")


class Failure(AssertionError):
    pass


def require(condition, message):
    if not condition:
        raise Failure(message)


def read_boot_line(process, deadline):
    """The boot's one JSON line, or a Failure naming why it never came."""
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ)
    line = b""
    while not line.endswith(b"\n"):
        left = deadline - time.monotonic()
        require(left > 0, f"boot printed no JSON line within {BOOT_SECONDS} s")
        if not selector.select(timeout=min(left, 1)):
            require(process.poll() is None, f"boot exited {process.returncode} before it served")
            continue
        chunk = os.read(process.stdout.fileno(), 4096)
        require(chunk, f"boot closed stdout before it served (exit {process.poll()})")
        line += chunk
    selector.close()
    ready = json.loads(line)
    require(isinstance(ready, dict) and set(BOOT_KEYS) <= ready.keys(), f"boot line lacks {BOOT_KEYS}: {line!r}")
    match = re.fullmatch(r"https://127\.0\.0\.1:([0-9]+)", ready["url"])
    require(match is not None, f"boot url is not https on 127.0.0.1: {ready['url']}")
    ready["port"] = int(match[1])
    return ready


def config_text(registry, age=None):
    client = f"host:Some(ClientHost(registry:Some(RegistryClient(min_age_s:Some({age}))))), " if age is not None else ""
    route = (f"Route(prefix: Global, url: {json.dumps(registry['url'])}, release_key: {json.dumps(registry['release_key'])}, "
             f"status_key: {json.dumps(registry['status_key'])}, legal_key: {json.dumps(registry['legal_key'])}, quorum: Preview)")
    return f"user_v1.Config({client}routes: [{route}])\n"


CONTRACTS = {}
# Breaks of a published result contract. They are collected, not raised, so one break leaves the
# rest of the flow running; the run fails on them after the registry stops.
BREAKS = []
# The JSON kinds a published payload's `types` names, as predicates on a parsed value.
KINDS = {
    "string": lambda value: isinstance(value, str),
    "boolean": lambda value: isinstance(value, bool),
    "integer": lambda value: isinstance(value, int) and not isinstance(value, bool),
    "array": lambda value: isinstance(value, list),
    "any": lambda value: True,
}


def command_words(argv):
    """The command an argv runs: `registry VERB` or its first word."""
    return tuple(argv[:2]) if argv[0] == "registry" else tuple(argv[:1])


def contract(hirsel, env, words):
    """The result contract the CLI publishes for WORDS: `hirsel WORDS --help --json` carries the
    command's description under `result`, and its output contract under that description's `result`."""
    if words not in CONTRACTS:
        result = subprocess.run([hirsel, *words, "--help", "--json"], env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=STEP_SECONDS)
        require(result.returncode == 0, f"`hirsel {' '.join(words)} --help --json` exited {result.returncode}")
        described = json.loads(result.stdout)["result"]
        require(described.get("name") == " ".join(words), f"help for {words} describes {described.get('name')}")
        require("json" in described["formats"], f"`hirsel {' '.join(words)}` publishes no json format: {described['formats']}")
        CONTRACTS[words] = described["result"]
    return CONTRACTS[words]


def conforms(step, argv, status, stdout, published):
    """Check one --json document against its command's published result contract; a break is
    recorded in BREAKS."""
    require(published["type"] == "finite", f"{step}: unexpected result type {published['type']}")
    lines = stdout.decode().split("\n")
    require(len(lines) == 2 and lines[1] == "", f"{step}: --json printed {len(lines) - 1} lines, not one document")
    document = json.loads(lines[0])
    require(isinstance(document, dict), f"{step}: the --json document is not an object")
    require(status in published["exit_codes"], f"{step}: exit {status} is not in the published {published['exit_codes']}")
    if "v" not in published:
        return document
    mode = next((published[flag] for flag in argv if isinstance(published.get(flag), dict)), published)
    expected = {"v": published["v"], "contract": mode["contract"]}
    found = {key: document.get(key) for key in expected}
    breaks = []
    if found != expected:
        breaks.append(f"the envelope has {found}, its published contract {expected}")
    if "effect" in mode and document["outcome"]["effect"] != mode["effect"]:
        breaks.append(f"outcome effect {document['outcome']['effect']}, published {mode['effect']}")
    payload = published.get("payload")
    if payload is not None:
        if document["outcome"]["kind"] not in payload["variants"]:
            breaks.append(f"outcome {document['outcome']['kind']} is not a published variant {payload['variants']}")
        if document.get("result") is not None:
            allowed = set(payload["fields"]) | set(payload.get("optional_fields", ()))
            extra = set(document["result"]) - allowed
            if extra:
                breaks.append(f"result fields {sorted(extra)} are not in the published {sorted(allowed)}")
            for name, value in document["result"].items():
                kind = payload["types"].get(name)
                if kind is not None and not KINDS[kind](value):
                    breaks.append(f"result field {name} is {type(value).__name__}, published {kind}")
    for message in breaks:
        print(f"contract break {step}: {message}", flush=True)
        BREAKS.append(f"{step} (`hirsel {' '.join(map(str, argv))}`): {message}")
    return document


class User:
    """One client: its own HOME and ssh key, config routing every scope to the local registry, and
    caches."""

    def __init__(self, hirsel, work, name, registry, age=None):
        self.hirsel = hirsel
        self.dir = work / name
        self.env = dict(os.environ)
        for variable, sub in (("HOME", "home"), ("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"),
                              ("XDG_STATE_HOME", "state"), ("XDG_DATA_HOME", "data")):
            (self.dir / sub).mkdir(parents=True, mode=0o700)
            self.env[variable] = str(self.dir / sub)
        self.env["SSL_CERT_FILE"] = registry["ca"]
        (self.dir / "config/hirsel").mkdir()
        (self.dir / "config/hirsel/config.hcfg").write_text(config_text(registry, age))
        ssh = self.dir / "home/.ssh"
        ssh.mkdir(mode=0o700)
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", ssh / "id_ed25519"],
                       check=True, timeout=STEP_SECONDS, stdin=subprocess.DEVNULL)
        self.public_key = ssh / "id_ed25519.pub"
        listed = subprocess.run(["ssh-keygen", "-l", "-f", self.public_key], check=True, timeout=STEP_SECONDS,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True).stdout.split()
        self.fingerprint = listed[1]

    def run(self, step, *argv, cwd=None, status=0):
        """Run `hirsel ARGV`; the parsed JSON object with --json, else stdout and stderr together. The
        registry rate-limits a scope's writes (exit 5, `registry rate limit`, retry after 1 s); such a
        refusal is retried, never expected."""
        for _ in range(RATE_LIMIT_RETRIES):
            result = subprocess.run([self.hirsel, *argv], cwd=cwd or self.dir, env=self.env, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=STEP_SECONDS)
            text = result.stdout.decode(errors="replace") + result.stderr.decode(errors="replace")
            if not (result.returncode == 5 and "registry rate limit" in text):
                break
            time.sleep(1)
        require(result.returncode == status,
                f"{step}: `hirsel {' '.join(map(str, argv))}` exited {result.returncode}, expected {status}\n{text}")
        if "--json" in argv:
            published = contract(self.hirsel, self.env, command_words(argv))
            text = conforms(step, argv, status, result.stdout, published)
        print(f"ok {step}", flush=True)
        return text

    def both(self, step, *argv, cwd=None, status=0):
        """STEP in the human form, then in the --json form: (text, document)."""
        human = self.run(step, *argv, cwd=cwd, status=status)
        return human, self.run(f"{step}, --json", *argv, "--json", cwd=cwd, status=status)

    def library(self, name, package):
        """The starter library (`lib.answer()` is 42), renamed to PACKAGE."""
        self.run(f"new {name}", "new", name, "--lib")
        path = self.dir / name
        manifest = path / "hirsel.hcfg"
        text, count = re.subn(r'name: "local/app"', f'name: "{package}"', manifest.read_text())
        require(count == 1, f"the starter manifest no longer names local/app once: {manifest}")
        manifest.write_text(text)
        return path

    def application(self, name):
        self.run(f"new {name}", "new", name)
        return self.dir / name


def lock_rows(path):
    """{package id: root} of the published rows in PATH's hirsel.lock."""
    text = (path / "hirsel.lock").read_text()
    return dict(re.findall(r'\("([^"]+)", LockRow\(\s*kind: Published\(\s*version: "[^"]*",\s*root: "(sha256:[0-9a-f]{64})"', text))


def files(path):
    return {name: (path / name).read_bytes() for name in ("hirsel.hcfg", "hirsel.lock")}


def published(report, package, version=VERSION):
    result = report.get("result") or {}
    require(report.get("exit") == 0 and report.get("error") is None
            and result.get("name") == package and result.get("version") == version
            and DIGEST.fullmatch(result.get("root", "")), f"publish of {package} did not return a release: {report}")
    return result


def set_version(path, version):
    manifest = path / "hirsel.hcfg"
    text, count = re.subn(r'version: "[0-9.]+"', f'version: "{version}"', manifest.read_text(), count=1)
    require(count == 1, f"{manifest} names no version")
    manifest.write_text(text)


def flow(hirsel, work, registry):
    alice = User(hirsel, work, "alice", registry)
    planned_scope = alice.run("A2 enroll --dry-run", "registry", "enroll", "--self-certified", "--dry-run")
    enrolled = alice.run("A2 enroll", "registry", "enroll", "--self-certified", "--json")["result"]
    scope = enrolled["scope"]["name"]
    require(re.fullmatch(r"k\.hirsel\.ai/[a-z2-7]{26}", scope), f"enrolled scope is not self-certified: {scope}")
    # A self-certified scope is named by a key each enroll makes, so the plan names another scope.
    require(re.search(rf"^enroll k\.hirsel\.ai/[a-z2-7]{{26}} on {re.escape(registry['url'])}$", planned_scope, re.M),
            f"the human enroll plan does not name a self-certified scope on the registry:\n{planned_scope}")
    alpha, beta = f"{scope}/alpha", f"{scope}/beta"

    # A1 and A2 on alpha.
    alpha_dir = alice.library("alpha", alpha)
    human, plan_env = alice.both("A1 dry run", "publish", "--dry-run", cwd=alpha_dir)
    plan = plan_env["result"]
    require(plan.get("dry_run") is True and DIGEST.fullmatch(plan.get("root", "")), f"dry run planned no root: {plan_env}")
    require(plan["root"] in human, f"the human dry run does not name its root {plan['root']}:\n{human}")
    first = published(alice.run("A2 publish", "publish", "--json", cwd=alpha_dir), alpha)
    published_at = time.monotonic()
    require(first["root"] == plan["root"], f"published root {first['root']} differs from the dry run's {plan['root']}")
    again = published(alice.run("A2 publish again", "publish", "--json", cwd=alpha_dir), alpha)
    require((again["root"], again["release"]) == (first["root"], first["release"]),
            f"publishing the same content again moved the release: {first} then {again}")
    source = alpha_dir / "lib.hirsel"
    kept = source.read_bytes()
    source.write_bytes(kept + b"\npub fn another() -> u64 {\n    43\n}\n")
    conflict = alice.run("A2 changed content", "publish", "--json", cwd=alpha_dir, status=3)
    require(conflict["error"]["code"] == "registry_label_conflict",
            f"changed content under {VERSION} was not a label conflict: {conflict}")

    # A3 with a short client wait: refused while alpha is younger than AGE. This runs straight after
    # the publish, so the margin is AGE less the steps above; the human forms of those steps follow it.
    carol = User(hirsel, work, "carol", registry, age=AGE)
    carol_app = carol.application("app")
    early = carol.run("A3 floating add inside min_age_s", "add", f"{alpha}@1", "--json", cwd=carol_app, status=75)
    require(early["error"]["code"] == "registry_cooldown", f"early floating add was not a cooldown: {early}")
    human = alice.run("A2 changed content, human", "publish", cwd=alpha_dir, status=3)
    require("registry_label_conflict" in human,
            f"the human refusal of changed content does not name registry_label_conflict:\n{human}")
    source.write_bytes(kept)
    human = alice.run("A2 publish again, human", "publish", cwd=alpha_dir)
    require(first["root"] in human, f"the human re-publish does not name the release root:\n{human}")

    # A2 authority: a key the scope never granted is refused; granted, it publishes; revoked, it is
    # refused again.
    evil = f"{scope}/evil"
    mallory = User(hirsel, work, "mallory", registry)
    evil_dir = mallory.library("evil", evil)
    human, foreign = mallory.both("A2 foreign key", "publish", cwd=evil_dir, status=3)
    require(foreign["error"]["code"] == "registry_role" and foreign["result"].get("scope") == scope,
            f"a key the scope never granted was not refused by role: {foreign}")
    require("registry_role" in human and scope in human, f"the human foreign-key refusal does not name role and the scope:\n{human}")
    grant = ("registry", "grant", scope, mallory.public_key, "--role", "publisher", "--yes")
    # The human plan prints the scope's grant set after the change, an ed25519 key as its 32 raw
    # bytes in base64 (the last 32 bytes of the ssh wire blob).
    key = base64.b64encode(base64.b64decode(mallory.public_key.read_text().split()[1])[-32:]).decode()
    human = alice.run("A2 grant --dry-run", *grant, "--dry-run")
    require(f"grant {scope} on " in human and key in human, f"the human grant plan does not add the key:\n{human}")
    alice.run("A2 grant", *grant, "--json")
    published(mallory.run("A2 granted key publishes", "publish", "--json", cwd=evil_dir), evil)
    revoke = ("registry", "revoke", scope, mallory.fingerprint, "--yes")
    human = alice.run("A2 revoke --dry-run", *revoke, "--dry-run")
    require(scope in human and key not in human, f"the human revoke plan keeps the key:\n{human}")
    alice.run("A2 revoke", *revoke, "--json")
    set_version(evil_dir, "1.1.0")
    human, revoked = mallory.both("A2 revoked key", "publish", cwd=evil_dir, status=3)
    require(revoked["error"]["code"] == "registry_role" and mallory.fingerprint in revoked["error"].get("message", ""),
            f"a revoked grant was not refused by role: {revoked}")
    require("registry_role" in human and mallory.fingerprint in human, f"the human revoked-key refusal:\n{human}")

    # A4: beta depends on alpha.
    beta_dir = alice.library("beta", beta)
    alice.run("A4 beta binds alpha", "add", f"{alpha}@{VERSION}", "--json", cwd=beta_dir)
    unchanged(alice, "A4 beta binds alpha", f"{alpha}@{VERSION}", beta_dir)
    with (beta_dir / "lib.hirsel").open("a") as lib:
        lib.write("\npub fn doubled() -> u64 {\n    alpha.lib.answer() + alpha.lib.answer()\n}\n")
    beta_release = published(alice.run("A4 publish beta", "publish", "--json", cwd=beta_dir), beta)
    human = alice.run("A4 publish beta again, human", "publish", cwd=beta_dir)
    require(beta_release["root"] in human, f"the human re-publish of beta does not name its root:\n{human}")

    # A3 with the default wait, in human and JSON form; a refusal writes nothing.
    bob = User(hirsel, work, "bob", registry)
    app = bob.application("app")
    before = files(app)
    human, cooled = bob.both("A3 floating add, default wait", "add", f"{beta}@1", cwd=app, status=75)
    require("72 h" in human and f"hirsel add {beta}@{VERSION}" in human,
            f"the cooldown refusal does not name the 72 h wait and the exact add:\n{human}")
    require(cooled["error"]["code"] == "registry_cooldown", f"the JSON default-wait refusal is not a cooldown: {cooled}")
    require(files(app) == before, "a refused add changed hirsel.hcfg or hirsel.lock")
    added = bob.run("A3 exact add", "add", f"{beta}@{VERSION}", "--json", cwd=app)
    require(added["result"]["evidence"]["root"] == beta_release["root"], f"added beta root differs from the published one: {added}")
    unchanged(bob, "A3 exact add", f"{beta}@{VERSION}", app)
    rows = lock_rows(app)
    require(rows == {f"{alpha}@1": first["root"], f"{beta}@1": beta_release["root"]},
            f"the lock does not pin beta and its dependency alpha at their published roots: {rows}")

    # A10: the consumer uses the dependency; its test asserts the value that crossed both packages.
    main, tests = app / "main.hirsel", app / "tests.hirsel"
    plain, plain_tests = main.read_bytes(), tests.read_bytes()
    main.write_bytes(plain + b"\npub fn borrowed() -> u64 {\n    beta.lib.doubled()\n}\n")
    tests.write_bytes(plain_tests + b"\n@test\nfn test_borrowed() -> Result[(), ()] {\n    assert(main.borrowed() == 84)\n    Ok(())\n}\n")
    bob.both("A10 check", "check", "--locked", cwd=app)
    tested, tested_json = bob.both("A10 test", "test", "--locked", cwd=app)
    require("test_borrowed" in tested and "2 passed, 0 failed" in tested, f"the dependency's test did not pass:\n{tested}")
    require("test_borrowed" in json.dumps(tested_json), f"the JSON test report does not name test_borrowed: {tested_json}")
    bob.both("A10 build", "build", "--locked", cwd=app)

    # A8 on a cold store: offline is refused by name, fetch fills it, a flipped byte and an edited lock
    # root are refused.
    cold = dict(bob.env, XDG_CACHE_HOME=str(bob.dir / "cold-cache"), XDG_STATE_HOME=str(bob.dir / "cold-state"))
    warm = bob.env
    bob.env = cold
    offline, offline_json = bob.both("A8 cold --frozen", "check", "--frozen", cwd=app, status=2)
    missing = "is not in the package store, and --offline does not fetch"
    require(missing in offline, f"cold offline check:\n{offline}")
    require(missing in json.dumps(offline_json), f"the JSON cold offline check lacks its reason: {offline_json}")
    bob.run("A8 fetch", "fetch", "--locked", cwd=app)
    bob.both("A8 warm --frozen", "check", "--frozen", cwd=app)
    archive = bob.dir / "cold-cache/hirsel/packages" / first["root"][7:9] / first["root"][9:]
    require(archive.is_file(), f"fetch left no archive for alpha at {archive}")
    damaged = bytearray(archive.read_bytes())
    damaged[len(damaged) // 2] ^= 0xFF
    archive.chmod(0o600)
    archive.write_bytes(damaged)
    tampered, tampered_json = bob.both("A8 flipped byte", "check", "--frozen", cwd=app, status=2)
    require("is damaged in" in tampered and first["root"] in tampered, f"a damaged archive was not refused:\n{tampered}")
    require("is damaged in" in json.dumps(tampered_json), f"the JSON damaged-archive refusal lacks its reason: {tampered_json}")
    bob.env = warm
    lock = app / "hirsel.lock"
    pinned = lock.read_bytes()
    lock.write_bytes(pinned.replace(first["root"].encode(), b"sha256:" + b"0" * 64))
    edited, edited_json = bob.both("A8 edited lock root", "check", "--locked", cwd=app, status=2)
    require("stale under --locked" in edited, f"an edited lock root was not refused:\n{edited}")
    require("stale under --locked" in json.dumps(edited_json), f"the JSON stale-lock refusal lacks its reason: {edited_json}")
    lock.write_bytes(pinned)

    # A7: removing beta prunes alpha too.
    main.write_bytes(plain)
    tests.write_bytes(plain_tests)
    before = files(app)
    human = bob.run("A7 remove --plan", "remove", "beta", "--plan", cwd=app)
    require(beta_release["root"] in human, f"the human remove plan does not name beta's root:\n{human}")
    require(files(app) == before, "remove --plan changed hirsel.hcfg or hirsel.lock")
    bob.run("A7 remove", "remove", "beta", "--json", cwd=app)
    require(lock_rows(app) == {}, f"remove left published rows: {lock_rows(app)}")
    require(beta not in (app / "hirsel.hcfg").read_text(), "remove left beta in hirsel.hcfg")
    bob.both("A7 check", "check", "--locked", cwd=app)

    # A3 once alpha is AGE seconds old. Alpha 1.0.0 is still the only release of its major.
    time.sleep(max(0.0, published_at + AGE + 2 - time.monotonic()))
    late = carol.run("A3 floating add past min_age_s", "add", f"{alpha}@1", "--json", cwd=carol_app)
    require(late["result"]["evidence"]["root"] == first["root"], f"the floating add resolved another root: {late}")
    unchanged(carol, "A3 floating add past min_age_s", f"{alpha}@1", carol_app)

    # A4 conflict and A6 update, for a client with no wait: delta needs alpha 1.1.0, and dave binds
    # alpha 1.0.0 exactly.
    set_version(alpha_dir, "1.1.0")
    newer = published(alice.run("A6 publish alpha 1.1.0", "publish", "--json", cwd=alpha_dir), alpha, "1.1.0")
    delta = f"{scope}/delta"
    delta_dir = alice.library("delta", delta)
    alice.run("A4 delta binds alpha 1.1.0", "add", f"{alpha}@1.1.0", "--json", cwd=delta_dir)
    unchanged(alice, "A4 delta binds alpha 1.1.0", f"{alpha}@1.1.0", delta_dir)
    delta_release = published(alice.run("A4 publish delta", "publish", "--json", cwd=delta_dir), delta)
    human = alice.run("A4 publish delta again, human", "publish", cwd=delta_dir)
    require(delta_release["root"] in human, f"the human re-publish of delta does not name its root:\n{human}")
    dave = User(hirsel, work, "dave", registry, age=0)
    dave_app = dave.application("app")
    dave.run("A4 exact alpha 1.0.0", "add", f"{alpha}@{VERSION}", "--json", cwd=dave_app)
    unchanged(dave, "A4 exact alpha 1.0.0", f"{alpha}@{VERSION}", dave_app)
    before = files(dave_app)
    clash, clash_json = dave.both("A4 two roots for one major", "add", f"{delta}@{VERSION}", cwd=dave_app, status=2)
    require(f"{alpha}@1 is bound to more than one root" in clash and first["root"] in clash and newer["root"] in clash,
            f"a closure binding alpha@1 to two roots was not refused by name:\n{clash}")
    require("is bound to more than one root" in clash_json["error"]["message"], f"the JSON conflict lacks its reason: {clash_json}")
    require(files(dave_app) == before, "a refused conflicting add changed hirsel.hcfg or hirsel.lock")
    planned, plan = dave.both("A6 update --plan", "update", "--plan", cwd=dave_app)
    moves = [(change["before"]["root"], change["after"]["root"]) for change in plan["result"]["evidence"]["changed"]]
    require(moves == [(first["root"], newer["root"])], f"update --plan did not plan alpha 1.0.0 to 1.1.0: {plan}")
    require(newer["root"] in planned, f"the human plan does not name the new root:\n{planned}")
    require(files(dave_app) == before, "update --plan changed hirsel.hcfg or hirsel.lock")
    # A6 --locked and --frozen while the lock pins alpha 1.0.0 and update would move it: both are
    # refused by name and write nothing. `--frozen` is `--locked --offline`; for update the only
    # difference is the flag the refusal names.
    for flag in ("--locked", "--frozen"):
        human, refused = dave.both(f"A6 update {flag}", "update", flag, cwd=dave_app, status=2)
        reason = f"hirsel update refuses {flag}"
        require(reason in human, f"update {flag} is not refused by name:\n{human}")
        require(refused["outcome"]["effect"] == "none" and reason in json.dumps(refused["error"]),
                f"the JSON update {flag} refusal lacks its reason or claims an effect: {refused}")
        require(files(dave_app) == before, f"update {flag} changed hirsel.hcfg or hirsel.lock")
    dave.run("A6 update", "update", "--json", cwd=dave_app)
    require(lock_rows(dave_app) == {f"{alpha}@1": newer["root"]}, f"update did not move alpha to 1.1.0: {lock_rows(dave_app)}")
    after = files(dave_app)
    dave.run("A6 update again, human", "update", cwd=dave_app)
    require(files(dave_app) == after, "a second update changed hirsel.hcfg or hirsel.lock")
    dave.run("A4 delta after update", "add", f"{delta}@{VERSION}", "--json", cwd=dave_app)
    unchanged(dave, "A4 delta after update", f"{delta}@{VERSION}", dave_app)

    # A5: a workspace whose member binds alpha by path and whose root binds beta for every member.
    workspace = dave.dir / "ws"
    workspace.mkdir()
    (workspace / "hirsel.hcfg").write_text('pkg_v1.Workspace(members: ["app", "util"])\n')
    dave.run("A5 new member app", "new", "ws/app")
    util = dave.library("ws/util", "local/util")
    human, rooted = dave.both("A5 --root on a release", "add", f"{alpha}@{VERSION}", "--root", newer["root"],
                              cwd=util, status=2)
    require("bound to its logged root" in rooted["error"]["message"], f"--root on a registry release was not refused: {rooted}")
    require("bound to its logged root" in human, f"the human --root refusal lacks its reason:\n{human}")
    dave.run("A5 member binds alpha", "add", f"{alpha}@{VERSION}", "--json", cwd=util)
    unchanged(dave, "A5 member binds alpha", f"{alpha}@{VERSION}", util)
    dave.run("A5 path to a member", "add", "../util", "--json", cwd=workspace / "app")
    unchanged(dave, "A5 path to a member", "../util", workspace / "app")
    dave.run("A5 --workspace", "add", f"{beta}@1", "--workspace", "--json", cwd=workspace / "app")
    unchanged(dave, "A5 --workspace", f"{beta}@1", workspace / "app", "--workspace")
    require('("beta", Inherit)' in (workspace / "app/hirsel.hcfg").read_text(), "the member does not inherit beta")
    rows = lock_rows(workspace)
    require(rows == {f"{alpha}@1": first["root"], f"{beta}@1": beta_release["root"]},
            f"the workspace lock does not pin the member's and the root's bindings: {rows}")
    dave.both("A5 check", "check", "--locked", cwd=workspace / "app")

    # A9: dave's app binds alpha 1.1.0; its owner advises, withdraws and retires it.
    human, clean = dave.both("A9 audit clean", "audit", cwd=dave_app)
    require(all(not package["registry"]["advisories"] for package in clean["result"]["packages"]), f"advisories before any: {clean}")
    require("OSV-" not in human and "retired" not in human, f"the human clean audit reports a finding:\n{human}")
    advisory = work / "advisory.json"
    advisory.write_text(json.dumps({"id": "OSV-PKG-E2E", "modified": "2026-01-01T00:00:00Z", "summary": "pkg-e2e-local",
                                    "affected": [{"package": {"name": alpha, "ecosystem": "Hirsel"}, "versions": ["1.1.0"]}]}))
    advise = ("registry", "advise", f"{alpha}@1.1.0", "--osv", advisory)
    human = alice.run("A9 advise --dry-run", *advise, "--dry-run")
    require("OSV-PKG-E2E" in human, f"the human advise plan does not name the advisory:\n{human}")
    alice.run("A9 advise", *advise, "--json")
    advised, advised_json = dave.both("A9 audit advised", "audit", cwd=dave_app, status=2)
    require(f"{alpha}@1: OSV-PKG-E2E" in advised, f"audit does not name the advisory:\n{advised}")
    require(any("OSV-PKG-E2E" in package["registry"]["advisories"] for package in advised_json["result"]["packages"]),
            f"the JSON audit lacks the advisory: {advised_json}")
    withdraw = ("registry", "advise", f"{alpha}@1.1.0", "--withdraw", "OSV-PKG-E2E")
    human = alice.run("A9 withdraw --dry-run", *withdraw, "--dry-run")
    require("OSV-PKG-E2E" in human, f"the human withdrawal plan does not name the advisory:\n{human}")
    alice.run("A9 withdraw", *withdraw, "--json")
    _, withdrawn = dave.both("A9 audit withdrawn", "audit", cwd=dave_app)
    require(all(not package["registry"]["advisories"] for package in withdrawn["result"]["packages"]),
            f"the JSON audit keeps a withdrawn advisory: {withdrawn}")
    retire = ("registry", "retire", f"{alpha}@1.1.0", "--reason", "security")
    human = alice.run("A9 retire --dry-run", *retire, "--dry-run")
    require(f"{alpha}@1.1.0" in human, f"the human retire plan does not name the release:\n{human}")
    alice.run("A9 retire", *retire, "--json")
    retired, retired_json = dave.both("A9 audit retired", "audit", cwd=dave_app, status=2)
    require(f"{alpha}@1: retired (security" in retired, f"audit does not name the retirement:\n{retired}")
    require("security" in json.dumps(retired_json), f"the JSON audit does not name the retirement: {retired_json}")


def unchanged(user, step, source, cwd, *flags):
    """STEP's add again, in the human form: it reports the binding unchanged and writes nothing."""
    before = files(cwd) if (cwd / "hirsel.lock").exists() else None
    human = user.run(f"{step} again, human", "add", source, *flags, cwd=cwd)
    require("unchanged" in human.lower(), f"{step}: adding {source} again does not report it unchanged:\n{human}")
    require(before is None or files(cwd) == before, f"{step}: adding {source} again changed hirsel.hcfg or hirsel.lock")


def port_closed(port):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            return False
    except OSError:
        return True


def stop(boot, registry, deadline):
    """SIGTERM the boot; it must exit 0, remove its state and close its port."""
    boot.send_signal(signal.SIGTERM)
    try:
        status = boot.wait(timeout=max(1, deadline - time.monotonic()))
    except subprocess.TimeoutExpired:
        os.killpg(boot.pid, signal.SIGKILL)
        boot.wait()
        raise Failure(f"boot did not exit within {STOP_SECONDS} s of SIGTERM")
    require(status == 0, f"boot exited {status} on SIGTERM")
    require(not Path(registry["state"]).exists(), f"boot left its state directory {registry['state']}")
    require(port_closed(registry["port"]), f"127.0.0.1:{registry['port']} still accepts connections")
    print("ok stop", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--hirsel", type=Path, default=os.environ.get("HIRSEL_TOOLCHAIN_BUNDLE") and
                        Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel")
    parser.add_argument("--registry", type=Path, default=os.environ.get("HIRSEL_REGISTRY_BOOT"),
                        help="the unpacked local-boot tarball (//tools/buck2:registry-local-boot)")
    args = parser.parse_args()
    if not args.hirsel or not args.registry:
        parser.error("pass --hirsel and --registry, or set HIRSEL_TOOLCHAIN_BUNDLE and HIRSEL_REGISTRY_BOOT")
    # The release ships linux-x86_64 only; any other host is a red, never a silent pass.
    if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
        sys.exit(f"pkg-e2e-local: the registry local-boot tarball is linux-x86_64 only, not {platform.system()} {platform.machine()}")
    hirsel = args.hirsel.resolve()
    work = Path(tempfile.mkdtemp(prefix="pkg-e2e-"))
    boot_tmp = work / "boot"
    boot_tmp.mkdir()
    # A minimal environment: nothing of the test's (HIRSEL_LAUNCH_COMPILER above all) reaches the
    # registry, which keeps its state and scratch in a directory of its own.
    boot = subprocess.Popen([args.registry.resolve() / "boot"], cwd=boot_tmp, start_new_session=True,
                            env={"PATH": os.defpath, "HOME": str(boot_tmp), "TMPDIR": str(boot_tmp), "LC_ALL": "C"},
                            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=(work / "boot.log").open("wb"))
    try:
        started = time.monotonic()
        registry = read_boot_line(boot, started + BOOT_SECONDS)
        require(Path(registry["state"]).parent == boot_tmp, f"boot kept its state outside its TMPDIR: {registry['state']}")
        print(f"ok boot {registry['url']} in {time.monotonic() - started:.1f} s", flush=True)
        flow(hirsel, work, registry)
        stop(boot, registry, time.monotonic() + STOP_SECONDS)
        require(not BREAKS, "--json documents break their published result contracts:\n" + "\n".join(BREAKS))
    except BaseException:
        if boot.poll() is None:
            os.killpg(boot.pid, signal.SIGKILL)
            boot.wait()
        sys.stderr.write((work / "boot.log").read_text(errors="replace")[-8000:])
        raise
    finally:
        shutil.rmtree(work, ignore_errors=True)
    print("pkg-e2e-local: pass", flush=True)


if __name__ == "__main__":
    try:
        main()
    except Failure as failure:
        sys.exit(f"pkg-e2e-local: {failure}")
