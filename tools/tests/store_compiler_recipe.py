"""Publish a native helper and restore its actual compiler-emitted code closure through Store."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


MAIN = """\
fn worker(take f: Foreign[laws.Laws]) -> u64 {
    native.freed(f)
}

pub fn main(tasks: Tasks, f: Foreign[laws.Laws]) -> Result[(), Exit] waits {
    let h = result.unwrap(task.spawn_unit(tasks, bytes 131072, f, worker))
    assert(result.unwrap(task.join(take h)) == native.made(f))
    Ok(())
}
"""


def contract(hirsel, work):
    # Reuse the pinned native archive. Both the root and a spawned unit call it.
    package = work / "ffi"
    shutil.copytree("core/programs/ffi_laws", package)
    (package / "main.hirsel").write_text(MAIN)
    code = work / "code"
    recipe = subprocess.check_output([
        hirsel, "build", package, "--entry", "hirsel.ai/ffi_laws@1/main/main",
        "--grant", "Tasks", "--grant", "Foreign=hirsel.ai/ffi_laws@1/laws/Laws",
        "--backend", "cranelift", "--code-store", code, "--emit", "recipe",
    ], cwd=work, text=True).strip()
    raw = (code / "recipes" / recipe).read_bytes()
    # The worker identity is absent from the exports. Require it in the opacity table.
    assert b"/main/worker" in raw
    kinds = {"groups": "group", "bodies": "body", "annexes": "annex", "values": "value", "archives": "archive"}
    members = [(kinds[path.parent.name], path) for path in sorted(code.glob("*/*"))
               if path.is_file() and path.parent.name != "recipes" and not path.name.startswith(".")]
    assert {"body", "archive"} <= {kind for kind, _ in members}
    rows = ",\n".join(f'("{kind}", "{path.name}", b6_hex_bytes(b"{path.read_bytes().hex()}"))'
                      for kind, path in members)
    # Inject only fixture data into a private copy. The Store law runs with its usual package grants.
    return f"""
@test
fn compiler_recipe(c: Clock, tasks: Tasks) -> Result[(), DeployError] waits {{
    b6_check_emitted_recipe(c, tasks, "{recipe}", b6_hex_bytes(b"{raw.hex()}"), [{rows}])
}}
"""


def main():
    hirsel = Path(os.environ["HIRSEL_RUNNER_TEST_INSTALL"]).resolve() / "hirsel"
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        libraries = work / "libraries"
        shutil.copytree(os.environ["HIRSEL_LAND_TREE"], libraries)
        store = libraries / "programs/store"
        with (store / "restore_place_law_helpers.hirsel").open("a") as helper:
            helper.write(contract(hirsel, work))
        name = "store@1/store/compiler_recipe"
        run = subprocess.run([
            "timeout", "120", hirsel, "test", store, "--libraries", libraries, "--offline",
            "--backend", "cranelift", "--exact", name, "--rerun", "--json",
        ], text=True, stdout=subprocess.PIPE)
        if run.returncode:
            print(run.stdout)
            run.check_returncode()
        tests = json.loads(run.stdout)["result"]["tests"]
        bodies = [t for t in tests if not t.get("refusal")]
        assert [t["definition"] for t in bodies] == [name] and bodies[0]["source"] == "executed"
        assert all(t["passed"] for t in tests), tests
        print(f"{name} passed with {len(tests) - 1} checked refusals")


if __name__ == "__main__":
    main()
