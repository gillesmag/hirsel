"""Fork a live Directory Place through its deployed Hub."""

import json
import os
from pathlib import Path
import re
import sys
import tempfile

from deploy_e2e_golden_manifest import SECRET_NAME, render_stack_manifest
from deploy_e2e_golden_path import (
    SECRET_VALUE, approve_creation, build_recipe, free_address, http_json, merge_code_stores,
    product_env, run_cli, run_json, running_launcher, until, wait_ready, ws_call, ws_query,
)


def directory_fork_law(hirsel, work):
    """Call ensure_from in the served Hub and observe two independent writable Stores."""
    state = work / "host"
    state.mkdir(mode=0o700)
    env = dict(
        os.environ,
        XDG_CONFIG_HOME=str(work / "config"),
        XDG_STATE_HOME=str(work / "operator"),
        XDG_CACHE_HOME=str(work / "operator-cache"),
    )
    specs = [
        ("hub", "local/golden_hub@1/main/main",
         ["Clock", "Random", "Tasks", "Stderr", f"Secret:api_key=sealed:{SECRET_NAME} mac"]),
        ("sidecar", "local/golden_sidecar@1/main/main", ["Clock", "Random", "Tasks"]),
        ("item", "local/golden_item@1/main/main", ["Clock", "Random", "Tasks"]),
    ]
    recipes = {}
    stores = []
    for name, entry, grants in specs:
        _, recipes[name], partial = build_recipe(hirsel, product_env(env), work, name, entry, grants)
        stores.append(partial)
    code_store = work / "code"
    merge_code_stores(code_store, stores)
    manifest = work / "stack.hcfg"
    manifest.write_text(render_stack_manifest(
        recipes["hub"], "1.0.0", recipes["sidecar"], "1.0.0", recipes["item"], "1.0.0",
        allow_fork=True,
    ))
    recovery, _ = run_cli(hirsel, env, "secret", "recovery-public", binary_stdin=os.urandom(32))
    run_cli(hirsel, env, "secret", "init", "--state", state, "--recovery-recipient", recovery.strip())
    addr = free_address()
    http = f"http://{addr}"
    with running_launcher(hirsel, state, env, work / "launcher.log"):
        run_cli(hirsel, env, "secret", "set", SECRET_NAME, binary_stdin=SECRET_VALUE)
        run_cli(hirsel, env, "host", "quota", "set", "golden", "--groups", "4", "--live", "4",
                "--fork-capture-bytes", "134217728", "--fork-reseal-bytes", "134217728",
                "--fork-job-capture-bytes", "134217728", "--fork-job-reseal-bytes", "134217728",
                "--fork-workers", "1")
        submitted = run_json(hirsel, env, "deploy", manifest, "--code-store", code_store, "--wait",
                "--approve", "held", "--json",
                "--set", f"deploy.listen.hub={addr}", "--set", f"deploy.listen.sidecar={free_address()}",
                "--set", 'deploy.arguments.sidecar=["--tag","sidecar-stack"]', expected_code=75)
        for root in submitted["result"]["roots"]:
            approve_creation(hirsel, env, root)
        wait_ready(addr)
        hub = run_json(hirsel, env, "status", "--group", "hub", "--json")["result"]
        item = next(row for row in hub["class_rollouts"] if row["param"] == "items")
        module = state / "objects/modules" / item["assembly"]

        def usage():
            return run_json(hirsel, env, "host", "quota", "get", "golden", "--json")["result"]["usage"]

        def route(action, **headers):
            return http_json(f"{http}/{action}", method="POST",
                             headers={f"X-Item-{k}": v for k, v in headers.items()})

        def service(reach):
            path = re.search(r"(/place/[^/]+)/hirsel$", reach["base"]).group(1)
            wait_ready(addr, prefix=path)
            return f"ws://{addr}{path}/hirsel", path.rsplit("/", 1)[-1]

        def write(url, value):
            assert ws_call(hirsel, env, module, url, "main/write_kv", json.dumps(["key", value])) == f"item-v1:{value}"

        def read(url):
            return ws_query(hirsel, env, module, url, "main/read_kv", "key")["value"]

        initial = route("spawn", Key="source", Seed="parent-seed")
        assert initial["status"] == "created", initial
        parent, parent_group = service(initial)
        write(parent, "before")
        before = usage()
        assert route("fork", Key="dest", Parent="source", Scope="dest") == {"status": "denied"}
        after = usage()
        for field in ("groups", "fork_workers", "fork_capture_bytes", "fork_reseal_bytes"):
            assert before[field] == after[field], (field, before, after)
        assert [row["key"] for row in http_json(f"{http}/children")] == ["source"]
        args = {"Key": "dest", "Parent": "source"}
        result = route("fork", **args)
        if result.get("status") == "busy":
            # The caller leaves after the first handoff. Only a read-only list
            # observes publication. A second ensure must recognize that birth.
            until("fork remained pending after the caller left",
                  lambda: any(row["key"] == "dest" for row in http_json(f"{http}/children")))
            result = route("fork", **args)
            assert result.get("status") == "exists", result
        else:
            assert result.get("status") == "created", result
        child, child_group = service(result)
        assert parent_group != child_group
        ids = [run_json(hirsel, env, "status", "--group", g, "--json")["result"]["store_id"]
               for g in (parent_group, child_group)]
        assert all(ids) and ids[0] != ids[1], ids
        assert read(child) == "before"
        def reclaimed():
            current = usage()
            assert int(current["groups"]) == int(before["groups"]) + 1, current
            return all(current[k] == "0" for k in ("fork_workers", "fork_capture_bytes", "fork_reseal_bytes"))
        until("founder scratch remained charged", reclaimed)
        write(parent, "parent-only")
        assert read(child) == "before"
        write(child, "child-only")
        assert read(parent) == "parent-only"
        assert route("remove", Key="source") is True
        assert route("fork", **args) == {"status": "exists", "base": result["base"]}
        assert read(child) == "child-only"
        assert [row["key"] for row in http_json(f"{http}/children")] == ["dest"]
    print("directory_fork_law: PASS", flush=True)


if __name__ == "__main__":
    hirsel = (Path(sys.argv[1]) if len(sys.argv) > 1
              else Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel").resolve()
    with tempfile.TemporaryDirectory(prefix="directory-fork-", dir=os.environ.get("HIRSEL_OPERATOR_TEST_ROOT")) as tmp:
        directory_fork_law(hirsel, Path(tmp))
