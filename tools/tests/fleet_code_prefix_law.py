"""Law 8c (9431 CP): release_is_recorded_only_over_a_complete_closure.

On an enrolled Fleet bucket host, denying PUT under `fleet/code/` causes a packed deploy
(both initial and upgrade), a source deploy (`--source`), and a fixed class template to fail
`CodeMissing` (`store`) without recording a release or writing a recipe key. Lifting the denial
records each release and passes the independent emitted-code-store walk.
"""
from contextlib import ExitStack
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path("core/tools").resolve()))
from scratch_xdg import scratch_xdg
from operator_fixture import deploy_fixture, pin_host
from store_object_server import KEYS, ObjectServer
from fleet_deploy_delivery import (
    SeatHandler, address, assignment_key, controlling_host, enroll_host,
    link_identity, place_host, process, redeem_host, seal_writer, until, verify_code_closure,
)


LAW8C_JOURNAL_PLAN = (
    'store.StreamPlan(sid: HostStreamId(hi: 9431, lo: 1), prefix: "journals", '
    'batching: Batching(max_wait_ms: Some(0), max_batch_bytes: Some(16781392)), '
    'stream: StreamSettings(max_slots: Some(3), max_pins: Some(2), hold_ms: Some(20000), '
    'idle_poll_ms: Some(250), index_every: Some(10000), pin_ttl_s: Some(0), '
    'slot_bytes: Some(131072), max_parked: Some(64)), '
    'pool: StreamPool(lanes: Some(2), reserve: Some(1)))'
)


def _write_cp_package(directory, pkg_name, tag, extra_param=None, *, seated=False):
    directory.mkdir(parents=True, exist_ok=True)
    extra_sig = f",\n    {extra_param}" if extra_param else ""
    extra_use = f"\n    let _ = {extra_param.split(':')[0]}" if extra_param else ""
    if seated:
        (directory / "hirsel.hcfg").write_text(
            f'pkg_v1.Package(\n'
            f'    name: {json.dumps(pkg_name)},\n'
            f'    version: "1.0.0",\n'
            f'    min_hirsel: "0.4.4",\n'
            f'    charge: ChargeV1,\n'
            f'    sources: [("main.hirsel", "main")],\n'
            f'    dependencies: [\n'
            f'        ("std", Toolchain(package: "std", major: 1, authority: [])),\n'
            f'        ("store", Toolchain(package: "store", major: 1, authority: [])),\n'
            f'        ("runner", Toolchain(package: "runner", major: 1, authority: [])),\n'
            f'    ],\n'
            f')\n'
        )
        (directory / "main.hirsel").write_text(
            f"""fn schema(mut _d: store.Declare) -> Result[(), store.Error] {{
    Ok(())
}}

fn read_tag(
    _tx: store.Tx,
    _h: (),
    take _arg: (),
) -> Result[runner.Answer[String], Capacity] {{
    Ok(runner.Answer(value: {json.dumps(tag)}, covers: runner.covers()))
}}

fn place(mut reg: runner.Registry[(), ()]) -> Result[(), runner.RegisterError] {{
    runner.allow_bucket_cutover(mut reg)
    runner.query(mut reg, code.describe(read_tag), runner.slots(), 65536u64, runner.DEFAULT_STEPS)
}}

fn configuration(
    n: Net,
    dir: Dir,
    c: Clock,
    r: Random,
    tasks: Tasks,
    a: Args,
    telemetry: Telemetry,
) -> Result[runner.PlaceSetup[(), (), ()], runner.MainError] {{
    let selection = runner.launch_selection(a) ?=> Usage
    let backing = runner.managed_backing(dir, runner.managed_seat_defaults())
    Ok(runner.PlaceSetup(
        startup: None,
        backing: take backing,
        sizes: store.default_settings(),
        selection: take selection,
        place: code.describe(place),
        n_place: 1048576u64,
        schema: code.describe(schema),
        session: runner.wire_defaults(65536u64, std.http_origin.native_origin()),
        max_sessions: 4u64,
        proxies: list.new(),
        publisher_bytes: Some(8388608u64),
        listen: Network(std.net.localhost(0u16)),
        net: n,
        tasks,
        clock: c,
        random: r,
        telemetry,
        stop: runner.Stop(lag_ms: 0u64, grace_ms: 2000u64),
        triggers: None,
        idle: None,
        http: None,
        members: None,
    ))
}}

pub fn main(
    n: Net,
    dir: Dir,
    c: Clock,
    r: Random,
    tasks: Tasks,
    a: Args,
    process: Process,
    errors: Stderr,
    telemetry: Telemetry,
) -> Result[(), Exit] waits {{
    let Some(
        _,
    ) = runner.launch_factory(
        c,
        code.describe(place),
        code.describe(schema),
        code.describe(serve),
    )? else {{
        return Ok(())
    }}
    runner.store_place(
        process,
        errors,
        tasks,
        scoped fn() -> Result[runner.PlaceSetup[(), (), ()], runner.MainError] {{
            configuration(n, dir, c, r, tasks, a, telemetry)
        }},
    )
}}

fn serve(
    n: Net,
    dir: Dir,
    c: Clock,
    r: Random,
    tasks: Tasks,
    a: Args,
    process: Process,
    errors: Stderr,
    telemetry: Telemetry,
) -> Result[(), Exit] waits {{
    runner.serve_main(
        process,
        errors,
        tasks,
        scoped fn(take stop: Receiver[()]) -> Result[runner.Ended, runner.MainError] waits {{
            let config = configuration(n, dir, c, r, tasks, a, telemetry)?
            let served: runner.PlaceConfig[(), (), (), ()] = runner.place_config(take config, None, None)
            Ok(
                runner.serve_installed(
                    a,
                    take served,
                    take stop,
                    result.unwrap(runner.status_root()),
                    errors,
                )
                    ?=> Start,
            )
        }},
    )
}}
"""
        )
        return
    (directory / "hirsel.hcfg").write_text(
        f'pkg_v1.Package(\n'
        f'    name: {json.dumps(pkg_name)},\n'
        f'    version: "1.0.0",\n'
        f'    min_hirsel: "0.4.4",\n'
        f'    charge: ChargeV1,\n'
        f'    sources: [("main.hirsel", "main")],\n'
        f'    dependencies: [\n'
        f'        ("std", Toolchain(package: "std", major: 1, authority: [])),\n'
        f'        ("store", Toolchain(package: "store", major: 1, authority: [])),\n'
        f'        ("runner", Toolchain(package: "runner", major: 1, authority: [])),\n'
        f'    ],\n'
        f'    build: Some(Build(root_limit: Some(268435456))),\n'
        f'    place: Some(Place(n_place: Some(1048576))),\n'
        f'    program: Some(Program(grants: Some([Dir("."), Clock, Random, Tasks]))),\n'
        f'    deploy: Some(Deploy(places: [])),\n'
        f')\n'
    )
    (directory / "main.hirsel").write_text(
        f"""fn schema(mut _d: store.Declare) -> Result[(), store.Error] {{
    Ok(())
}}

fn read_tag(
    _tx: store.Tx,
    _h: (),
    take _arg: (),
) -> Result[runner.Answer[String], Capacity] {{
    Ok(runner.Answer(value: {json.dumps(tag)}, covers: runner.covers()))
}}

fn place(mut reg: runner.Registry[(), ()]) -> Result[(), runner.RegisterError] {{
    runner.query(mut reg, code.describe(read_tag), runner.slots(), 65536u64, runner.DEFAULT_STEPS)
}}

fn session_config() -> runner.WireConfig {{
    let mut session = runner.wire_defaults(65536u64, std.http_origin.native_origin())
    session.n_pool = 33554432u64
    take session
}}

fn place_setup(
    dir: Dir,
    clock: Clock,
    random: Random,
    tasks: Tasks,
    args: Args,
) -> Result[runner.HostedConfig[(), (), (), ()], Exit] {{
    Ok(runner.HostedConfig(
        directory: dir,
        sizes: store.default_settings(),
        selection: runner.launch_selection(args)?,
        place: code.describe(place),
        n_place: 1048576u64,
        schema: code.describe(schema),
        session: session_config(),
        max_sessions: 4u64,
        proxies: list.new(),
        publisher_bytes: Some(8388608u64),
        tasks,
        clock,
        random,
        stop: runner.Stop(lag_ms: 0u64, grace_ms: 2000u64),
        wire: None,
        grants: None,
        triggers: None,
        idle: None,
        http: None,
        members: None,
    ))
}}

pub fn main(
    dir: Dir,
    clock: Clock,
    random: Random,
    tasks: Tasks,
    args: Args{extra_sig},
) -> Result[(), Exit] waits {{
    let Some(
        _,
    ) = runner.launch_factory(
        clock,
        code.describe(place),
        code.describe(schema),
        code.describe(serve),
    )? else {{
        return Ok(())
    }}{extra_use}
    runner.store_hosted(place_setup(dir, clock, random, tasks, args)?)
}}

fn serve(
    dir: Dir,
    clock: Clock,
    random: Random,
    tasks: Tasks,
    args: Args{extra_sig},
) -> Result[(), Exit] waits {{{extra_use}
    runner.serve_hosted(args, place_setup(dir, clock, random, tasks, args)?)
}}
"""
    )


def _emit_cp_recipe(hirsel, pkg_dir, code_dir, env, *, frozen=False, seated=False, default_backend=False):
    args = [str(hirsel), "build", str(pkg_dir), "--emit", "recipe",
            "--code-store", str(code_dir)]
    if not default_backend:
        args.extend(["--backend", "cranelift"])
    if seated:
        args.extend([
            "--dir", ".",
            "--set", "build.root_limit=671088640",
            "--set", "place.n_place=1048576",
        ])
        for grant in ["Net=Listen 127.0.0.0/8 0-65535", "Clock", "Random",
                      "Telemetry", "Tasks", "Process", "Stderr"]:
            args.extend(["--grant", grant])
    if frozen:
        args.append("--frozen")
    recipe = subprocess.check_output(args, text=True, env=env, cwd=pkg_dir).strip()
    assert re.fullmatch("[0-9a-f]{64}", recipe), recipe
    return recipe


def _wait_recorded(hirsel, pin, env, op_id, output):
    """Wait until an admitted genesis/deploy on a Fleet bucket host either records and awaits
    its Store (`awaiting_store`) or finishes `installed`."""
    deadline = time.monotonic() + 300
    while (output["outcome"].get("effect") != "awaiting_store"
           and output.get("result", {}).get("phase") != "installed"):
        if (output["outcome"]["kind"] not in ("Accepted", "Observed")
                or output.get("result", {}).get("phase") == "failed"):
            raise AssertionError(f"operation did not record: {output}")
        assert time.monotonic() < deadline, f"timed out awaiting record: {output}"
        time.sleep(0.05)
        polled = subprocess.run(
            [str(hirsel), "op", "get", op_id, "--context", str(pin), "--json"],
            env=env, text=True, capture_output=True,
        )
        output = json.loads(polled.stdout)
    return output


def _submit_op(hirsel, pin, env, command, *, expect_failed=False, placed=False):
    """Submit a single-group deploy (packed or --source), approving creation/admission holds."""
    run_cmd = list(command)
    if not expect_failed and not placed and "--wait" in run_cmd:
        run_cmd.remove("--wait")
    result = subprocess.run(run_cmd, env=env, text=True, capture_output=True)
    output = json.loads(result.stdout)
    seen = set()
    while result.returncode == 75 and output["outcome"]["kind"] == "AwaitDecision":
        plan = output["result"]
        stage = plan["facts"]["stage"]
        assert stage not in seen and stage in ("creation", "admission"), plan
        seen.add(stage)
        doc = f'host_v1.Decision(plan_digest: "{plan["plan_digest"]}", verdict: Approve, entries: [])'
        op_id = output["operation"]["id"]
        wait = ["--wait"] if (expect_failed or placed or stage != "admission") else []
        result = subprocess.run(
            [str(hirsel), "op", "decide", op_id, "--context", str(pin),
             "--decision", "-", "--json", *wait],
            input=doc, env=env, text=True, capture_output=True,
        )
        output = json.loads(result.stdout)
        if not wait and result.returncode == 0:
            return _wait_recorded(hirsel, pin, env, op_id, output)
    if not expect_failed and not placed and result.returncode == 0:
        return _wait_recorded(hirsel, pin, env, output["operation"]["id"], output)
    expected = 1 if expect_failed else 0
    assert result.returncode == expected, (result.returncode, output, result.stderr)
    return output


def _approve_stack_roots(hirsel, pin, env, command, expect_failed=False):
    result = subprocess.run(command, env=env, text=True, capture_output=True)
    output = json.loads(result.stdout)
    assert result.returncode == 75, (result.returncode, output, result.stderr)
    revision = output["result"]["revision"]
    root = output["result"]["roots"][0]
    assert root["outcome"]["kind"] == "AwaitDecision", root
    plan = root["result"]
    assert plan["facts"]["stage"] == "creation", plan
    op_id = root["operation"]
    doc = f'host_v1.Decision(plan_digest: "{plan["plan_digest"]}", verdict: Approve, entries: [])'
    decided = subprocess.run(
        [str(hirsel), "op", "decide", op_id, "--context", str(pin),
         "--decision", "-", "--json", "--wait"],
        input=doc, env=env, text=True, capture_output=True,
    )
    out = json.loads(decided.stdout)
    while decided.returncode == 75 and out["outcome"]["kind"] == "AwaitDecision":
        plan = out["result"]
        stage = plan["facts"]["stage"]
        doc = f'host_v1.Decision(plan_digest: "{plan["plan_digest"]}", verdict: Approve, entries: [])'
        wait = ["--wait"] if (expect_failed or stage != "admission") else []
        decided = subprocess.run(
            [str(hirsel), "op", "decide", op_id, "--context", str(pin),
             "--decision", "-", "--json", *wait],
            input=doc, env=env, text=True, capture_output=True,
        )
        out = json.loads(decided.stdout)
        if not wait and decided.returncode == 0:
            return revision, _wait_recorded(hirsel, pin, env, op_id, out)
    if expect_failed:
        assert decided.returncode == 1, (decided.returncode, out, decided.stderr)
        return revision, out
    assert decided.returncode == 0, (decided.returncode, out, decided.stderr)
    return revision, _wait_recorded(hirsel, pin, env, op_id, out)


def law_8c_code_prefix_record(hirsel, work):
    state, control = work / "host", work / "controlling"
    state.mkdir(mode=0o700)
    control.mkdir(mode=0o700)
    (control / "identity").mkdir(mode=0o700, parents=True)
    pin = work / "context.hcfg"
    env = dict(os.environ, **scratch_xdg(work / "operator-cache", work / "operator"),
               XDG_CONFIG_HOME=str(work / "config"), TMPDIR=str(work))

    pkg_v1, code_v1 = work / "pkg-v1", work / "code-v1"
    pkg_v2, code_v2 = work / "pkg-v2", work / "code-v2"
    pkg_src, code_src = work / "pkg-src", work / "code-src"
    pkg_hub, code_hub = work / "pkg-hub", work / "code-hub"
    pkg_item, code_item = work / "pkg-item", work / "code-item"
    _write_cp_package(pkg_v1, "local/cp_app", "v1", seated=True)
    _write_cp_package(pkg_v2, "local/cp_app", "v2", seated=True)
    _write_cp_package(pkg_src, "local/cp_src", "src-v1")
    _write_cp_package(pkg_hub, "local/cp_hub", "hub-v1", extra_param="items: places.Places")
    _write_cp_package(pkg_item, "local/cp_item", "item-v1", extra_param="seed: places.Seed")

    recipe_v1 = _emit_cp_recipe(hirsel, pkg_v1, code_v1, env, seated=True)
    recipe_v2 = _emit_cp_recipe(hirsel, pkg_v2, code_v2, env, seated=True)
    recipe_src = _emit_cp_recipe(hirsel, pkg_src, code_src, env, default_backend=True)
    recipe_hub = _emit_cp_recipe(hirsel, pkg_hub, code_hub, env)
    recipe_item = _emit_cp_recipe(hirsel, pkg_item, code_item, env)

    code_stack = work / "code-stack"
    shutil.copytree(code_hub, code_stack)
    shutil.copytree(
        code_item,
        code_stack,
        dirs_exist_ok=True,
        copy_function=lambda s, d: d if os.path.exists(d) else shutil.copy2(s, d),
    )

    link_identity(control / "identity", "controller")
    assignment_key(control / "identity")
    link_identity(state / "fleet", "host")
    (control / "identity" / "bucket.key").write_bytes(KEYS["reader"])
    (control / "identity" / "bucket.key").chmod(0o600)
    seal_writer(hirsel, control, env)

    fixture = work / "objects.json"
    fixture.write_text("{}")
    control_addr, host_addr = address(), address()
    app_addr, src_addr, hub_addr = address(), address(), address()

    with ExitStack() as stack:
        objects = stack.enter_context(ObjectServer(fixture))
        objects.RequestHandlerClass = SeatHandler
        objects.conditions = []
        objects.controller_reads = []
        objects.writer_responses = []
        objects.uploads = {}
        objects.deny_code_put = False

        control_env = dict(env,
                           HIRSEL_FLEET_BUCKET_ENDPOINT=f"http://127.0.0.1:{objects.server_port}",
                           HIRSEL_FLEET_BUCKET_REGION="us-east-1",
                           HIRSEL_FLEET_BUCKET_NAME="drill",
                           HIRSEL_FLEET_BUCKET_PREFIX="fleet/",
                           HIRSEL_FLEET_BUCKET_ACCESS="reader")
        catalog = stack.enter_context(controlling_host(hirsel, control, env))
        stack.enter_context(process([hirsel, "fleet", "control", "--state", control,
                                     "--listen", control_addr], control_env, control / "fleet.sock"))
        receipt = redeem_host(hirsel, state, control, host_addr, env, bucket=True,
                              settings=("--set", "host.max_places=4", "--set", "host.idle_ms=2000"))
        launcher = [
            hirsel, "dev", "launcher", "--control", state / "launcher.sock",
            "--state", state, "--operator-listen", state / "operator.sock",
            "--set", "host.max_places=4", "--set", "host.idle_ms=2000",
            "--set", f"host.fleet.listen={host_addr}",
            "--set", "host.bucket.cred=sealed:fleet_bucket",
            "--set", "host.journal=" + LAW8C_JOURNAL_PLAN,
            "--set", "host.journal.op_ms=5000",
            "--set", "host.journal.lanes=1,1048576",
            "--set", "host.journal.janitor_share=2147483648",
        ]
        stack.enter_context(process(launcher, env, state / "operator.sock"))
        pin_host(state, pin)
        enroll_host(state, receipt)

        def status_group(name, code=0):
            p = subprocess.run([str(hirsel), "status", "--group", name, "--context", str(pin), "--json"],
                               env=env, text=True, capture_output=True)
            assert p.returncode == code, (name, p.returncode, p.stdout, p.stderr)
            return json.loads(p.stdout)["result"] if code == 0 else None

        def assert_code_missing(outcome):
            assert outcome["outcome"]["kind"] == "Failed", outcome
            assert outcome["result"]["class"] == "store", outcome
            assert "is not at the code prefix" in outcome["result"]["detail"], outcome

        # 1. Packed deploy: v1 denied -> CodeMissing, no recipe, unrecorded; lifted -> recorded + walk.
        app_spec = work / "manifest-cp-app"
        app_binding = deploy_fixture(app_spec, "cp_app", app_addr)
        objects.deny_code_put = True
        denied = _submit_op(hirsel, pin, env, [str(hirsel), "deploy", "--recipe", recipe_v1,
                            "--code-store", str(code_v1), "--context", str(pin), *app_binding,
                            "--wait", "--json"], expect_failed=True)
        assert_code_missing(denied)
        assert f"fleet/code/objects/recipe/{recipe_v1}" not in objects.objects
        status_group("cp_app", code=1)

        objects.deny_code_put = False
        objects.denied.clear()
        _submit_op(hirsel, pin, env, [str(hirsel), "deploy", "--recipe", recipe_v1,
                   "--code-store", str(code_v1), "--context", str(pin), *app_binding,
                   "--wait", "--json"])
        verify_code_closure(objects.objects, code_v1, recipe_v1)
        assert not objects.denied, objects.denied

        # Seat cp_app at Place 1 so it finishes genesis, then verify v2 upgrade over v1.
        place_host(control, catalog, "cp_app", 1)
        before_app = until("cp_app did not open its seat",
                           lambda: (s := status_group("cp_app"))["health"] == "Serving" and s)
        assert before_app["activation"] == "1" and before_app["store_id"] is not None, before_app

        # Packed upgrade v2 over v1: denied -> CodeMissing, status unchanged, no v2 recipe; lifted -> walk.
        objects.deny_code_put = True
        denied_v2 = _submit_op(hirsel, pin, env, [str(hirsel), "deploy", "--recipe", recipe_v2,
                               "--code-store", str(code_v2), "--context", str(pin), *app_binding,
                               "--wait", "--json"], expect_failed=True, placed=True)
        assert_code_missing(denied_v2)
        assert f"fleet/code/objects/recipe/{recipe_v2}" not in objects.objects
        assert status_group("cp_app")["assembly"] == before_app["assembly"]

        objects.deny_code_put = False
        objects.denied.clear()
        _submit_op(hirsel, pin, env, [str(hirsel), "deploy", "--recipe", recipe_v2,
                   "--code-store", str(code_v2), "--context", str(pin), *app_binding,
                   "--wait", "--json"], placed=True)
        after_app = status_group("cp_app")
        assert after_app["assembly"] != before_app["assembly"], (before_app, after_app)
        verify_code_closure(objects.objects, code_v2, recipe_v2)
        assert not objects.denied, objects.denied

        # 2. Source deploy (--source): denied -> CodeMissing, no recipe, unrecorded; lifted -> recorded + walk.
        src_cmd = [str(hirsel), "deploy", "--source", str(pkg_src),
                   "--context", str(pin), "--set", "deploy.trusted=true",
                   "--set", f"deploy.listen={src_addr}", "--wait", "--json"]
        objects.deny_code_put = True
        denied_src = _submit_op(hirsel, pin, env, src_cmd, expect_failed=True)
        assert_code_missing(denied_src)
        assert f"fleet/code/objects/recipe/{recipe_src}" not in objects.objects
        status_group("cp_src", code=1)

        objects.deny_code_put = False
        objects.denied.clear()
        _submit_op(hirsel, pin, env, src_cmd)
        status_group("cp_src")
        verify_code_closure(objects.objects, code_src, recipe_src)
        assert not objects.denied, objects.denied

        # 3. Class template (Hub + fixed Class template): denied -> CodeMissing, no recipes; lifted -> walk both.
        stack_manifest = work / "cp-stack.hcfg"
        stack_manifest.write_text(f"""pkg_v1.Stack(
    members: [
        ("cp_hub", StackMember(
            role: Root,
            recipe: Some("{recipe_hub}"),
            trusted: Some(true),
            package: Package(
                name: "local/cp_hub",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [
                    ("std", Toolchain(package: "std", major: 1, authority: [])),
                    ("store", Toolchain(package: "store", major: 1, authority: [])),
                    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                ],
                program: Some(Program(grants: Some([Dir("."), Clock, Random, Tasks]))),
                deploy: Some(Deploy(
                    places: [Class(
                        param: "items",
                        template: Some("cp_item"),
                        children: 2,
                        memory_bytes: Some(268435456),
                        retire: Keep,
                    )],
                    trusted: Some(true),
                )),
            ),
        )),
        ("cp_item", StackMember(
            role: Template,
            recipe: Some("{recipe_item}"),
            package: Package(
                name: "local/cp_item",
                version: "1.0.0",
                min_hirsel: "0.4.4",
                charge: ChargeV1,
                sources: [("main.hirsel", "main")],
                dependencies: [
                    ("std", Toolchain(package: "std", major: 1, authority: [])),
                    ("store", Toolchain(package: "store", major: 1, authority: [])),
                    ("runner", Toolchain(package: "runner", major: 1, authority: [])),
                ],
                program: Some(Program(grants: Some([Dir("."), Clock, Random, Tasks]))),
                deploy: Some(Deploy(places: [])),
            ),
        )),
    ],
)
""")
        stack_cmd = [str(hirsel), "deploy", str(stack_manifest), "--code-store", str(code_stack),
                     "--context", str(pin), "--set", f"deploy.listen.cp_hub={hub_addr}",
                     "--approve", "held", "--wait", "--json"]
        objects.deny_code_put = True
        denied_rev, denied_hub = _approve_stack_roots(hirsel, pin, env, stack_cmd, expect_failed=True)
        assert_code_missing(denied_hub)
        assert f"fleet/code/objects/recipe/{recipe_item}" not in objects.objects
        assert f"fleet/code/objects/recipe/{recipe_hub}" not in objects.objects
        status_group("cp_hub", code=1)

        objects.deny_code_put = False
        objects.denied.clear()
        _approve_stack_roots(
            hirsel, pin, env,
            [*stack_cmd, "--set", f"deploy.stack.previous={denied_rev}"],
            expect_failed=False,
        )
        status_group("cp_hub")
        verify_code_closure(objects.objects, code_item, recipe_item)
        verify_code_closure(objects.objects, code_hub, recipe_hub)
        assert not objects.denied, objects.denied
        print("release_is_recorded_only_over_a_complete_closure")


if __name__ == "__main__":
    hirsel = (Path(sys.argv[1]) if len(sys.argv) > 1
              else Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="fleet-code-prefix-",
                                     dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as temp:
        law_8c_code_prefix_record(hirsel, Path(temp))
