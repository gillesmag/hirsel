#!/usr/bin/env python3
"""Generate the references from the operator settings declarations."""
import argparse
import json
import os
import re
from pathlib import Path
import subprocess
import tempfile

from store_tests import ROOT, inputs


PROBE = """pub fn main(out: Stdout) -> Result[(), Exit] waits {
    stdout.write(out, runner.operator.reference()) ?=> |_| Exit(status: 1u8)
    Ok(())
}
"""


def generate(compiler, runtime):
    with tempfile.TemporaryDirectory(prefix="hirsel-settings-reference-") as directory:
        work = Path(directory)
        source = work / "probe.hirsel"
        source.write_text(PROBE)
        manifest = inputs(ROOT, package="runner")
        manifest["packages"].append({
            "package": {"name": "settings_reference", "version": "1"},
            "dependencies": [{"name": name, "version": "1"} for name in ("core", "std", "runner")],
            "sources": [{"file": str(source), "modules": ["probe"], "signatures": False}],
        })
        path = work / "inputs.json"
        path.write_text(json.dumps(manifest))
        command = [
            compiler, "run", "--source-core", "--source-std", "--inputs", path,
            "--entry", "settings_reference@1/probe/main", "--grant", "Stdout",
            "--store", work / "store", "-o", work / "probe",
        ]
        if runtime:
            command.extend(["--runtime", runtime])
        return subprocess.check_output(command, cwd=work)


def store_reference():
    source = (ROOT / "core/programs/store/store-settings.hirsel").read_text()
    constants = dict(re.findall(r"^const (\w+): \w+ = (\d+)$", source, re.M))
    sections = []

    def fields(record_name, prefix, boundary="at open", required=False, declarations=source):
        record = declarations.split(f"pub type {record_name}: cross {{", 1)[1].split("}", 1)[0]
        description = []
        for line in record.splitlines():
            line = line.strip()
            if line.startswith("/// "):
                description.append(line[4:])
            elif line:
                pattern = r"(\w+): (\w+)," if required else r"(\w+): Option\[(\w+)\],"
                field = re.fullmatch(pattern, line)
                if not field:
                    raise ValueError(f"invalid Store setting declaration at {line}")
                name, value_type = field.groups()
                key = f"{prefix}.{name}"
                if not description and f"pub type {value_type}: cross {{" in declarations:
                    fields(value_type, key, declarations=declarations)
                    continue
                if not description:
                    raise ValueError(f"missing Store setting documentation at {line}")
                prose = re.sub(r"\b[A-Z][A-Z_]+\b", lambda m: constants.get(m[0], m[0]),
                               " ".join(description))
                anchor = key.replace("_", "-").replace(".", "-")
                sections.append(f'\n<a id="{anchor}"></a>\n\n'
                                f'## `{key}`\n\nStore binds this `{value_type}` '
                                f'{boundary}. {prose}\n')
                description.clear()

    fields("Settings", "store")
    fields("PreviewSettings", "preview", "at admission or extension", required=True)
    fields("ArchiveExpirySettings", "archive", "when planning expiry", required=True)
    stream = (ROOT / "core/programs/store/store-stream-slot.hirsel").read_text()
    service_open = "when opening a Bucket or sim journal service"
    fields("Batching", "host.journal.batching", service_open, declarations=stream)
    fields("StreamSettings", "host.stream", service_open, declarations=stream)
    return "".join(sections).encode()


def local_reference():
    source = (ROOT / "core/programs/platform/local.hirsel").read_text()
    record = source.split("pub type Settings: send {", 1)[1].split("}", 1)[0]
    rows = []
    description = []
    for line in map(str.strip, record.splitlines()):
        if line.startswith("/// "):
            description.append(line[4:])
        elif line == "host: platform.Settings," or not line:
            continue
        else:
            field = re.fullmatch(r"(\w+): Option\[(\w+)\],", line)
            if not field or not description:
                raise ValueError(f"undocumented Platform setting at {line}")
            name, kind = field.groups()
            key = f"host.{name}"
            anchor = key.replace("_", "-").replace(".", "-")
            rows.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                        f'Platform binds this `{kind}` when opening an in-process host. '
                        f'{" ".join(description)} Omission refuses with `{key}`.\n')
            description.clear()
    return "".join(rows).encode()


def optional_reference(path, record_name, prefix, owner, boundary="at open"):
    source = (ROOT / path).read_text()
    record = source.split(f"pub type {record_name} {{", 1)[1].split("}", 1)[0]
    sections = []
    description = []
    for line in map(str.strip, record.splitlines()):
        if line.startswith("/// "):
            description.append(line[4:])
        elif line:
            field = re.fullmatch(r"(\w+): Option\[(\w+)\],", line)
            if not field or not description:
                raise ValueError(f"undocumented setting at {path}: {line}")
            name, kind = field.groups()
            key = f"{prefix}.{name}"
            anchor = key.replace("_", "-").replace(".", "-")
            sections.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                            f'{owner} binds this `{kind}` {boundary}. {" ".join(description)}\n')
            description.clear()
    return "".join(sections).encode()


def place_references():
    rtp = "core/programs/rtp/profile.hirsel"
    return b"".join(optional_reference(*declaration) for declaration in (
        ("core/programs/webtransport/endpoint.hirsel", "Settings", "place.webtransport",
         "WebTransport", "at endpoint creation"),
        ("core/programs/sframe/settings.hirsel", "Settings", "place.sframe", "SFrame"),
        ("core/programs/webrtc_sfu/signal_timing.hirsel", "TimingSettings", "place.sfu", "The SFU"),
        ("core/programs/moq/settings.hirsel", "DuplicateSettings", "place.moq", "MoQ"),
        (rtp, "Pacing", "place.rtp.pacer", "The pacer"),
        (rtp, "Red", "place.rtp.red", "RED"),
        (rtp, "Fec", "place.rtp.fec", "FEC"),
        ("core/programs/webrtc_sfu/cascade/settings.hirsel", "PathSettings",
         "place.cascade", "The standalone cascade link"),
    ))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, default=os.environ.get("HIRSEL_CORE_RT_ARCHIVE"))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    runtime = args.runtime.resolve() if args.runtime else None
    documents = (
        (ROOT / "docs/operator-settings.md",
         generate(compiler, runtime) + store_reference() + local_reference() + place_references()),
        (ROOT / "docs/launch-settings.md",
         subprocess.check_output([compiler, "settings", "describe", "launch"])),
    )
    for path, current in documents:
        if args.check:
            if not path.is_file() or path.read_bytes() != current:
                raise SystemExit(f"{path} is stale. Regenerate it with core/tools/settings_reference.py.")
        else:
            path.write_bytes(current)


if __name__ == "__main__":
    main()
