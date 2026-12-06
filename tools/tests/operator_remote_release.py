#!/usr/bin/env python3
"""Build the operator-remote ledger fixture's two releases as a Buck action.

`OUT` gets each release's code store (`code-<v>/`) and recipe (`recipes.json`), and
a compiler store (`cache/`, keyed by `state/`) holding every native object both
releases assemble from. The test starts its operator from that store, so the
launcher's assembly at `op decide` links cached objects instead of compiling.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

FIXTURE = Path(__file__).resolve().parent / "fixtures/operator-lifecycle"


def releases():
    """Release 1 is the fixture; release 2 changes one stored value."""
    v1 = (FIXTURE / "place.hirsel").read_text()
    assert v1.count("key + 100u32") == 1
    return {1: v1, 2: v1.replace("key + 100u32", "key + 200u32")}


def main(driver, out):
    out.mkdir(parents=True, exist_ok=True)
    scratch = os.environ.get("BUCK_SCRATCH_PATH") or os.environ.get("TMPDIR")
    with tempfile.TemporaryDirectory(dir=scratch) as work:
        work = Path(work).resolve()
        env = dict(os.environ, XDG_CACHE_HOME=str(out / "cache"), XDG_STATE_HOME=str(out / "state"),
                   XDG_CONFIG_HOME=str(work / "config"), TMPDIR=str(work))
        app = work / "ledger"
        app.mkdir()
        shutil.copyfile(FIXTURE / "place.hcfg", app / "hirsel.hcfg")
        texts = releases()
        (app / "main.hirsel").write_text(texts[1])
        subprocess.run([driver, "lock", app], check=True, cwd=work, env=env)
        recipes = {}
        for version, text in texts.items():
            (app / "main.hirsel").write_text(text)
            store = out / f"code-{version}"
            recipes[version] = subprocess.run(
                [driver, "build", app, "--locked", "--backend", "cranelift", "--emit", "recipe",
                 "--code-store", store], check=True, cwd=work, env=env, text=True,
                stdout=subprocess.PIPE).stdout.strip()
            # Assemble the dedicated executable once to leave its objects in the store.
            subprocess.run([driver, "build", "--recipe", recipes[version], "--code-store", store,
                            "-o", work / f"ledger-{version}"], check=True, cwd=work, env=env,
                           stdout=subprocess.DEVNULL)
        assert recipes[1] != recipes[2], recipes
    (out / "recipes.json").write_text(json.dumps(recipes))


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve() / "hirsel", Path(sys.argv[2]).resolve())
