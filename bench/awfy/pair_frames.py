"""The Frames arm of the nightly i9 pair: the Rust client's frame workload against a release Runner Place."""

from contextlib import nullcontext
import json
import os
from pathlib import Path
import re
import select
import shutil
import subprocess

import build


RATES = (60, 120, 240)
SECONDS = 20
STATS = ("p50", "p99", "max", "over_budget")
ROWS = tuple(f"frames/{hz}hz/{stat}" for hz in RATES for stat in STATS)
PLACEMENT = "place-on-second-reserved-core"
REPORT = re.compile(r"frames hz=(\d+) frames=(\d+) calls_settled=(\d+) pages=\d+ frame_work_ns "
                    r"p50=(\d+) p99=(\d+) max=(\d+) budget_ns=(\d+) over_budget=(\d+)")
PORT_SECONDS = 10
STOP_SECONDS = 10
CLIENT_GRACE_SECONDS = 30


class PlaceFailure(ValueError):
    """The Place did not start, or did not exit 0: every row of the arm is invalid."""


def report(stdout, hz, seconds):
    """The one valid report of rate `hz` in the client's output, as {stat: value}, or ValueError."""
    found = [match for line in stdout.splitlines() if (match := REPORT.fullmatch(line))]
    found = [match for match in found if int(match[1]) == hz]
    if len(found) != 1:
        raise ValueError(f"{hz} Hz: expected one frame report, found {len(found)}")
    _, frames, settled, p50, p99, maximum, budget, over = map(int, found[0].groups())
    # The driver's period is 1e9 // hz ns and it counts frames that took longer, so both checks are exact.
    if (frames != hz * seconds or settled != frames or budget != 1_000_000_000 // hz
            or not 0 < p50 <= p99 <= maximum or over > frames or (over == 0) != (maximum <= budget)):
        raise ValueError(f"{hz} Hz: invalid frame workload report: {found[0][0]}")
    return {"p50": p50, "p99": p99, "max": maximum, "over_budget": over}


def _port(place):
    ready, _, _ = select.select([place.stdout], [], [], PORT_SECONDS)
    if not ready:
        raise PlaceFailure(f"the Place printed no port within {PORT_SECONDS} s")
    line = place.stdout.readline()
    try:
        return int(line)
    except ValueError:
        raise PlaceFailure(f"the Place printed {line[:80]!r} instead of its port") from None


def session(kit, work, output, rates, seconds, *, env=None, place_cpu=None, activity=None):
    """Runs the kit's Place in a fresh `work` and the client once per rate, raw output in `output`.

    Returns {hz: ("ok", report) | (outcome, reason)}. Raises PlaceFailure when the Place fails."""
    frames = kit / "frames"
    work.mkdir(parents=True)
    output.mkdir(parents=True, exist_ok=True)
    # Nothing runs with a working directory inside the kit: the kit tree is verified before every window.
    if (frames / "runtime").is_dir():
        shutil.copytree(frames / "runtime", work, dirs_exist_ok=True)
    pin = None if place_cpu is None else (lambda: os.sched_setaffinity(0, {place_cpu}))
    results = {}
    with (output / "place.stderr").open("wb") as stderr:
        try:
            place = subprocess.Popen([frames / "place"], cwd=work, env=env, stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=stderr, text=True, preexec_fn=pin)
        except OSError as error:
            raise PlaceFailure(f"the Place did not start: {error}") from None
        try:
            url = f"ws://127.0.0.1:{_port(place)}/hirsel"
            for hz in rates:
                with (output / f"{hz}hz.stdout").open("wb") as out, (output / f"{hz}hz.stderr").open("wb") as err:
                    try:
                        with activity(hz) if activity else nullcontext():
                            client = subprocess.run([frames / "corpus", "--frames", str(hz), str(seconds), url],
                                                    cwd=work, env=env, stdout=out, stderr=err,
                                                    timeout=seconds + CLIENT_GRACE_SECONDS)
                    except subprocess.TimeoutExpired:
                        results[hz] = ("timeout", f"{hz} Hz: client exceeded {seconds + CLIENT_GRACE_SECONDS} s")
                        continue
                if client.returncode:
                    results[hz] = ("invalid-oracle", f"{hz} Hz: client exited with {client.returncode}")
                    continue
                try:
                    results[hz] = ("ok", report((output / f"{hz}hz.stdout").read_text(errors="replace"), hz, seconds))
                except ValueError as error:
                    results[hz] = ("invalid-oracle", str(error))
        finally:
            place.stdin.close()
            try:
                status = place.wait(STOP_SECONDS)
            except subprocess.TimeoutExpired:
                place.kill()
                place.wait()
                status = None
    if status != 0:
        raise PlaceFailure(f"the Place exited with {status}" if status is not None
                           else f"the Place did not stop within {STOP_SECONDS} s")
    return results


def closure(kit, scratch):
    """Runs the workload as `observe` does, once at 60 Hz for one second, unpinned; raises unless valid."""
    results = session(kit, scratch / "work", scratch, (60,), 1)
    outcome, value = results[60]
    if outcome != "ok":
        raise ValueError(f"Frames closure check failed: {value}")
    return value


def prepare(source, artifacts, rustc, kit):
    """Builds the Frames kit: the release Place and plain client, no toolchain, and its `kit.json`."""
    import client_corpus
    import receipt

    release = receipt.release_tools(artifacts)
    kit.mkdir()
    facts = client_corpus.frames_kit(source, Path(artifacts["compiler"]), Path(artifacts["runtime"]), rustc,
                                     kit / "frames")
    files = {path.relative_to(kit).as_posix(): build.sha256(path)
             for path in sorted((kit / "frames").rglob("*")) if path.is_file()}
    identity = {"mode": "release",
                "place": facts["place"] | {"image_sha256": files["frames/place"]},
                "client": facts["client"] | {"image_sha256": files["frames/corpus"],
                                             "rustc_sha256": build.sha256(rustc)}}
    (kit / "kit.json").write_text(json.dumps({"suite": "frames", "peers": {}, "release": release, "files": files,
                                              "identities": {"frames": identity}},
                                             sort_keys=True, allow_nan=False) + "\n")
