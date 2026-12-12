#!/usr/bin/env python3
"""Generate the references from the operator settings declarations.

docs/operator-settings.md comes from the runner package's `runner.operator.reference()`, run on
the source tree, and from the DECLARATIONS read here. docs/launch-settings.md is what the compiler
prints for `hirsel settings describe launch`. Name the documents to write or check; the default
is both."""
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

DECLARATIONS = (
    "core/programs/fleet/compute_links.hirsel", "core/programs/fleet/links.hirsel",
    "core/programs/platform/local-shards.hirsel", "core/programs/platform/local.hirsel",
    "core/programs/registry_policy/policy-schema.hirsel", "core/programs/runner/runner-place-http.hirsel",
    "core/programs/runner/runner-room-relay.hirsel", "core/programs/runner/runner-trigger-context.hirsel",
    "core/programs/runner/schedule.hirsel",
    "core/programs/store/store-api-limits.hirsel", "core/programs/store/store-limits.hirsel",
    "core/programs/store/store-settings.hirsel", "core/programs/store/store-stream-slot.hirsel",
    "core/programs/store/store-types.hirsel", "core/std/cred.hirsel", "core/std/http_client.hirsel",
    "core/programs/store/page_layout.hirsel", "crates/hirsel-config-schema/schemas/host_v1.hirsel",
    "crates/hirsel-config-schema/schemas/product_v1.hirsel", "crates/hirsel-core-ids/src/foreign_settings.rs",
    "crates/hirsel-core-ids/src/prof_settings.rs", "crates/hirsel-core-layout/src/stack.rs",
    "crates/hirsel-rt-reactor/src/udp/send.rs", "crates/hirsel-sdk/src/swift/EmbeddedPlace.swift",
    "crates/hirsel-sdk/client/client-api.ts", "crates/hirsel-cli-launcher/src/operator_cli/fleet_settings.rs",
)


def declaration(path):
    """A declaration file; only DECLARATIONS may be read, so operator_inputs() stays exact."""
    if path not in DECLARATIONS:
        raise ValueError(f"{path} is not in settings_reference.DECLARATIONS")
    return (ROOT / path).read_text()


def _tracked_source(file_path):
    rel = Path(file_path).relative_to(ROOT).as_posix()
    prefix = ".buck2/vendor-sources/"
    if rel.startswith(prefix):
        digest = rel[len(prefix):].split("/", 1)[0]
        return f"core/vendor/{digest[:2]}/{digest[2:]}"
    return rel


def operator_inputs():
    """Every repository path docs/operator-settings.md is generated from, itself included."""
    probe = inputs(ROOT, package="runner")
    compiled = (_tracked_source(source["file"])
                for package in probe["packages"] for source in package["sources"])
    return sorted({"core/tools/settings_reference.py", "core/tools/std_native.py", "core/tools/store_tests.py",
                   "docs/operator-settings.md", *DECLARATIONS, *compiled})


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
    source = declaration("core/programs/store/store-settings.hirsel")
    limits = declaration("core/programs/store/store-api-limits.hirsel")
    constants = dict(re.findall(r"^const (\w+): \w+ = (\d+)$", source, re.M))
    for path in ("core/programs/store/store-limits.hirsel", "core/programs/store/store-types.hirsel"):
        constants.update(re.findall(r"^pub const (\w+): u64 = (\d+)$", declaration(path), re.M))
    constants["VALUE_LIMIT"] = re.search(r"^pub const VALUE_MAX: u64 = (\d+)$",
                                         declaration("core/programs/store/page_layout.hirsel"), re.M)[1]
    constants["LIMIT_FRAME_ROOM"] = str(int(constants["FRAME_LIMIT"]) - int(constants["VALUE_LIMIT"]))
    sections = []

    def fields(record_name, prefix, boundary="at open", required=False, declarations=source, owner="Store"):
        header = re.search(rf"^pub type {record_name}: (?:[\w ]+ \+ )*cross \{{", declarations, re.M)
        record = declarations[header.end():].split("}", 1)[0]
        description = []
        for line in record.splitlines():
            line = line.strip()
            if line.startswith("/// "):
                description.append(line[4:])
            elif line:
                pattern = r"(\w+): (\w+),?" if required else r"(\w+): Option\[(\w+)\],"
                field = re.fullmatch(pattern, line)
                if not field:
                    raise ValueError(f"invalid Store setting declaration at {line}")
                name, value_type = field.groups()
                key = f"{prefix}.{name}"
                if not description and f"pub type {value_type}: cross {{" in declarations:
                    fields(value_type, key, boundary, declarations=declarations, owner=owner)
                    continue
                if not description:
                    raise ValueError(f"missing Store setting documentation at {line}")
                prose = re.sub(r"\b[A-Z][A-Z_]+\b", lambda m: constants.get(m[0], m[0]),
                               " ".join(description))
                if key == "host.registry.witness_fresh_s":
                    # The client and service share the launch declaration and its anchor.
                    description.clear()
                    continue
                anchor = key.replace("_", "-").replace(".", "-")
                sections.append(f'\n<a id="{anchor}"></a>\n\n'
                                f'## `{key}`\n\n{owner} binds this `{value_type}` '
                                f'{boundary}. {prose}\n')
                description.clear()
                if value_type == "StoreLimits":
                    fields(value_type, key, boundary, required=True, declarations=limits, owner=owner)

    fields("Settings", "store")
    stream = declaration("core/programs/store/store-stream-slot.hirsel")
    service_open = "when opening a Bucket or sim journal service"
    fields("Batching", "host.journal.batching", service_open, declarations=stream)
    fields("StreamSettings", "host.stream", service_open, declarations=stream)
    fields("StreamPool", "host.journal.pool", service_open, declarations=stream)
    registry = declaration("core/programs/registry_policy/policy-schema.hirsel")
    constants.update(re.findall(r"^pub const (\w+): u64 = (\d+)$", registry, re.M))
    fields("Registry", "host.registry", "at registry startup",
           declarations=registry, owner="Registry")
    fields("CompilerPool", "host.compiler", "when designating a compiler",
           declarations=registry, owner="The host")
    return "".join(sections).encode()


def store_tool_reference():
    schema = declaration("crates/hirsel-config-schema/schemas/product_v1.hirsel")
    record = schema.split("pub type StoreTool: codec {", 1)[1].split("}", 1)[0]
    description, field, kind, default = re.fullmatch(
        r"\s*/// ([^\n]+)\n\s*(\w+): (\w+) = (\d+),\s*", record).groups()
    key = f"build.store_tool.{field}"
    anchor = key.replace(".", "-").replace("_", "-")
    return (f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
            f'The distribution binds this `{kind}` at build time. Default {int(default):,} bytes. '
            f'{description}\n').encode()


def stack_reserve_reference():
    source = declaration("crates/hirsel-core-layout/src/stack.rs")
    shift = re.search(r"^pub const RESERVATION: u64 = (\d+) << 20;$", source, re.M)
    if not shift:
        raise ValueError("stack.rs no longer declares RESERVATION in MiB")
    key = "build.stack.reserve_bytes"
    anchor = key.replace(".", "-").replace("_", "-")
    return (f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
            f'The compiler binds this `u64` at build time. Default {int(shift[1]) << 20:,} bytes. '
            'Virtual size of each task stack above its guard page. A value that is not a whole '
            'number of target pages, or below the floor of '
            '[FAIL-17](spec/failure.md#fail-17-stack-exhaustion), refuses the build on every engine. Each mapped stack counts against `RLIMIT_AS`. '
            '[Launch settings](launch-settings.md#build-stack-reserve-bytes) has the range.\n').encode()


def local_reference():
    source = declaration("core/programs/platform/local.hirsel")
    record = source.split("pub type Settings: send {", 1)[1].split("}", 1)[0]
    rows = []
    description = []
    for line in map(str.strip, record.splitlines()):
        if line.startswith("/// "):
            description.append(line[4:])
        elif line in ("host: platform.Settings,", "shards: Option[ShardSettings],") or not line:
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


def record_reference(path, record_name, prefix, owner, boundary="at open", qualified=None, supplied=None):
    source = declaration(path)
    header = re.search(rf"^pub type {record_name}(?:: (?:shareable \+ )?send)? \{{", source, re.M)
    record = source[header.end():].split("}", 1)[0]
    sections = []
    description = []
    for line in map(str.strip, record.splitlines()):
        if line.startswith("/// "):
            description.append(line[4:])
        elif line:
            field = re.fullmatch(r"(\w+): ([\w.\[\]]+),", line)
            if not field or not description:
                raise ValueError(f"undocumented setting at {path}: {line}")
            name, kind = field.groups()
            key = (qualified or {}).get(name, f"{prefix}.{name}")
            anchor = key.replace("_", "-").replace(".", "-")
            optional = kind.startswith("Option[")
            if optional:
                kind = kind[7:-1]
            if name in (supplied or {}):
                # The owner passes this field in code; no settings document can omit it.
                binding, omission = f"{supplied[name]} supplies", ""
            else:
                binding = f"{owner} binds"
                omission = "" if optional else f" Omission refuses with `Missing(\"{key}\")`."
            sections.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                            f'{binding} this `{kind}` {boundary}. {" ".join(description)}'
                            f'{omission}\n')
            description.clear()
    return "".join(sections).encode()


def setter_reference(path, name, kind, owner, boundary):
    """A setting the owner passes to a `pub fn name(..)` setter documented with `///` lines."""
    source = declaration(path)
    comment = re.search(rf"((?:^/// .*\n)+)pub fn {name}\b", source, re.M)
    if not comment:
        raise ValueError(f"undocumented setter {name} in {path}")
    description = " ".join(line[4:] for line in comment[1].splitlines())
    anchor = name.replace("_", "-")
    return (f'\n<a id="{anchor}"></a>\n\n## `{name}`\n\n'
            f'{owner} binds this `{kind}` {boundary}. {description}\n').encode()


def place_references():
    return b"".join(declaration if isinstance(declaration, bytes) else record_reference(*declaration)
                    for declaration in (
        ("core/programs/runner/runner-place-http.hirsel", "HttpAllowances", "place", "Runner", "at Place open"),
        ("core/programs/runner/runner-room-relay.hirsel", "RoomRelaySettings", "place", "Runner", "at relay creation"),
        ("core/programs/platform/local-shards.hirsel", "ShardSettings", "host.shards", "Platform", "at in-process host startup"),
        setter_reference("core/programs/runner/runner-trigger-context.hirsel", "trigger_retry_delay", "u64",
                         "Runner", "at Place registration"),
        ("core/programs/runner/schedule.hirsel", "Settings", "entry.schedule", "Runner", "at schedule table declaration"),
    ))


def client_host_reference():
    rows = []

    def add(key, kind, default, owner, description):
        anchor = key.replace(".", "-").replace("_", "-")
        rows.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                    f'{owner} binds this `{kind}` at startup. Default: {default}. {description}\n')

    foreign = "\n".join(map(declaration, ("crates/hirsel-core-ids/src/foreign_settings.rs",
                                          "crates/hirsel-core-ids/src/prof_settings.rs")))
    for desc, key, default in re.findall(
            r'/// (.+)\npub const \w+: Field = Field \{\s*key: "([^"]+)",\s*default: (\d+),',
            foreign):
        add(key, "u64", default, "The native host", desc)

    embed = declaration("crates/hirsel-sdk/src/swift/EmbeddedPlace.swift")
    for desc, name, kind, default in re.findall(
            r'    /// (.+)\n    public var (\w+): (\w+) = ([0-9_]+)', embed):
        add(f"host.embed.{name}", kind, int(default.replace("_", "")), "The Swift runtime", desc)

    sdk = declaration("crates/hirsel-sdk/client/client-api.ts")
    for desc, key, default, maximum in re.findall(
            r"  // (.+)\n  '((?:host\.sdk|client\.call|client\.queue|client\.images)\.[^']+)': \[(\d+), ([\w.]+)\]", sdk):
        add(key, "number", default, "The TypeScript client",
            f"Accepts integers from 1 through `{maximum}`. {desc}")
    return "".join(rows).encode()


def network_reference():
    schema = declaration("crates/hirsel-config-schema/schemas/host_v1.hirsel")
    def fields(source, record_name):
        record = source.split(f"pub type {record_name} {{", 1)[1].split("}", 1)[0]
        return re.findall(r"/// (.+)\n\s+(\w+): Option\[(\w+)\]", record)

    send = declaration("crates/hirsel-rt-reactor/src/udp/send.rs")
    widths = re.findall(r"^/// (host\.net\.\w+)\. (.+)\nconst \w+: (\w+)", send, re.M)
    rows = []

    def add(owner, key, kind, boundary, prose):
        anchor = key.replace("_", "-").replace(".", "-")
        rows.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                    f'{owner} binds this `{kind}` {boundary}. {prose}\n')

    for prose, name, kind in fields(schema, "NetSettings"):
        boundary = {
            "hw_timestamps": "at the first stamped net open",
            "tx_stamp_queue": "at the first SharedReceive open",
        }.get(name, "when creating the reactor")
        add("Net", f"host.net.{name}", kind, boundary, prose)
    for prose, name, kind in fields(schema, "UdpSettings"):
        boundary = {
            "kernel_bytes": "at the first native UDP open",
            "ingress_measure": "when opening ingress rules",
        }.get(name, "when creating the reactor")
        add("The native host", f"host.udp.{name}", kind, boundary, prose)
    for prose, name, kind in fields(schema, "TcpSettings"):
        boundary = {
            "kernel_bytes": "at the first native TCP open",
        }.get(name, "when creating the reactor")
        add("The native host", f"host.tcp.{name}", kind, boundary, prose)
    for key, prose, kind in widths:
        add("Net", key, kind, "when building the native artifact", prose)
    for prose, name, kind in fields(schema, "TlsSettings"):
        add("The native host", f"host.tls.{name}", kind, "at the run's first TLS use", prose)
    for prose, name, kind in fields(schema, "ImdsSettings"):
        add("The host", f"host.credentials.{name}", kind, "at startup", prose)
    credentials = declaration("core/std/cred.hirsel")
    for prose, name, kind in fields(credentials, "RefreshSettings"):
        add("The object client", f"host.credentials.{name}", kind, "when preparing its refresh source", prose)
    return "".join(rows).encode() + record_reference(
        "core/std/http_client.hirsel", "PoolSettings", "host.http_client", "The HTTP client",
        "when opening the pool")


def fleet_bucket_reference():
    """The `fleet.bucket.*`, `fleet.place.*`, `fleet.control.*`, `fleet.horizon.*` and `fleet.score.*` settings."""
    source = declaration("crates/hirsel-cli-launcher/src/operator_cli/fleet_settings.rs")
    rows = []
    for key, name, prose in re.findall(
            r'\(\s*"((?:fleet\.(?:bucket|place|control|horizon|score)|place\.move)\.\w+)",\s*"(\w*)",\s*"((?:[^"\\]|\\.)*)",\s*\)', source):
        owner = "The Fleet controller"
        kind, origin = ("String", f" The launcher reads it from its `{name}`.") if name else ("Secret", "")
        given = "from the bucket rights the launcher gives it"
        if key.startswith("place.move."):
            kind, given = "u64", "from the argument the launcher gives it"
        elif key == "fleet.score.window_s":
            owner, kind, given = "The platform host", "u64", "from the argument the launcher gives it"
        elif key == "fleet.bucket.recover_days" or key.startswith(("fleet.place.", "fleet.control.", "fleet.horizon.")):
            kind, given = "u32", "from the argument the launcher gives it"
        anchor = key.replace("_", "-").replace(".", "-")
        rows.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                    f'{owner} binds this `{kind}` at start, {given}. '
                    f'{prose.replace(chr(92) + chr(34), chr(34))}{origin}\n')
    if len(rows) != 17:
        raise ValueError("expected 15 Fleet settings and two move limits in fleet_settings.rs")
    return "".join(rows).encode()


def transport_references():
    links = ("core/programs/fleet/links.hirsel", "TransportSettings", "host.fleet.transport", "Fleet",
             "when opening host links")
    rest = (("core/programs/fleet/compute_links.hirsel", "ComputeTransportSettings",
             "host.compute.transport", "Compute", "when opening host links"),
            ("crates/hirsel-config-schema/schemas/host_v1.hirsel", "TelemetrySettings", "host.telemetry",
             "The launcher", "at host start"),
            ("crates/hirsel-config-schema/schemas/host_v1.hirsel", "HandoverSettings", "host.handover",
             "The launcher", "at host start"),
            ("crates/hirsel-config-schema/schemas/host_v1.hirsel", "WakeSettings", "host.wake",
             "The launcher", "at host start"))
    return (record_reference(*links) + fleet_bucket_reference()
            + b"".join(record_reference(*declaration) for declaration in rest))


def operator_reference(compiler, runtime):
    return (generate(compiler, runtime) + store_reference() + store_tool_reference() + stack_reserve_reference()
            + local_reference() + place_references()
            + client_host_reference() + network_reference() + transport_references())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("documents", nargs="*", metavar="{operator,launch}")
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, default=os.environ.get("HIRSEL_CORE_RT_ARCHIVE"))
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    selected = args.documents or ["operator", "launch"]
    if not set(selected) <= {"operator", "launch"}:
        parser.error(f"unknown documents: {' '.join(sorted(set(selected) - {'operator', 'launch'}))}")
    compiler = args.compiler.resolve()
    runtime = args.runtime.resolve() if args.runtime else None
    documents = {
        "operator": (ROOT / "docs/operator-settings.md", lambda: operator_reference(compiler, runtime)),
        "launch": (ROOT / "docs/launch-settings.md",
                   lambda: subprocess.check_output([compiler, "settings", "describe", "launch"])),
    }
    for name in selected:
        path, reference = documents[name]
        current = reference()
        if args.check:
            if not path.is_file() or path.read_bytes() != current:
                raise SystemExit(f"{path} is stale. Regenerate it with core/tools/settings_reference.py.")
        else:
            path.write_bytes(current)

if __name__ == "__main__":
    main()
