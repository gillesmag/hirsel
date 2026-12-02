"""Compiler-only Registry rows using the shipping writer contract."""
import os
import shutil

from bench_cpus import smt_activity, sibling_cpus
import build
from measure import sample
from perf_compile import edit_checksum
from perf_language import evidence
from perf_producer import utc
import receipt

ROOT = build.ROOT
REGISTRY = "core/programs/registry"
EDIT = ("main.hirsel", 'cache_control: "no-store"', 'cache_control: "no-cache"')
JOBS = 4
LOW_MEMORY_ALLOCATOR = {"MIMALLOC_DISALLOW_ARENA_ALLOC": "1", "MIMALLOC_PURGE_DELAY": "0", "MALLOC_ARENA_MAX": "2"}


def registry_closure(source):
    """Copy roots for the Registry and its path dependencies, preserving nested members."""
    programs = (source / "core/programs").resolve()
    packages, pending = set(), [source / REGISTRY]
    while pending:
        package = pending.pop().resolve()
        if package in packages:
            continue
        packages.add(package)
        manifest = (package / "hirsel.hcfg").read_text()
        pending += [package / part.split('"')[0] for part in manifest.split('path: "')[1:]]
    return sorted(package.relative_to(programs).as_posix() for package in packages
                  if packages.isdisjoint(package.parents))


def edited_registry(out):
    scratch = out / "edit-source"
    closure = registry_closure(ROOT)
    for name in closure:
        shutil.copytree(ROOT / "core/programs" / name, scratch / "core/programs" / name,
                        ignore=shutil.ignore_patterns(".hirsel-*"))
    for name in ("core", "std"):
        (scratch / "core" / name).symlink_to(ROOT / "core" / name, target_is_directory=True)
    members = "".join(f'        "{name}",\n' for name in closure)
    (scratch / "core/programs/hirsel.hcfg").write_text(f"pkg_v1.Workspace(\n    members: [\n{members}    ],\n)\n")
    name, old, new = EDIT
    edit_checksum(scratch / REGISTRY / name, old, new)
    return scratch


def std_image(toolchain):
    """The installed toolchain's prebuilt std image (keeps release_std_lowered == 0 with --libraries)."""
    registration = receipt.read(toolchain / "hirsel-core-toolchain.json")
    product = registration.get("products", {}).get("std")
    if not product:
        raise ValueError(f"installed toolchain lacks a registered std product: {toolchain}")
    return toolchain / product


def registry_phase(out, env, toolchain, profile, mode, source, target):
    registry_env = env | LOW_MEMORY_ALLOCATOR | {"HIRSEL_DAEMON": "off"}
    image = out / "registry"
    metrics = out / f"{mode}-metrics.json"
    keys = out / "keys"
    image.unlink(missing_ok=True)
    # Match the shipping writer entry and grants with local key paths.
    # Pass --libraries <source>/core so in-tree runner@1 gets PACK-17 toolchain
    # provenance, while pinning --image to the installed prebuilt std product.
    command = [toolchain / "hirsel", "build", source / REGISTRY,
               "--libraries", source / "core", "--image", std_image(toolchain),
               *(["--release"] if profile == "release" else []),
               "--json", "--entry", "hirsel.ai/registry@1/main/static_main", "--set", "build.root_limit=4294967296",
               "--dir", out / "config", "--grant", "Compiler", "--grant", "Stderr", "--grant", "Clock",
               "--grant", "Random", "--grant", "Tasks", "--grant", "Net=Listen 127.0.0.1/32 8111-8111;Connect 0.0.0.0/0 1-65535 public;"
               "Connect ::/0 1-65535 public;Resolve *;Tls * 1-65535 System",
               "--grant", "Env=AWS_ACCESS_KEY_ID", "--grant", "Secret:bucket_secret=env:AWS_SECRET_ACCESS_KEY kdf",
               "--grant", f"Secret:release_signer=file:{keys}/log sign(ed25519)",
               "--grant", f"Secret:status_signer=file:{keys}/status sign(ed25519)",
               "--metrics", metrics, "--store", out / "work", "-o", image]
    with smt_activity(sibling_cpus(os.sched_getaffinity(0)), f"registry/{profile}/{mode}") as busy:
        result = sample(command, target, compiler_only=True, env=registry_env, cwd=out,
                        pmu_times=True, unshielded=True)
    work = build.hirsel_build_evidence(target / "stdout", False, None, image, out)
    counters = receipt.read(metrics)["counters"]
    require_registry(result, work, counters)
    evidence(target / "qualification.json", dict(argv=command, sample=result, work=work, counters=counters,
        cache="fresh product cache" if mode == "cold" else "qualified cold state",
        affinity=sorted(os.sched_getaffinity(0)), smt_busy_percent=busy))
    values = {"instructions": result["instructions"], "wall": float(result["seconds"]),
              "peak_rss": int(result["max_rss_kib"]) * 1024, "compiled_parts": work["compiled_parts"]}
    return values, image


def require_registry(result, work, counters):
    if result["status"] != "ok" or not receipt.counter_ready(result, "instructions:u"):
        raise ValueError(f"Registry did not complete the active compiler-only window: {result['status']}")
    if not work["rebuilt"] or work["release_std_lowered"] != 0:
        raise ValueError("Registry must freshly link with nonzero compiled parts and shipped std")
    if not counters or any(type(value) is not int or value < 0 for value in counters.values()):
        raise ValueError("invalid Registry work counters")


def registry_suite(producer, raw, provenance, toolchain):
    if len(os.sched_getaffinity(0)) != JOBS:
        raise ValueError("Registry compiler-only acquisition requires its four booked jobs and CPUs")
    for profile, modes in (("dev", ("cold",)), ("release", ("cold", "edit"))):
        out = raw / f"registry-{profile}"
        out.mkdir()
        for directory in ("config", "keys"):
            (out / directory).mkdir()
        env = build.capped_env(out, "2G", str(JOBS)) | {"LC_ALL": "C"}
        for mode in modes:
            target = out / mode
            start, values, issue = utc(), None, None
            pins = provenance("hirsel") | {"toolchain": build.sha256(toolchain / "hirsel")}
            try:
                source = ROOT if mode == "cold" else edited_registry(out)
                values, image = registry_phase(out, env, toolchain, profile, mode, source, target)
                pins |= {"image": build.sha256(image)}
            except (OSError, RuntimeError, ValueError, KeyError) as error:
                issue = str(error)
                target.mkdir(exist_ok=True)
                (target / "refusal.txt").write_text(issue + "\n")
            producer.sample(f"compile/registry/{profile}/{mode}", "hirsel", pins, start, utc(),
                            f"raw/{out.name}/{mode}/" + ("refusal.txt" if issue else "qualification.json"),
                            values, reason=issue)
            if issue:
                break
