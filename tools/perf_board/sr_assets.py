"""Prepare and bind the concrete Store and Checkbox inputs to a scheduled kit."""

import json
import os
from pathlib import Path

from perf_sr import PROFILES


def booked_assets(request):
    target = request["sr_kit"]
    root, = request["artifacts"][target]["paths"]
    payload = json.loads((Path(root) / "sr-inputs.json").read_text())
    sha = request["sha"]
    pins = payload["pins"]
    options = {}
    measurements = []

    def reference(name):
        return {"target": target, "path": f"{root}/{name}"}

    if request["ticket"]["suite"] == "store":
        storage = request["sr_storage"]
        directory = Path(os.environ["HIRSEL_BOAT_DISK_TMPDIR"]) if storage == "disk" else Path("/dev/shm")
        grant = directory / f"hirsel-perf-{request['id']}"
        grant.mkdir()
        for row_id in request["sr_rows"]:
            profile = row_id.split("/")[2]
            assets = {"commit": sha, "grant": str(grant), "profile": profile, "backend": PROFILES[profile],
                      "runtime_archive_profile": "shipping-release-fat-lto",
                      "pins": {"engine": sha, "image": pins[profile], "runtime": pins["runtime"],
                               "toolchain": pins["toolchain"]},
                      "files": {"image": reference(payload["images"][profile])}}
            measurements.append({"row": row_id, "engine": "hirsel", "assets": assets})
    else:
        options["checkbox_protocol"] = {name: pins[name] for name in ("client", "sdk")}
        for index, row_id in enumerate(request["sr_rows"]):
            order = ("hirsel", "rust") if index % 2 == 0 else ("rust", "hirsel")
            for engine in order:
                assets = {"commit": sha, "pins": {"engine": sha if engine == "hirsel" else pins[engine],
                         "image": pins[engine], **options["checkbox_protocol"]},
                          "files": {"image": reference(payload["images"][engine]),
                                    **{name: reference(payload[name]) for name in ("loader", "wants")}}}
                measurements.append({"row": row_id, "engine": engine, "assets": assets})
    return options | {"measurements": measurements}
