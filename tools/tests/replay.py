"""Historical query dispatch through the installed Replay CLI."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


FIXTURE = Path(__file__).parent / "fixtures/replay"
QUERY = "local/replay_fixture@1/main/get_item"


def drill(hirsel, work, source_args=(), link_args=(), recorded=True):
    app = work / "app"
    shutil.copytree(FIXTURE, app)
    backup = app / "backup"
    backup.mkdir()
    live = app / "live"
    live.mkdir()
    manifest = app / "hirsel.hcfg"
    manifest.write_text(manifest.read_text().replace("FIXTURE_ROOT", str(app)))
    cache = work / "cache"
    env = dict(os.environ, XDG_CACHE_HOME=str(cache), XDG_STATE_HOME=str(work / "state"),
               XDG_CONFIG_HOME=str(work / "config"), HIRSEL_JOBS="2")

    def run(*args, refusal=None):
        p = subprocess.run([hirsel, *args], cwd=work, env=env, text=True, capture_output=True)
        transcript = p.stdout + p.stderr
        assert "ran during replay" not in transcript, transcript
        if refusal is None:
            assert p.returncode == 0, transcript
        else:
            assert p.returncode != 0 and refusal in p.stderr and not p.stdout, transcript
        return p.stdout

    seed = json.loads(run("test", app, "--json", *source_args, *link_args))
    row, = seed["result"]["tests"]
    point = row["stdout"].strip()
    saved = {p.name: p.read_bytes() for p in backup.iterdir()}
    code = work / "code"
    release = run("build", app, "--emit", "recipe", "--code-store", code, *source_args).strip()
    candidate = ("--candidate", app, *source_args, *link_args)
    retained = ("--release", release, "--code-store", code, *link_args)

    def replay(source, at, mode, query=QUERY, arguments='"1"', refusal=None):
        return run("replay", source, "--at", at, *mode, "--", query, arguments, refusal=refusal)

    assert replay(backup, point, candidate) == '"10"\n'
    assert replay(backup, "latest", (*retained, "--entry", "query")) == '"20"\n'
    replay(backup, "version:0,9999", retained, refusal="Future")
    replay(backup, point, retained, arguments="1", refusal="ReplayArguments")
    replay(backup, point, retained, query="local/replay_fixture@1/main/missing", refusal="ReplayNoQuery")
    replay(backup, point, retained, query="local/replay_fixture@1/main/caller_query",
           refusal="ReplayCallerRequired")
    replay(backup, point, (*retained, "--entry", "absent"), refusal="ReplayNoExport")
    replay(live, point, retained, refusal="ReplayStampedBackup")
    replay("s3://bucket/replay", point, (), refusal="ReplayBucketUnsupported")
    if recorded:
        replay(backup, point, (), refusal="ReplayReleaseAbsent")
    assert {p.name: p.read_bytes() for p in backup.iterdir()} == saved
    print("Replay: historical candidate, retained recipe, typed refusals, immutable backup")


if __name__ == "__main__":
    executable = (Path(sys.argv[1]) if len(sys.argv) > 1 else
                  Path(os.environ["HIRSEL_TOOLCHAIN_BUNDLE"]) / "hirsel")
    with tempfile.TemporaryDirectory(prefix="replay-") as tmp:
        drill(executable.resolve(), Path(tmp))
