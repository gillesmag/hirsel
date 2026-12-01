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
    "core/programs/dtls/admit.hirsel", "core/programs/dtls/endpoint.hirsel", "core/programs/dtls/records.hirsel",
    "core/programs/fleet/compute_links.hirsel", "core/programs/fleet/links.hirsel",
    "core/programs/fleet_kernel/types.hirsel", "core/programs/moq/settings.hirsel",
    "core/programs/platform/local-shards.hirsel", "core/programs/platform/local.hirsel",
    "core/programs/quic/admission.hirsel", "core/programs/quic/connection.hirsel", "core/programs/quic/mtu.hirsel",
    "core/programs/registry/policy-schema.hirsel", "core/programs/rtp/profile.hirsel",
    "core/programs/runner/runner-operate-http.hirsel", "core/programs/runner/runner-room-relay.hirsel",
    "core/programs/runner/runner-trigger-context.hirsel", "core/programs/runner/schedule.hirsel",
    "core/programs/search/search.hirsel", "core/programs/sframe/settings.hirsel", "core/programs/srtp/replay.hirsel",
    "core/programs/store/store-api-limits.hirsel", "core/programs/store/store-limits.hirsel",
    "core/programs/store/store-settings.hirsel", "core/programs/store/store-stream-slot.hirsel",
    "core/programs/store/store-types.hirsel", "core/programs/turn/client.hirsel", "core/programs/turn/relay.hirsel",
    "core/programs/webrtc_sfu/cascade/settings.hirsel", "core/programs/webrtc_sfu/peer_profile.hirsel",
    "core/programs/webrtc_sfu/peer_repair.hirsel", "core/programs/webrtc_sfu/router_profile.hirsel",
    "core/programs/webrtc_sfu/signal_funding.hirsel", "core/programs/webrtc_sfu/signal_timing.hirsel",
    "core/programs/webtransport/endpoint.hirsel", "core/std/cred.hirsel", "core/std/http_client.hirsel",
    "core/programs/store/page_layout.hirsel", "crates/hirsel-config-schema/schemas/host_v1.hirsel",
    "crates/hirsel-config-schema/schemas/product_v1.hirsel", "crates/hirsel-core-ids/src/foreign_settings.rs",
    "crates/hirsel-core-ids/src/prof_settings.rs", "crates/hirsel-core-layout/src/stack.rs",
    "crates/hirsel-core-net/src/udp/send.rs", "crates/hirsel-sdk/src/swift/EmbeddedPlace.swift",
    "sdk/client/client-api.ts",
)


def declaration(path):
    """A declaration file; only DECLARATIONS may be read, so operator_inputs() stays exact."""
    if path not in DECLARATIONS:
        raise ValueError(f"{path} is not in settings_reference.DECLARATIONS")
    return (ROOT / path).read_text()


def operator_inputs():
    """Every repository path docs/operator-settings.md is generated from, itself included."""
    probe = inputs(ROOT, package="runner")
    compiled = (Path(source["file"]).relative_to(ROOT).as_posix()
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
    fields("PreviewSettings", "preview", "at admission or extension", required=True)
    fields("ArchiveExpirySettings", "archive", "when planning expiry", required=True)
    stream = declaration("core/programs/store/store-stream-slot.hirsel")
    service_open = "when opening a Bucket or sim journal service"
    fields("Batching", "host.journal.batching", service_open, declarations=stream)
    fields("StreamSettings", "host.stream", service_open, declarations=stream)
    registry = declaration("core/programs/registry/policy-schema.hirsel")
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


def search_reference():
    source = declaration("core/programs/search/search.hirsel")
    record = source.split("pub opaque type Bm25 {", 1)[1].split("}", 1)[0]
    defaults = source.split("pub fn defaults() -> Bm25 {", 1)[1].split("}", 1)[0]
    values = dict(re.findall(r"(\w+): ([0-9.]+)", defaults))
    rows = []
    for description, name in re.findall(r"/// ([^\n]+)\n\s*(\w+): f64", record):
        rows.append(f'\n<a id="entry-search-{name}"></a>\n\n## `entry.search.{name}`\n\n'
                    f'Search binds `f64` at the entry. Default: {values[name]}. {description}\n')
    return "".join(rows).encode()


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
    rtp = "core/programs/rtp/profile.hirsel"
    return b"".join(declaration if isinstance(declaration, bytes) else record_reference(*declaration)
                    for declaration in (
        ("core/programs/runner/runner-operate-http.hirsel", "HttpAllowances", "place", "Runner", "at Place open"),
        ("core/programs/fleet_kernel/types.hirsel", "Settings", "place.move", "Fleet", "at controller open"),
        ("core/programs/runner/runner-room-relay.hirsel", "RoomRelaySettings", "place", "Runner", "at relay creation"),
        ("core/programs/platform/local-shards.hirsel", "ShardSettings", "host.shards", "Platform", "at in-process host startup"),
        setter_reference("core/programs/runner/runner-trigger-context.hirsel", "trigger_retry_delay", "u64",
                         "Runner", "at Place registration"),
        ("core/programs/runner/schedule.hirsel", "Settings", "entry.schedule", "Runner", "at schedule table declaration"),
        ("core/programs/webtransport/endpoint.hirsel", "Settings", "place.webtransport",
         "WebTransport", "at endpoint creation"),
        ("core/programs/webtransport/endpoint.hirsel", "Admission", "place.webtransport",
         "The WebTransport endpoint owner", "at endpoint creation"),
        ("core/programs/webtransport/endpoint.hirsel", "Limits", "place.webtransport",
         "WebTransport", "at endpoint creation", None, {"origin": "The WebTransport endpoint owner"}),
        ("core/programs/sframe/settings.hirsel", "Settings", "place.sframe", "SFrame"),
        ("core/programs/webrtc_sfu/signal_funding.hirsel", "FundingSettings", "place.sfu", "The SFU"),
        ("core/programs/webrtc_sfu/signal_timing.hirsel", "TimingSettings", "place.sfu", "The SFU"),
        ("core/programs/moq/settings.hirsel", "SessionSettings", "place.moq", "MoQ"),
        ("core/programs/webrtc_sfu/peer_profile.hirsel", "SessionSettings", "place.sfu",
         "The SFU"),
        ("core/programs/webrtc_sfu/peer_repair.hirsel", "RepairSettings", "place.sfu",
         "The SFU"),
        ("core/programs/webrtc_sfu/router_profile.hirsel", "RoomSettings", "place.sfu",
         "The SFU"),
        (rtp, "Estimator", "place.rtp.bwe", "The estimator"),
        (rtp, "Pacing", "place.rtp.pacer", "The pacer"),
        (rtp, "Red", "place.rtp.red", "RED"),
        (rtp, "Fec", "place.rtp.fec", "FEC"),
        ("core/programs/webrtc_sfu/cascade/settings.hirsel", "LinkSettings",
         "place.cascade", "The standalone cascade link"),
    ))


def dtls_reference():
    source = declaration("core/programs/dtls/admit.hirsel")
    width = int(re.search(r"^const COOKIE_BUCKET_NS: u64 = (\d+)$", source, re.M)[1])
    bucket = (
        '\n<a id="host-dtls-cookie-bucket-ns"></a>\n\n## `host.dtls.cookie_bucket_ns`\n\n'
        f'DTLS binds this `u64` constant at build time. Default {width:,} nanoseconds. '
        'A zero width refuses the build. Cookie minting and verification use this divisor. '
        'Place activation refuses with HandshakeDeadline if its handshake cannot fit within '
        'the guaranteed lifetime of one fewer bucket than the configured age.\n'
    )
    return (bucket.encode() + record_reference("core/programs/dtls/admit.hirsel", "HostSettings", "host.dtls",
                                                 "DTLS", "at listener creation") +
            record_reference("core/programs/dtls/endpoint.hirsel", "TransportSettings", "place.dtls.transport",
                               "DTLS", "at Place activation"))


def replay_reference():
    rows = []
    for key, relative, owner, floor, rfc in (
        ("place.dtls.replay_width", "core/programs/dtls/records.hirsel", "DTLS", 32, "RFC 6347 §4.1.2.6"),
        ("srtp.replay_width", "core/programs/srtp/replay.hirsel", "SRTP", 64, "RFC 3711 §3.3.2"),
    ):
        source = declaration(relative)
        width = int(re.search(r"^pub const REPLAY_WIDTH: u64 = (\d+)$", source, re.M)[1])
        anchor = key.replace("_", "-").replace(".", "-")
        rows.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                    f'{owner} binds this `u64` constant at build time. Default {width} receipts. '
                    f'The build refuses widths below {floor} ({rfc}) or above the '
                    '128-receipt inline representation. Authentication advances the window.\n')
    return "".join(rows).encode()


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

    sdk = declaration("sdk/client/client-api.ts")
    for desc, key, default, maximum in re.findall(
            r"  // (.+)\n  '((?:host\.sdk|client\.call)\.[^']+)': \[(\d+), ([\w.]+)\]", sdk):
        add(key, "number", default, "The TypeScript client",
            f"Accepts integers from 1 through `{maximum}`. {desc}{UNBUILT_CLIENT_NOTES.get(key, '')}")
    for key, default, maximum, desc in UNBUILT_CLIENT_SETTINGS:
        add(key, "number", default, "The TypeScript client",
            f"Accepts integers from 1 through `{maximum}`. {desc} "
            "Not built: the client refuses this key as an unknown setting.")
    return "".join(rows).encode()


# Settings docs/spec/CLIENT-SPEC.md section 6 specifies and sdk/client does not bind.
# A row moves to clientFields in sdk/client/client-api.ts with the code that reads it.
UNBUILT_CLIENT_SETTINGS = (
    ("client.queue.intents_max", 1024, "4294967295",
     "Stored transact intents one Caller can hold in one installation, counting waiting, sent and "
     "retained intents. A transact call past it is refused with CallQueueFull and stores nothing."),
    ("client.queue.bytes_max", 8388608, "Number.MAX_SAFE_INTEGER",
     "Argument bytes of the stored transact intents one Caller can hold in one installation. "
     "A transact call past it is refused with CallQueueFull and stores nothing."),
    ("client.queue.age_ms", 604800000, "Number.MAX_SAFE_INTEGER",
     "Milliseconds a stored transact intent can wait before the client sends it. The default is "
     "7 days. An intent that reaches it unsent ends with the local refusal QueueAge."),
    ("client.images.bytes_max", 67108864, "Number.MAX_SAFE_INTEGER",
     "Bytes of query image snapshots one installation stores. A write past it evicts the "
     "snapshot of the least recently published handle first, and an image larger than it is "
     "not stored."),
)
UNBUILT_CLIENT_NOTES = {
    "client.call.deadline_ms":
        " Not built: the default wait applies to compute, granted, query, room and event calls "
        "only. A transact call submitted before Ready is stored, takes no default deadline and "
        "is bounded by `client.queue.age_ms`.",
}


def network_reference():
    schema = declaration("crates/hirsel-config-schema/schemas/host_v1.hirsel")
    def fields(source, record_name):
        record = source.split(f"pub type {record_name} {{", 1)[1].split("}", 1)[0]
        return re.findall(r"/// (.+)\n\s+(\w+): Option\[(\w+)\]", record)

    send = declaration("crates/hirsel-core-net/src/udp/send.rs")
    widths = re.findall(r"^/// (host\.net\.\w+)\. (.+)\nconst \w+: (\w+)", send, re.M)
    rows = []

    def add(owner, key, kind, boundary, prose):
        anchor = key.replace("_", "-").replace(".", "-")
        rows.append(f'\n<a id="{anchor}"></a>\n\n## `{key}`\n\n'
                    f'{owner} binds this `{kind}` {boundary}. {prose}\n')

    for prose, name, kind in fields(schema, "NetSettings"):
        add("Net", f"host.net.{name}", kind, "when creating the reactor", prose)
    for prose, name, kind in fields(schema, "UdpSettings"):
        boundary = {
            "kernel_bytes": "at the first native UDP open",
            "ingress_measure": "when opening ingress rules",
        }.get(name, "when creating the reactor")
        add("The native host", f"host.udp.{name}", kind, boundary, prose)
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


def transport_references():
    quic = "core/programs/quic/connection.hirsel"
    return b"".join(record_reference(*declaration) for declaration in (
        (quic, "RetrySettings", "place.quic", "QUIC", "at endpoint creation"),
        ("core/programs/quic/admission.hirsel", "CidSettings", "place.quic", "QUIC",
         "at endpoint creation"),
        ("core/programs/quic/admission.hirsel", "FlowSettings", "place.quic", "QUIC",
         "when opening the listener or client connection"),
        (quic, "AckSettings", "place.quic", "QUIC", "at endpoint creation"),
        ("core/programs/quic/mtu.hirsel", "PathSettings", "place.quic", "QUIC",
         "at endpoint creation"),
        ("core/programs/turn/client.hirsel", "ClientSettings", "place.turn.client",
         "TURN", "at client creation", {"refresh_margin": "place.turn.refresh_margin"}),
        ("core/programs/turn/relay.hirsel", "RelaySettings", "place.turn", "TURN",
         "at relay creation"),
        ("core/programs/fleet/links.hirsel", "TransportSettings", "host.fleet.transport", "Fleet",
         "when opening host links"),
        ("core/programs/fleet/compute_links.hirsel", "ComputeTransportSettings",
         "host.compute.transport", "Compute", "when opening host links"),
    ))


def operator_reference(compiler, runtime):
    return (generate(compiler, runtime) + store_reference() + store_tool_reference() + stack_reserve_reference()
            + local_reference() + place_references() + search_reference() + dtls_reference() + replay_reference()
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
