"""SAM GO deterministic golden-path `hirsel deploy` E2E suite.

Exercises the real `hirsel` CLI end-to-end through public commands:
  1. Scaffold a Place and run its printed dev command from a path with a space.
  2. Validate and offline-plan a Stack, then boot and pair with a local host.
  3. Observe pending Creation under --approve held, then refuse both roots.
  4. Approve both roots with public op decisions and call the live Places.
  5. Check Store identity and data after restart, both upgrades, and Stack rollback.
  6. Retire both roots with public op decisions.
"""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
import hashlib
import hmac
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen

from deploy_e2e_processes import descendants, fence_store_owner, store_holders
from deploy_e2e_golden_manifest import SECRET_NAME, render_stack_manifest


FIXTURE_ROOT = Path("tools/tests/fixtures/deploy-golden-path")
SECRET_VALUE = b"golden-path-sealed-hmac-secret-32b!"
ITEM_KEY = "alpha"
ITEM_SEED = "seed-alpha-42"


def free_address():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return f"127.0.0.1:{sock.getsockname()[1]}"


def until(what, check, limit=60.0, interval=0.05):
    deadline = time.monotonic() + limit
    last_error = None
    while time.monotonic() < deadline:
        try:
            value = check()
            if value:
                return value
        except Exception as err:  # noqa: BLE001 - retry transient startup errors
            last_error = err
        time.sleep(interval)
    if last_error is not None:
        raise AssertionError(f"{what} (last error: {last_error})") from last_error
    raise AssertionError(what)


# `hirsel dev` stays up after a failed first build, watching for a fix, so the
# wait must read these lines rather than run out its whole startup deadline.
DEV_FIRST_BUILD_FAILED = re.compile(
    r"^hirsel dev: (?:install )?build failed:|^hirsel dev .*: watching for changes\. Save a fix to try again\.$",
    re.MULTILINE,
)
DEV_LISTENING = re.compile(r"service=public address=(127\.0\.0\.1:[0-9]+)")


def wait_dev_listening(proc, log, limit=300.0, interval=0.05):
    """Return the public address `hirsel dev` prints, failing as soon as it exits or its build fails."""
    deadline = time.monotonic() + limit
    while True:
        text = log.read_text(errors="replace")
        if match := DEV_LISTENING.search(text):
            return match[1]
        code = proc.poll()
        if code is not None:
            raise AssertionError(f"hirsel dev exited {code} before it listened\n{text}")
        if failed := DEV_FIRST_BUILD_FAILED.search(text):
            raise AssertionError(f"hirsel dev failed its first build ({failed[0]!r})\n{text}")
        if time.monotonic() >= deadline:
            raise AssertionError(f"hirsel dev did not listen within {limit:.0f}s\n{text}")
        time.sleep(interval)


def run_cli(hirsel, env, *args, expected_code=0, stdin=None, binary_stdin=None, cwd=None):
    data = binary_stdin if binary_stdin is not None else (stdin.encode() if stdin is not None else None)
    proc = subprocess.run(
        [str(hirsel), *(str(a) for a in args)],
        env=env,
        input=data,
        capture_output=True,
        cwd=cwd,
    )
    stdout = proc.stdout.decode(errors="replace")
    stderr = proc.stderr.decode(errors="replace")
    assert proc.returncode == expected_code, (
        f"command {[str(a) for a in args]} exited {proc.returncode} (expected {expected_code})\n"
        f"stdout:\n{stdout}\nstderr:\n{stderr}"
    )
    return stdout, stderr


def run_json(hirsel, env, *args, expected_code=0, stdin=None, cwd=None):
    stdout, stderr = run_cli(hirsel, env, *args, expected_code=expected_code, stdin=stdin, cwd=cwd)
    try:
        return json.loads(stdout)
    except json.JSONDecodeError as err:
        raise AssertionError(f"invalid JSON from {args}: {stdout!r}\nstderr:\n{stderr}") from err


def http_json(url, method="GET", headers=None, timeout=10.0):
    req = Request(url, method=method, headers=headers or {})
    with urlopen(req, timeout=timeout) as resp:
        assert resp.status == 200, (url, resp.status)
        return json.loads(resp.read().decode())


def wait_ready(addr, prefix="", on_fail=None):
    url = f"http://{addr}{prefix}/hirsel/status"
    last_err = [""]

    def probe():
        try:
            with urlopen(url, timeout=2.0) as resp:
                status = json.loads(resp.read().decode())
                if status.get("phase") == "ready":
                    return status
                last_err[0] = f"status={status!r}"
        except (HTTPError, URLError, OSError, json.JSONDecodeError) as err:
            last_err[0] = repr(err)
            return None
        return None

    try:
        return until(f"{url} never became ready", probe, limit=60.0)
    except AssertionError as err:
        extra = f"\nlast probe: {last_err[0]}"
        if on_fail is not None:
            extra += f"\n{on_fail()}"
        raise AssertionError(f"{err}{extra}") from err


def ws_request(hirsel, env, artifact, url, entry, arg=None, *, timeout_ms=15000):
    cmd = [
        "call",
        artifact,
        "--url",
        url,
        "--set",
        "place.n_place=1048576",
        "--set",
        f"cli.call_timeout_ms={timeout_ms}",
        "--",
        entry,
    ]
    if arg is not None:
        cmd.extend(["--arg", arg])
    stdout, _ = run_cli(hirsel, env, *cmd)
    return stdout


def ws_call(hirsel, env, artifact, url, entry, arg=None):
    value = ws_granted(hirsel, env, artifact, url, entry, arg)
    assert isinstance(value, dict) and value.get("tag") == "Ok", (entry, value)
    return value.get("value")


def ws_granted(hirsel, env, artifact, url, entry, arg=None, *, timeout_ms=15000):
    reply = json.loads(ws_request(hirsel, env, artifact, url, entry, arg, timeout_ms=timeout_ms))
    assert reply.get("tag") == "Returned", (entry, reply)
    return reply.get("value")


def ws_query(hirsel, env, artifact, url, entry, arg=None):
    stdout = ws_request(hirsel, env, artifact, url, entry, arg)
    reply = json.loads(stdout.strip().splitlines()[-1])
    assert reply.get("tag") == "Cut" and reply.get("complete") is True, (entry, reply)
    return reply.get("value")


def product_env(env):
    """Compiler and launcher processes keep the user's own state and cache directories.

    The state directory's store key authenticates the shared local pack cache, so a
    private key would turn every cached pack into a miss. Operator receipts stay in
    the run's private XDG_STATE_HOME, beside its private XDG_CACHE_HOME.
    """
    env = dict(env)
    for name in ("XDG_STATE_HOME", "XDG_CACHE_HOME"):
        if name in os.environ:
            env[name] = os.environ[name]
        else:
            env.pop(name, None)
    return env


@contextmanager
def running_launcher(hirsel, state, env, log_path, idle_ms=300000, settings=(), *, extra_args=()):
    cmd = [
        str(hirsel),
        "dev",
        "launcher",
        "--control",
        str(state / "launcher.sock"),
        "--state",
        str(state),
        "--operator-listen",
        str(state / "operator.sock"),
        "--set",
        "host.max_places=8",
        "--set",
        f"host.idle_ms={idle_ms}",
    ]
    cmd += [*extra_args, *(arg for setting in settings for arg in ("--set", setting))]
    with log_path.open("ab") as err_log:
        proc = subprocess.Popen(cmd, env=product_env(env), stdout=err_log, stderr=err_log)
        try:
            last_probe = [""]

            def login_ready():
                if proc.poll() is not None:
                    raise AssertionError(
                        f"launcher exited early ({proc.returncode}):\n{log_path.read_text(errors='replace')}"
                    )
                if not (state / "operator.sock").exists():
                    last_probe[0] = "operator.sock not created yet"
                    return False
                attempt = subprocess.run(
                    [str(hirsel), "login", str(state), "--local"],
                    env=env,
                    capture_output=True,
                    text=True,
                )
                if attempt.returncode == 0:
                    return True
                last_probe[0] = f"rc={attempt.returncode} stdout={attempt.stdout!r} stderr={attempt.stderr!r}"
                return False

            try:
                until("hirsel login --local did not succeed against ephemeral launcher", login_ready, limit=60.0)
            except AssertionError as err:
                raise AssertionError(
                    f"{err}\nlast login probe: {last_probe[0]}\nlauncher log:\n{log_path.read_text(errors='replace')}"
                ) from err
            yield proc
        finally:
            stop_process(proc)


def build_recipe(hirsel, env, work, fixture_name, entry, grants):
    pkg = work / f"src-{fixture_name}"
    if fixture_name == "sidecar-v2":
        shutil.copytree(FIXTURE_ROOT / "sidecar", pkg)
        for file, before, after in (
            ("main.hirsel", '"sidecar-v1"', '"sidecar-v2"'),
            ("hirsel.hcfg", '"1.0.0"', '"1.1.0"'),
        ):
            path = pkg / file
            source = path.read_text()
            assert source.count(before) == 1, (file, before)
            path.write_text(source.replace(before, after))
    else:
        shutil.copytree(FIXTURE_ROOT / fixture_name, pkg)
    local_code = work / f"code-{fixture_name}"
    args = [
        "build",
        pkg,
        "--entry",
        entry,
        "--emit",
        "recipe",
        "--backend",
        "cranelift",
        "--code-store",
        local_code,
        "--dir",
        ".",
    ]
    for grant in grants:
        args.extend(["--grant", grant])
    stdout, _ = run_cli(hirsel, env, *args, cwd=work)
    recipe = stdout.strip()
    assert re.fullmatch(r"[0-9a-f]{64}", recipe), (fixture_name, recipe)
    return fixture_name, recipe, local_code


def merge_code_stores(dest, sources):
    dest.mkdir(parents=True, exist_ok=True)
    for src in sources:
        for path in sorted(src.rglob("*")):
            rel = path.relative_to(src)
            target = dest / rel
            if path.is_dir():
                target.mkdir(parents=True, exist_ok=True)
            elif not target.exists():
                target.parent.mkdir(parents=True, exist_ok=True)
                os.replace(path, target)
        shutil.rmtree(src, ignore_errors=True)


def expected_hmac(version, banner):
    return hmac.new(SECRET_VALUE, f"{version}:{banner}".encode(), hashlib.sha256).hexdigest()


def retire_group(hirsel, env, work, group_name):
    status = run_json(hirsel, env, "status", "--group", group_name, "--json")
    incarnation = status["result"]["incarnation"]
    plan_file = work / f"retire-{group_name}.json"
    plan = run_json(
        hirsel,
        env,
        "host",
        "retire",
        "--group",
        f"{group_name}@{incarnation}",
        "--delete-store",
        "--plan",
        "--json",
    )
    assert plan["outcome"]["effect"] == "none", plan
    plan_file.write_text(json.dumps(plan))
    op_id = plan["operation"]["id"]
    retired = run_json(
        hirsel,
        env,
        "op",
        "decide",
        op_id,
        "--approve",
        f"@{plan_file}",
        "--wait",
        "--json",
    )
    assert retired["result"]["phase"] == "retired", retired


def scaffold_dev(hirsel, env, work):
    project = work / "starter place"
    stdout, _ = run_cli(hirsel, env, "new", project.name, "--place", cwd=work)
    dev = next(line for line in stdout.splitlines() if line.strip().startswith("hirsel dev"))
    _, *args = shlex.split(dev)
    env = product_env(env)
    log = work / "starter.log"
    with log.open("wb") as output:
        proc = subprocess.Popen(
            [hirsel, *args], env=env, cwd=project, stdin=subprocess.DEVNULL,
            stdout=output, stderr=output,
        )
        try:
            # Match the installed Place starter laws' cold dev startup deadline.
            addr = wait_dev_listening(proc, log, limit=300.0)
            wait_ready(addr, on_fail=lambda: log.read_text(errors="replace"))
            token, _ = run_cli(hirsel, env, "dev", "token", cwd=project)
            client_env = dict(env, HIRSEL_STARTER_TOKEN=token.strip().encode().hex())
            args = [
                "call", "--url", f"ws://{addr}/hirsel", "--credential-env", "HIRSEL_STARTER_TOKEN",
                "--set", "cli.call_timeout_ms=15000",
            ]
            receipt = run_json(
                hirsel, client_env, *args, "--", "main/write_note",
                "--id", "19", "--text", "space-path note",
            )
            assert receipt["tag"] == "Returned" and receipt["value"] == {"tag": "Ok", "value": 19}, receipt
            read, _ = run_cli(hirsel, client_env, *args, "--", "main/notes")
            cut = json.loads(read.strip().splitlines()[-1])
            assert cut["tag"] == "Cut" and cut["complete"], cut
            assert cut["rows"] == [{
                "slot": "notes",
                "key": "00000013",
                "value": {"tag": "Some", "value": {"owner": "local", "text": "space-path note"}},
            }], cut
        finally:
            stop_process(proc)


def decide(hirsel, env, operation, plan, verdict, *, expected_code):
    digest = plan["result"]["plan_digest"]
    doc = f'host_v1.Decision(plan_digest: "{digest}", verdict: {verdict}, entries: [])'
    return run_json(
        hirsel, env, "op", "decide", operation, "--decision", "-", "--wait", "--json",
        stdin=doc, expected_code=expected_code,
    )


def approve_creation(hirsel, env, row):
    operation = row["operation"]
    for stage, exit_code in (("creation", 75), ("admission", 0)):
        assert row["outcome"]["kind"] == "AwaitDecision", row
        assert row["result"]["facts"]["stage"] == stage, row
        row = decide(hirsel, env, operation, row, "Approve", expected_code=exit_code)
        assert row["operation"]["id"] == operation, row
    assert row["outcome"]["kind"] == "Completed" and row["result"]["phase"] == "installed", row


def assert_unpublished(hirsel, env, group, addr):
    groups = run_json(hirsel, env, "ps", "--json")["result"]["groups"]
    assert all(row["group"] != group for row in groups), groups
    host, port = addr.rsplit(":", 1)
    with socket.socket() as sock:
        sock.settimeout(1.0)
        assert sock.connect_ex((host, int(port))) != 0, (group, addr)


def stop_process(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=15)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)


def run_golden_path(hirsel, work, hub_calls_only=False):
    t0 = time.monotonic()

    def mark(label):
        print(f"[{time.monotonic() - t0:6.1f}s] {label}", file=sys.stderr, flush=True)

    state = work / "host"
    state.mkdir(mode=0o700)
    config_home = work / "config"
    config_home.mkdir(mode=0o700)
    state_home = work / "operator"
    state_home.mkdir(mode=0o700)
    code_store = work / "code"
    log_path = work / "launcher.log"

    env = dict(
        os.environ,
        XDG_CONFIG_HOME=str(config_home),
        XDG_STATE_HOME=str(state_home),
        XDG_CACHE_HOME=str(work / "operator-cache"),
        TMPDIR=str(work),
    )

    if not hub_calls_only:
        scaffold_dev(hirsel, env, work)
        mark("called scaffolded Place from a path with a space")

    # Stdin selects a dedicated Hub so reply-loss injection fences only its executor.
    hub_grants = [
        "Stdin",
        "Clock",
        "Random",
        "Tasks",
        "Stderr",
        f"Secret:api_key=sealed:{SECRET_NAME} mac",
    ]
    item_grants = ["Clock", "Random", "Tasks", "Hub:vendor=attest", "Places:sessions=sessions"]
    sidecar_grants = ["Clock", "Random", "Tasks"]

    build_specs = [
        ("hub", "local/golden_hub@1/main/main", hub_grants),
        ("hub-v2", "local/golden_hub@1/main/main", hub_grants),
        ("item", "local/golden_item@1/main/main", item_grants),
        ("sidecar", "local/golden_sidecar@1/main/main", sidecar_grants),
        ("sidecar-v2", "local/golden_sidecar@1/main/main", sidecar_grants),
    ]
    if hub_calls_only:
        build_specs = [spec for spec in build_specs if not spec[0].endswith("-v2")]
    recipes = {}
    partial_stores = []
    with ThreadPoolExecutor(max_workers=4) as pool:
        futures = [
            pool.submit(build_recipe, hirsel, product_env(env), work, name, entry, grants)
            for name, entry, grants in build_specs
        ]
        for fut in futures:
            name, recipe, partial = fut.result()
            recipes[name] = recipe
            partial_stores.append(partial)
    merge_code_stores(code_store, partial_stores)
    hub_v1 = recipes["hub"]
    item_v1 = recipes["item"]
    sidecar_v1 = recipes["sidecar"]
    mark(f"built {len(build_specs)} recipes")

    manifest_v1 = work / "stack-v1.hcfg"
    manifest_hub_v2 = work / "stack-hub-v2.hcfg"
    manifest_v2 = work / "stack-v2.hcfg"
    manifests = [(manifest_v1, hub_v1, "1.0.0", sidecar_v1, "1.0.0")]
    if not hub_calls_only:
        hub_v2, sidecar_v2 = recipes["hub-v2"], recipes["sidecar-v2"]
        assert hub_v1 != hub_v2 and sidecar_v1 != sidecar_v2
        manifests.extend([
            (manifest_hub_v2, hub_v2, "1.1.0", sidecar_v1, "1.0.0"),
            (manifest_v2, hub_v2, "1.1.0", sidecar_v2, "1.1.0"),
        ])
    for manifest, hub_recipe, hub_version, sidecar_recipe, sidecar_version in manifests:
        manifest.write_text(render_stack_manifest(
            hub_recipe, hub_version, sidecar_recipe, sidecar_version, item_v1, "1.0.0", sidecar_v1,
        ))
        run_cli(hirsel, env, "data", "check", manifest)

    hub_addr = free_address()
    sidecar_addr = free_address()

    hub_args = ["--banner", "golden-stack"]
    if hub_calls_only:
        hub_args.extend(["--routes", "wire"])
    member_settings = [
        "--set",
        f"deploy.listen.hub={hub_addr}",
        "--set",
        f"deploy.listen.sidecar={sidecar_addr}",
        "--set",
        f"deploy.arguments.hub={json.dumps(hub_args)}",
        "--set",
        'deploy.arguments.sidecar=["--tag","sidecar-stack"]',
    ]

    plan_out = work / "offline-plan.json"
    offline = run_json(
        hirsel,
        env,
        "deploy",
        manifest_v1,
        "--code-store",
        code_store,
        "--plan",
        "--offline",
        "--plan-out",
        plan_out,
        *member_settings,
        "--json",
    )
    assert offline["exit"] == 0 and offline["result"]["mode"] == "offline", offline
    written_plan = json.loads(plan_out.read_text())
    assert written_plan["result"] == offline["result"]
    roots_by_name = {row["group"]: row for row in offline["result"]["roots"]}
    assert set(roots_by_name) == {"hub", "sidecar"}, roots_by_name
    for group_name, addr, front_host, expected_args in (
        ("hub", hub_addr, "hub.golden.test", hub_args),
        ("sidecar", sidecar_addr, "sidecar.golden.test", ["--tag", "sidecar-stack"]),
    ):
        row = roots_by_name[group_name]
        assert row["recipe_resolved"] is True, row
        create = row["create"]
        assert create["tenant"] == "golden", create
        assert create["listen"] == addr, create
        assert create["args"] == ["--origin", f"https://{front_host}", "--origin", "{origin}", *expected_args], create
        assert create["spread"] == ["local-eu"], create
        assert create["fronts"][0]["names"][0]["name"] == front_host, create
    assert roots_by_name["hub"]["create"]["places"][0]["param"] == "items"
    assert roots_by_name["hub"]["create"]["places"][0]["code"]["pinned"] == item_v1

    recovery_pub, _ = run_cli(hirsel, env, "secret", "recovery-public", binary_stdin=os.urandom(32))
    run_cli(hirsel, env, "secret", "init", "--state", state, "--recovery-recipient", recovery_pub.strip())

    with ExitStack() as stack:
        launcher_stack = stack.enter_context(ExitStack())
        launcher_proc = launcher_stack.enter_context(running_launcher(
            hirsel, state, env, log_path, idle_ms=3000 if hub_calls_only else 300000,
        ))

        contexts_file = config_home / "hirsel/contexts.json"
        assert contexts_file.is_file(), "hirsel login --local did not persist contexts.json"

        missing = run_json(hirsel, env, "secret", "status", "--manifest", manifest_v1, "--json", expected_code=1)
        assert missing["exit"] == 1 and missing["result"]["summary"]["missing"] == 1, missing

        run_cli(hirsel, env, "secret", "set", SECRET_NAME, binary_stdin=SECRET_VALUE)
        present = run_json(hirsel, env, "secret", "status", "--manifest", manifest_v1, "--json")
        assert present["exit"] == 0 and present["result"]["summary"]["present"] == 1 and present["result"]["summary"]["missing"] == 0

        def pending_creation(*settings):
            pending = run_json(
                hirsel, env, "deploy", manifest_v1, "--code-store", code_store, *member_settings,
                *settings, "--approve", "held", "--wait", "--json", expected_code=75,
            )
            roots = {row["group"]: row for row in pending["result"]["roots"]}
            assert set(roots) == {"hub", "sidecar"}, roots
            for group, addr in (("hub", hub_addr), ("sidecar", sidecar_addr)):
                held = roots[group]
                assert held["outcome"]["kind"] == "AwaitDecision", held
                observed = run_json(hirsel, env, "op", "get", held["operation"], "--json")
                assert observed["result"]["facts"]["stage"] == "creation", observed
                assert observed["result"]["plan_digest"] == held["result"]["plan_digest"], observed
                assert_unpublished(hirsel, env, group, addr)
            return pending["result"]["revision"], roots

        mark("submitting v1 Stack with --approve held")
        refused_revision, refusals = pending_creation()
        for group, addr in (("hub", hub_addr), ("sidecar", sidecar_addr)):
            held = refusals[group]
            operation = held["operation"]
            denied = decide(hirsel, env, operation, held, "Refuse", expected_code=1)
            assert denied["outcome"]["kind"] == "Failed" and denied["result"]["class"] == "denied", denied
            status = run_json(hirsel, env, "op", "get", operation, "--json")
            assert status["result"] == denied["result"], status
            assert_unpublished(hirsel, env, group, addr)
        mark("refused both pending creations and verified neither root was published")

        v1_revision, roots = pending_creation("--set", f"deploy.stack.previous={refused_revision}")
        for row in roots.values():
            approve_creation(hirsel, env, row)
        mark("explicitly approved both v1 roots")

        def diag():
            parts = []
            for g in ("hub", "sidecar"):
                p = subprocess.run([str(hirsel), "status", "--group", g, "--json"], env=env, capture_output=True, text=True)
                parts.append(f"status {g} (rc={p.returncode}): {p.stdout.strip()} {p.stderr.strip()}")
            parts.append("launcher.log:\n" + log_path.read_text(errors="replace")[-4000:])
            for logf in sorted(state.rglob("*stderr*")):
                if logf.is_file():
                    parts.append(f"{logf}:\n{logf.read_text(errors='replace')[-2000:]}")
            return "\n".join(parts)

        @contextmanager
        def dump_on_error():
            try:
                yield
            except Exception:
                print("=== DIAGNOSTICS ===\n" + diag(), file=sys.stderr, flush=True)
                raise

        stack.enter_context(dump_on_error())

        hub_status = wait_ready(hub_addr, on_fail=diag)
        wait_ready(sidecar_addr, on_fail=diag)
        hub_url = f"ws://{hub_addr}/hirsel"
        sidecar_url = f"ws://{sidecar_addr}/hirsel"
        hub_image = state / "objects/images" / hub_status["digest"]
        sidecar = run_json(hirsel, env, "status", "--group", "sidecar", "--json")["result"]
        sidecar_module = state / "objects/modules" / sidecar["assembly"]
        hub = run_json(hirsel, env, "status", "--group", "hub", "--json")["result"]
        store_ids = {"hub": hub["store_id"], "sidecar": sidecar["store_id"]}
        assert all(store_ids.values()) and len(set(store_ids.values())) == 2, store_ids

        def verify_root(group, recipe, activation=None):
            status = run_json(hirsel, env, "status", "--group", group, "--json")["result"]
            assert status["store_id"] == store_ids[group] and status["recipe"] == recipe, status
            if activation is not None:
                assert int(status["activation"]) > int(activation), status
            return status

        item = next(row for row in hub["class_rollouts"] if row["param"] == "items")
        assert item["recipe"] == item_v1, item
        child_module = state / "objects/modules" / item["assembly"]

        if not hub_calls_only:
            info_v1 = http_json(f"http://{hub_addr}/info")
            assert info_v1 == {
                "version": "v1",
                "banner": "golden-stack",
                "hmac": expected_hmac("v1", "golden-stack"),
            }, info_v1

        assert ws_call(hirsel, env, hub_image, hub_url, "main/put_note", json.dumps(["k1", "hello-v1"])) == "v1:hello-v1"
        got_note = ws_query(hirsel, env, hub_image, hub_url, "main/get_note", "k1")
        assert got_note == {"tag": "Some", "value": "hello-v1"}, got_note

        assert ws_call(hirsel, env, sidecar_module, sidecar_url, "main/bump", "7") == 7
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/total") == 7
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/version") == "sidecar-v1"

        def spawn_item(process):
            if hub_calls_only:
                kind, base = ws_granted(hirsel, env, hub_image, hub_url, "main/create_item",
                                        json.dumps([process, ITEM_KEY, ITEM_SEED]))
                return {"status": kind, "base": base}
            headers = {"X-Item-Key": ITEM_KEY, "X-Item-Seed": ITEM_SEED}
            if process:
                headers["X-Item-Room"] = "process"
            return http_json(f"http://{hub_addr}/spawn", method="POST", headers=headers)

        def session_rows():
            if hub_calls_only:
                rows = ws_granted(hirsel, env, hub_image, hub_url, "main/list_sessions")
                return [{"key": key, "base": base} for key, base in rows]
            return http_json(f"http://{hub_addr}/children", headers={"X-Sessions": "1"})

        spawned = spawn_item(False)
        assert spawned["status"] == "created", spawned
        match = re.search(r"(/place/[^/]+)/hirsel$", spawned["base"])
        assert match is not None, spawned
        child_prefix = match.group(1)

        wait_ready(hub_addr, prefix=child_prefix, on_fail=diag)
        child_url = f"ws://{hub_addr}{child_prefix}/hirsel"
        seed_v1 = ws_granted(hirsel, env, child_module, child_url, "main/get_seed")
        assert seed_v1 == ["v1", ITEM_KEY, ITEM_SEED], seed_v1

        process = spawn_item(True)
        assert process["status"] == "created", process
        process_prefix = re.search(r"(/place/[^/]+)/hirsel$", process["base"]).group(1)
        process_status = wait_ready(hub_addr, prefix=process_prefix, on_fail=diag)
        process_image = state / "objects/images" / process_status["digest"]
        births = [prefix.rsplit("/", 1)[1] for prefix in (child_prefix, process_prefix)]
        assert births[0] != births[1]
        sessions = {}
        def hub_status_now():
            return run_json(hirsel, env, "status", "--group", "hub", "--json")["result"]

        for prefix, artifact, birth, forged in zip(
            (child_prefix, process_prefix), (child_module, process_image), births, reversed(births),
        ):
            if hub_calls_only:
                # The child has a cached registration. Waking it via its own Front
                # does not warm the owning Hub. Observe placement while it serves.
                wait_ready(hub_addr, prefix=prefix, on_fail=diag)
                procs = descendants(launcher_proc.pid)
                pack = {pid for pid, argv in procs if argv and Path(argv[0]).name in {"pack_host", "hirsel-pack-host"}}
                holders = store_holders(procs, state / "groups" / birth)
                assert holders and (holders <= pack if prefix == child_prefix else holders.isdisjoint(pack)), (holders, pack)
                cold = until("Hub never parked before child call", lambda: (row if (row := hub_status_now())["health"] == "Cold" else None))
            answer = ws_granted(
                hirsel, env, artifact, f"ws://{hub_addr}{prefix}/hirsel", "main/ask_hub", forged,
            )
            assert answer[:2] == [birth, forged], answer
            session_key = (bytes([41]) + birth.encode("ascii") + b"\x02s1").hex()
            sessions[session_key] = answer[2]
            if hub_calls_only:
                after = hub_status_now()
                assert int(after["generation"]) == int(cold["generation"]) + 1, (cold, after)
        observed = session_rows()
        assert {r["key"]: r["base"].split("/")[-2] for r in observed} == sessions, observed
        assert len(set(sessions.values())) == 2
        if hub_calls_only:
            mark("both child executions woke the Hub and created distinct birth-partitioned sessions")
            key = (births[0] + "/debit-1").encode().hex()

            def reserved_birth():
                rows = session_rows()
                return next((row["base"] for row in rows if row["key"] == key), None)

            with ThreadPoolExecutor(max_workers=1) as pool:
                pending = pool.submit(ws_granted, hirsel, env, child_module, child_url, "main/ask_hub", "debit-1")
                first = until("the application never reserved its debit", reserved_birth)
                # The dedicated Hub owns exactly this Store in this launcher's process tree.
                # Fence that process after an independent manager read sees the reservation.
                fence_store_owner(launcher_proc.pid, state / "groups" / "hub", hub_status["digest"])
                assert pending.result() == ["InDoubt", "", ""]
            launcher_stack.close()
            launcher_stack = stack.enter_context(ExitStack())
            launcher_stack.enter_context(running_launcher(hirsel, state, env, log_path))
            wait_ready(hub_addr, prefix=child_prefix, on_fail=diag)
            assert reserved_birth() == first
            explicit = ws_granted(hirsel, env, child_module, child_url, "main/ask_hub", "debit-1")
            assert explicit == [births[0], "debit-1", "reserved"], explicit
            rows = session_rows()
            assert len(rows) == 3 and [r["base"] for r in rows if r["key"] == key] == [first], rows
            mark("reply loss returned InDoubt and the explicit retry preserved the single reservation")
            return

        assert (
            ws_call(
                hirsel,
                env,
                child_module,
                child_url,
                "main/write_kv",
                json.dumps(["slot1", "packed-v1-val"]),
            )
            == "item-v1:packed-v1-val"
        )
        got_kv = ws_query(
            hirsel,
            env,
            child_module,
            child_url,
            "main/read_kv",
            "slot1",
        )
        assert got_kv == {"tag": "Some", "value": "packed-v1-val"}, got_kv

        children = http_json(f"http://{hub_addr}/children")
        assert len(children) == 1 and children[0]["key"] == ITEM_KEY, children

        # The child woke at its first activation on the admitted template assembly.
        child = run_json(
            hirsel, env, "status", "--group", child_prefix.rsplit("/", 1)[-1], "--json",
        )["result"]
        assert child["assembly"] == item["assembly"] and child["activation"] == "1", child
        assert child["store_id"] and child["store_id"] not in store_ids.values(), child

        # Placement: the Hub is its own image process; the pack host, and no other
        # process, holds the class child's Store.
        procs = descendants(launcher_proc.pid)
        pack_hosts = {
            pid for pid, argv in procs
            if argv and Path(argv[0]).name in {"pack_host", "hirsel-pack-host"}
        }
        assert pack_hosts, procs
        assert any(argv and Path(argv[0]).name == hub_status["digest"] for _, argv in procs), procs
        groups = state / "groups"
        child_name = child_prefix.rsplit("/", 1)[-1]
        child_stores = {p.name for p in groups.iterdir() if re.fullmatch(r"c[a-z2-7]{40}", p.name)}
        assert child_stores == set(births), child_stores
        process_holders = store_holders(procs, groups / births[1])
        assert process_holders and process_holders.isdisjoint(pack_hosts), (process_holders, procs)
        holders = store_holders(procs, groups / child_name)
        assert holders and holders <= pack_hosts, (holders, procs)
        mark(f"class child served Packed by pack host {sorted(holders)} at activation 1")
        mark("verified v1 live HTTP/WS on hub + sidecar + packed child")

        launcher_stack.close()
        launcher_stack = stack.enter_context(ExitStack())
        launcher_stack.enter_context(running_launcher(hirsel, state, env, log_path))
        stack.enter_context(dump_on_error())

        wait_ready(hub_addr, on_fail=diag)
        wait_ready(sidecar_addr, on_fail=diag)
        assert verify_root("hub", hub_v1)["activation"] == hub["activation"]
        assert verify_root("sidecar", sidecar_v1)["activation"] == sidecar["activation"]
        assert ws_query(hirsel, env, hub_image, hub_url, "main/get_note", "k1") == {
            "tag": "Some",
            "value": "hello-v1",
        }
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/total") == 7
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/version") == "sidecar-v1"
        wait_ready(hub_addr, prefix=child_prefix, on_fail=diag)
        seed_after_restart = ws_granted(hirsel, env, child_module, child_url, "main/get_seed")
        assert seed_after_restart == ["v1", ITEM_KEY, ITEM_SEED], seed_after_restart
        assert ws_query(
            hirsel,
            env,
            child_module,
            child_url,
            "main/read_kv",
            "slot1",
        ) == {"tag": "Some", "value": "packed-v1-val"}
        mark("verified restart Store + Seed survival")

        deployed_v2 = run_json(
            hirsel,
            env,
            "deploy",
            manifest_hub_v2,
            "--code-store",
            code_store,
            "--set",
            f"deploy.stack.previous={v1_revision}",
            *member_settings,
            "--approve",
            "held",
            "--wait",
            "--json",
        )
        mark(
            "finished deploy v2: "
            + ", ".join(
                f"{r['group']} outcome={r['outcome']['kind']} assemble_ns={r['result'].get('report', {}).get('assemble_ns')}"
                for r in deployed_v2["result"]["roots"]
            )
        )
        assert deployed_v2["exit"] == 0, deployed_v2
        v2_roots = {row["group"]: row for row in deployed_v2["result"]["roots"]}
        assert v2_roots["hub"]["outcome"]["kind"] == "Completed", v2_roots["hub"]
        assert v2_roots["hub"]["result"]["phase"] == "installed", v2_roots["hub"]
        assert v2_roots["sidecar"]["outcome"]["kind"] == "AlreadyAt", v2_roots["sidecar"]
        assert v2_roots["sidecar"]["result"]["already_at"] is True, v2_roots["sidecar"]

        hub_v2_status = until(
            "hub did not switch to v2 image",
            lambda: wait_ready(hub_addr) if http_json(f"http://{hub_addr}/info")["version"] == "v2" else None,
            limit=60.0,
        )
        hub_image = state / "objects/images" / hub_v2_status["digest"]
        hub_updated = verify_root("hub", hub_v2, hub["activation"])
        verify_root("sidecar", sidecar_v1)

        info_v2 = http_json(f"http://{hub_addr}/info")
        assert info_v2 == {
            "version": "v2",
            "banner": "golden-stack",
            "hmac": expected_hmac("v2", "golden-stack"),
        }, info_v2
        assert ws_query(hirsel, env, hub_image, hub_url, "main/get_note", "k1") == {
            "tag": "Some",
            "value": "hello-v1",
        }
        assert (
            ws_call(
                hirsel,
                env,
                hub_image,
                hub_url,
                "main/put_note",
                json.dumps(["k2", "hello-v2"]),
            )
            == "v2:hello-v2"
        )

        wait_ready(sidecar_addr, on_fail=diag)
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/total") == 7
        assert ws_call(hirsel, env, sidecar_module, sidecar_url, "main/bump", "3") == 10

        wait_ready(hub_addr, prefix=child_prefix, on_fail=diag)
        seed_v2 = ws_granted(hirsel, env, child_module, child_url, "main/get_seed")
        assert seed_v2 == ["v1", ITEM_KEY, ITEM_SEED], seed_v2
        assert ws_query(
            hirsel,
            env,
            child_module,
            child_url,
            "main/read_kv",
            "slot1",
        ) == {"tag": "Some", "value": "packed-v1-val"}
        assert (
            ws_call(
                hirsel,
                env,
                child_module,
                child_url,
                "main/write_kv",
                json.dumps(["slot2", "packed-v2-val"]),
            )
            == "item-v1:packed-v2-val"
        )
        updated = run_json(
            hirsel, env, "deploy", manifest_v2, "--code-store", code_store, *member_settings,
            "--set", f"deploy.stack.previous={deployed_v2['result']['revision']}",
            "--approve", "held", "--wait", "--json",
        )
        updated_roots = {row["group"]: row for row in updated["result"]["roots"]}
        assert updated_roots["hub"]["outcome"]["kind"] == "AlreadyAt", updated_roots
        assert updated_roots["sidecar"]["outcome"]["kind"] == "Completed", updated_roots
        assert updated_roots["sidecar"]["result"]["phase"] == "installed", updated_roots
        sidecar_updated = verify_root("sidecar", sidecar_v2, sidecar["activation"])
        wait_ready(sidecar_addr, on_fail=diag)
        sidecar_module = state / "objects/modules" / sidecar_updated["assembly"]
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/version") == "sidecar-v2"
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/total") == 10
        assert ws_call(hirsel, env, sidecar_module, sidecar_url, "main/bump", "5") == 15
        assert ws_query(hirsel, env, hub_image, hub_url, "main/get_note", "k2") == {
            "tag": "Some", "value": "hello-v2",
        }
        mark("verified both v2 releases and retained Store values")

        rolled_back = run_json(
            hirsel, env, "rollback", "--revision", v1_revision, "--approve", "held", "--wait", "--json",
        )
        rolled_roots = {row["group"]: row for row in rolled_back["result"]["roots"]}
        assert set(rolled_roots) == {"hub", "sidecar"}, rolled_roots
        for group, initial in (("hub", hub), ("sidecar", sidecar)):
            row = rolled_roots[group]
            assert row["action"] == "rollback" and row["result"]["phase"] == "installed", row
            assert int(row["target_activation"]) == int(initial["activation"]), row

        verify_root("hub", hub_v1, hub_updated["activation"])
        sidecar_rolled_back = verify_root("sidecar", sidecar_v1, sidecar_updated["activation"])
        rolled_ready = until(
            "hub did not return to v1",
            lambda: wait_ready(hub_addr) if http_json(f"http://{hub_addr}/info")["version"] == "v1" else None,
            limit=60.0,
        )
        hub_image = state / "objects/images" / rolled_ready["digest"]
        assert http_json(f"http://{hub_addr}/info") == info_v1
        for key, value in (("k1", "hello-v1"), ("k2", "hello-v2")):
            assert ws_query(hirsel, env, hub_image, hub_url, "main/get_note", key) == {
                "tag": "Some", "value": value,
            }

        wait_ready(sidecar_addr, on_fail=diag)
        sidecar_module = state / "objects/modules" / sidecar_rolled_back["assembly"]
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/version") == "sidecar-v1"
        assert ws_query(hirsel, env, sidecar_module, sidecar_url, "main/total") == 15
        mark("verified both rolled back releases and retained v1/v2 data")

        retire_group(hirsel, env, work, "hub")
        retire_group(hirsel, env, work, "sidecar")

        def listeners_closed():
            for endpoint in (hub_addr, sidecar_addr):
                host_ip, port_str = endpoint.rsplit(":", 1)
                with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
                    if sock.connect_ex((host_ip, int(port_str))) == 0:
                        return False
            return True

        until("retired group listeners did not close", listeners_closed, limit=30.0)

    print("deploy_e2e_golden_path: PASS", flush=True)


def main():
    args = [arg for arg in sys.argv[1:] if arg != "--hub-calls"]
    hirsel = (Path(args[0]) if args else Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(
        prefix="deploy-golden-",
        dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT"),
    ) as temp:
        run_golden_path(hirsel, Path(temp).resolve(), hub_calls_only="--hub-calls" in sys.argv[1:])


if __name__ == "__main__":
    main()
