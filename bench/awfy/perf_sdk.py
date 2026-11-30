"""Cold and checksum-changing edit builds of a packed TypeScript SDK consumer."""
from hashlib import sha256
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

from bench_cpus import sibling_cpus, smt_activity
import build
from measure import sample
from perf_compile import verify_output
from perf_language import RUNTIME, evidence, runtime_metrics
from perf_producer import metric, row, utc
import sdk_package

ROOT = build.ROOT
FIXTURE = ROOT / "sdk/client/tests/packed_consumer.hirsel"
COLD = 9007199254740993
EDIT = COLD + 1
CALL = "await api.call.packed_consumer.packed_reply(undefined)"


def catalog():
    metrics = RUNTIME | {"compiled_parts": metric("parts", integer=True),
                         "relinks": metric("links", integer=True)}
    return {f"compile/sdk/packed/{mode}": row(("hirsel",), metrics,
            ["release Place build with shipped std", "fresh SDK emission", "strict NodeNext JS emission",
             "locked packed client", mode, checksum, "verify consumer reply and native SDK identity"])
            for mode, checksum in (("cold", COLD), ("edit", EDIT))}


def replace_once(path, old, new):
    source = path.read_text()
    if source.count(old) != 1:
        raise ValueError(f"packed SDK fixture drifted at {path.name}: {old!r}")
    path.write_text(source.replace(old, new))


def stage(out, node_dist, archives, tool_lock):
    sdk = out / "sdk"
    node_dist = node_dist.resolve()
    archives = [path.resolve() for path in archives]
    sdk.mkdir()
    node = node_dist / "bin/node"
    for key, path in zip(("sdk_node", "sdk_typescript", "sdk_node_types", "sdk_undici_types"),
                         (node, *archives), strict=True):
        if build.sha256(path) != tool_lock[key]:
            raise ValueError(f"{key} differs from the approved SDK tool lock")
    if subprocess.check_output([node, "--version"]).strip() != b"v22.21.1":
        raise ValueError("packed SDK compiler recipe requires Node v22.21.1")
    consumer = sdk / "consumer"
    consumer.mkdir()
    (consumer / "package.json").write_text('{"private":true,"type":"module"}\n')
    env = build.capped_env(sdk)
    with tempfile.TemporaryDirectory(dir=sdk) as prep:
        sdk_package.install_client(ROOT, node, archives, Path(prep), consumer, env=env)
    shutil.copy2(node, sdk / "node")
    for name in ("packed_consumer.ts", "subscription-cache.ts"):
        shutil.copyfile(FIXTURE.with_name(name), consumer / name)
    replace_once(consumer / "packed_consumer.ts", f"assert.deepEqual({CALL}, expected);",
                 f"""const reply = {CALL};
  assert.deepEqual(reply, expected);
  if (reply.tag !== 'Returned' || reply.value.tag !== 'Value') throw new Error('missing checksum');
  console.log('CHECKSUM ' + reply.value.values[1].toString());""")
    _, libraries = sdk_package.stage_place(ROOT, sdk, FIXTURE)
    for name in ("core", "std"):
        path = libraries / name
        source = path.resolve(strict=True)
        path.unlink()
        shutil.copytree(source, path)
    return sdk


def qualify(mode, counters, work, emitted, expected, result):
    if not (work["rebuilt"] and type(work["compiled_parts"]) is int and work["compiled_parts"] > 0
            and work["release_std_lowered"] == 0):
        raise ValueError("packed SDK needs a fresh link, nonzero compiled parts and shipped std")
    if not emitted or emitted != expected:
        raise ValueError("emitted SDK identity differs from the freshly built Place")
    checksum = EDIT if mode == "edit" else COLD
    tags = [line for line in result["stdout"].splitlines() if line.startswith("CHECKSUM ")]
    if result["returncode"] != 0 or tags != [f"CHECKSUM {checksum}"]:
        raise ValueError(f"packed SDK consumer checksum differs from {checksum}")
    return runtime_metrics(counters | {"verified": True}) | {
        "compiled_parts": work["compiled_parts"], "relinks": 1}


def measure_phase(mode, sdk, kit, clang, raw):
    consumer = sdk / "consumer"
    libraries = sdk / "lib"
    compiler = kit / "compile/pinned-compiler"
    image = sdk / "fixture"
    source = consumer / "packed_consumer.ts"
    generated = consumer / "generated"
    output = consumer / f"compiled-{mode}"
    target = raw / f"sdk-{mode}"
    build_report = raw / f"sdk-{mode}-native.json"
    env = build.capped_env(sdk) | {"LD_LIBRARY_PATH": str(kit / "engine"), "NODE_OPTIONS": "", "NODE_PATH": ""}
    node = [sdk / "node", "--permission", f"--allow-fs-read={consumer}"]
    commands = [
        [compiler, "build", libraries / "programs/client", "--libraries", libraries,
         "--core-product", kit / "compile/packages", "--runtime", kit / "compile/pinned-runtime.a",
         "--backend", "llvm", "--release", "--cc", clang, "--json",
         "--entry", "local/sdk_test@1/packed_consumer/main", "--grant", "Stdout", "--grant", "Clock",
         "--grant", "Random", "--grant", "Tasks", "--store", sdk / "store", "-o", image],
        [compiler, "sdk", "ts", image, "--output", generated],
        [*node, f"--allow-fs-write={consumer}", consumer / "node_modules/typescript/bin/tsc",
         "--noEmitOnError", "--strict", "--module", "NodeNext", "--target", "ES2022",
         "--rewriteRelativeImportExtensions", "--outDir", output, source],
    ]
    image.unlink(missing_ok=True)
    for name in ("generated", "client"):
        path = consumer / name
        if path.exists():
            shutil.rmtree(path)
    script = (shlex.join(map(str, commands[0])) + " > " + shlex.quote(str(build_report))
              + "".join(" && " + shlex.join(map(str, command)) for command in commands[1:]))
    start = utc()
    with smt_activity(sibling_cpus(os.sched_getaffinity(0)), f"compile/sdk/{mode}") as busy:
        counters = sample(["sh", "-ec", script], target, cwd=consumer, env=env, cycles=True, pmu_times=True)
    end = utc()
    if counters["status"] != "ok":
        raise ValueError(counters["status"])
    work = build.hirsel_build_evidence(build_report, False, None, image, consumer)
    sdk_package.verify_client(consumer)
    emitted = (generated / "manifest.json").read_bytes()
    cap = ROOT / "tools/capped"
    expected = subprocess.check_output([cap, compiler, "sdk", "json", image], cwd=consumer, env=env)
    for name in ("generated", "client"):
        shutil.copytree(consumer / name, output / name)
    (output / "payload.bin").write_bytes(subprocess.check_output([cap, image], cwd=consumer, env=env))
    result = verify_output([*node, output / "packed_consumer.js"], output, env)
    sdk_sha = sha256(emitted).hexdigest()
    (target / "manifest.json").write_bytes(emitted)
    (target / "described.json").write_bytes(expected)
    evidence(target / "qualification.json", dict(
        commands=commands, sample=counters, work=work, sdk=sdk_sha, native_description=sha256(expected).hexdigest(),
        result=result, relink_count=int(work["rebuilt"]),
        product_cache="empty application store, shipped std" if mode == "cold" else "qualified cold application store",
        smt_busy_percent=busy))
    return start, end, qualify(mode, counters, work, emitted, expected, result), sdk_sha


def sdk_suite(producer, kit, raw, provenance, clang):
    sdk = kit / "sdk"
    if (sdk / "store").exists():
        raise ValueError("packed SDK cold acquisition requires an empty application store")
    pins = provenance("hirsel") | {"node": build.sha256(sdk / "node"),
                                 "typescript": build.sha256(sdk / "consumer/node_modules/typescript/lib/tsc.js")}
    for mode in ("cold", "edit"):
        start = utc()
        try:
            if mode == "edit":
                replace_once(sdk / "lib/programs/client/main.hirsel", f"Some(None), {COLD}u64",
                             f"Some(None), {EDIT}u64")
                replace_once(sdk / "consumer/packed_consumer.ts", f"}}, {COLD}n]}},",
                             f"}}, {EDIT}n]}},")
            start, end, values, sdk_sha = measure_phase(mode, sdk, kit, clang, raw)
        except (OSError, ValueError, RuntimeError, KeyError, subprocess.SubprocessError) as error:
            refusal = raw / f"sdk-{mode}-refusal.txt"
            refusal.write_text(str(error) + "\n")
            producer.sample(f"compile/sdk/packed/{mode}", "hirsel", pins, start, utc(),
                            f"raw/{refusal.name}", reason=str(error))
            break
        producer.sample(f"compile/sdk/packed/{mode}", "hirsel", pins | {"sdk": sdk_sha}, start, end,
                        f"raw/sdk-{mode}/qualification.json", values)
