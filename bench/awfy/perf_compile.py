"""Deps-built LangArena compile acquisition for the common perf feed."""
import importlib.util
import os
import shutil
import subprocess

import awfy_measure
from bench_cpus import sibling_cpus, smt_activity
import build
from comparison import SPECTRALNORM, SPECTRALNORM_CHECKSUM, spectralnorm_marker
from perf_language import COUNTERS, PINS, RUNTIME, evidence, ordered_arms, runtime_metrics
from perf_producer import metric, row, utc
import receipt

ROOT = build.ROOT
CAP = ROOT / "tools/capped"
write_json = receipt.write


def accepted(path):
    result = receipt.read(path)
    if result.get("accepted") is not True or result.get("stopped"):
        raise ValueError(f"build not accepted: {path}")


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def run(command, *, env, cwd=ROOT, **kwargs):
    return subprocess.run([CAP, *command], cwd=cwd, env=env, check=True, **kwargs)


def cargo_scope(env):
    """Pass an optional NAME=VALUE setting to Cargo inside tools/capped."""
    setting = env.get("HIRSEL_BOARD_CARGO_ENV")
    if not setting:
        return env
    name, separator, value = setting.partition("=")
    if not name or not separator:
        raise ValueError("HIRSEL_BOARD_CARGO_ENV must be NAME=VALUE")
    return env | {name: value}


def release_flags(artifacts, *, clang=None):
    return ["--backend", "llvm", "--release", "--runtime", artifacts["runtime"],
            "--cc", clang or build.llvm_path() / "bin/clang", "--json"]


def cargo(*args):
    return ["cargo", "+1.99.0", *args]


def fetch(rust, env):
    """Download the locked crates the Cargo cache lacks; the measured builds stay offline."""
    run(cargo("fetch", "--locked"), cwd=rust, env=cargo_scope(env))


def compile_profile(target):
    return ["--offline", "--locked", "--release", "--target-dir", target,
            "--config", "profile.release.incremental=true",
            "--config", "profile.release.codegen-units=1",
            "--config", "profile.release.overflow-checks=true"]


def compile_commands(out, *, clang=None):
    target = out / "target"
    executable = out / "hirsel"
    hirsel = ["./pinned-compiler", "build", *release_flags({"runtime": "./pinned-runtime.a"}, clang=clang),
              "--inputs", "inputs.json",
              "--core-product", "packages", "--store", "store", "--entry", "langarena@1/suite/main",
              "--dir", ".", "--grant", "Stdout", "--grant", "Tasks", '--set', f"build.root_limit={256 << 20}", "-o", "hirsel"]
    return (out / "rust", out / "clbg.hirsel", hirsel,
            cargo("build", "-j1", "--message-format=json", *compile_profile(target)),
            executable, target / "release/benchmarks")


def stage_arena_cargo(out):
    rust = out / "rust"
    source = ROOT / "core/langarena/rust"
    rust.mkdir()
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copyfile(source / name, rust / name)
    shutil.copytree(source / "src", rust / "src")
    return rust


def prime_cargo(operation, profile, rust, target, package, env, *, release=False, jobs=2):
    run(cargo(operation, f"-j{jobs}", *profile), cwd=rust, env=cargo_scope(env))
    run(cargo("clean", *(("--release",) if release else ()), "--target-dir", target, "-p", package),
        cwd=rust, env=cargo_scope(env))


def publish_std(out, artifacts, env):
    # The toolchain bundle prebuilds the release std, so the board's std does.
    run([artifacts["compiler"], "std-product", "--store", out / "packages",
         "--target", artifacts["target"]], env=env)


def prepare_hirsel_compile(out, artifacts, env, *, packages=None):
    suite = load("arena_suite", ROOT / "core/langarena/run.py")
    if packages is None:
        publish_std(out, artifacts, env)
    else:
        (out / "packages").symlink_to(packages, target_is_directory=True)
    helper = out / "helper.hirsel"
    shutil.copyfile(ROOT / "core/langarena/helper.hirsel", helper)
    manifest = suite.inputs(ROOT, "helper", helper)
    clbg = out / "clbg.hirsel"
    shutil.copyfile(ROOT / "core/langarena/clbg.hirsel", clbg)
    for source in manifest["packages"][-1]["sources"]:
        if source["modules"] == ["clbg"]:
            source["file"] = str(clbg)
    suite_package = manifest["packages"][-1]
    suite_package["sources"] = [entry for entry in suite_package["sources"] if len(entry["modules"]) == 1]
    source = out / "suite.hirsel"
    source.write_text(suite.suite_source())
    manifest["packages"][-1]["sources"].append({"file": str(source), "modules": ["suite"], "signatures": False})
    write_json(out / "inputs.json", manifest)
    (out / "pinned-compiler").symlink_to(artifacts["compiler"])
    (out / "pinned-runtime.a").symlink_to(artifacts["runtime"])


def edit_checksum(path, old, new):
    source = path.read_text()
    if source.count(old) != 1:
        raise ValueError(f"{path}: expected one Spectralnorm checksum expression")
    path.write_text(source.replace(old, new))


def edit_arena_hirsel(path):
    edit_checksum(path, "helper.checksum_f64(float.sqrt(vbv / vv))",
                  "Ok(int.wrapping_add(helper.checksum_f64(float.sqrt(vbv / vv))?, 1u32))")


def edit_arena_rust(rust):
    edit_checksum(rust / "src/benchmarks/spectralnorm.rs", "helper::checksum_f64(result_value)",
                  "helper::checksum_f64(result_value).wrapping_add(1)")


def verify_output(command, cwd, env):
    result = subprocess.run([CAP, *command], env=env, cwd=cwd, capture_output=True)
    return {"returncode": result.returncode, "stdout": result.stdout.decode(),
            "stderr": result.stderr.decode()}


def compile_metrics(engine, mode, sample, work, result):
    expected = SPECTRALNORM_CHECKSUM + (mode == "edit")
    if not awfy_measure.matches_output(result, spectralnorm_marker(engine, expected)):
        raise ValueError("compiled fixture failed Spectralnorm oracle")
    if engine == "hirsel":
        fresh = (type(work["compiled_parts"]) is int and work["compiled_parts"] > 0
                 and work["release_std_lowered"] == 0)
    else:
        fresh = work["rebuilt"] is True and not work["dependency_work"]
    if not fresh:
        raise ValueError("expected a fresh application build with dependencies already built")
    return runtime_metrics(sample | {"verified": True})


def catalog():
    rows = {}
    for mode in ("cold", "edit"):
        rows[f"compile/langarena/{mode}"] = row(("hirsel", "rust"), RUNTIME,
            ["deps-built", "Cargo 1.99.0 locked offline incremental release CGU=1", mode,
             SPECTRALNORM, SPECTRALNORM_CHECKSUM + (mode == "edit"), "whole compiler process"],
            pins={"rust": PINS["langarena"]})
    registry = {"instructions": COUNTERS["instructions"], "wall": metric("s", gate={"maximum": 600}),
                "peak_rss": metric("B", integer=True, gate={"maximum": 2 << 30, "percent": 5}),
                "compiled_parts": metric("parts", integer=True)}
    for profile, modes in (("dev", ("cold",)), ("release", ("cold", "edit"))):
        for mode in modes:
            rows[f"compile/registry/{profile}/{mode}"] = row(("hirsel",), registry,
                ["shipping registry writer", profile, mode, "compiler-only", "4 jobs", "no std lowered"])
    return rows


def fixture_for(directory, original):
    task, = [task for task in receipt.read(original) if task["name"] == SPECTRALNORM]
    target = directory / "fixture.json"
    write_json(target, [dict(task, iterations=1, warmup_iterations=0, checksum=SPECTRALNORM_CHECKSUM)])
    return target


def compile_suite(producer, out, fixture, raw, provenance, *, clang, libraries):
    rust, clbg, hirsel, cargo_build, exe, rust_exe = compile_commands(out, clang=clang)
    env = build.capped_env(out) | {"LD_LIBRARY_PATH": str(libraries)}
    siblings = sibling_cpus(os.sched_getaffinity(0))
    good_cold = set()
    for index, mode in enumerate(("cold", "edit")):
        config = fixture
        if mode == "edit":
            if "hirsel" in good_cold:
                edit_arena_hirsel(clbg)
            if "rust" in good_cold:
                edit_arena_rust(rust)
            config = out / "fixture-edit.json"
            tasks = receipt.read(fixture)
            tasks[0]["checksum"] = SPECTRALNORM_CHECKSUM + 1
            write_json(config, tasks)
        for engine in ordered_arms(index + 1, ("hirsel", "rust")):
            if mode == "edit" and engine not in good_cold:
                continue
            command, cwd, image = (hirsel, out, exe) if engine == "hirsel" else (cargo_build, rust, rust_exe)
            target = raw / f"compile-{mode}-{engine}"
            pins = provenance(engine)
            start, issue, values = utc(), None, None
            try:
                image.unlink(missing_ok=True)
                with smt_activity(siblings, f"compile/{mode}/{engine}") as busy:
                    sample = awfy_measure.core_measure.sample(
                        command, target, env=cargo_scope(env), cycles=True, cwd=cwd, pmu_times=True)
                end = utc()
                if sample["status"] not in ("ok", "missing-counter"):
                    raise ValueError(sample["status"])
                if engine == "hirsel":
                    accepted(target / "stdout")
                    native = build.native_provenance(command, out / "inputs.json", cwd=out)
                    report = build.write_native_report(image, (target / "stdout").read_bytes(), native,
                                                       path=target / "build.json")
                    work = build.hirsel_build_evidence(target / "stdout", False, None, image, cwd)
                    if not work["rebuilt"]:
                        raise ValueError("Hirsel did not freshly link the fixture")
                    pins |= {"image": build.sha256(image)}
                    build_identity = receipt.build_record(report)
                else:
                    work = build.cargo_build_evidence(target / "stdout", "benchmarks", False, image)
                    if image.is_file():
                        pins |= {"image": build.sha256(image)}
                    build_identity = {"lockfile": build.sha256(rust / "Cargo.lock")}
                result = verify_output([image, config.name, SPECTRALNORM], out, env)
                evidence(target / "qualification.json", dict(
                    argv=command, fixture=receipt.fixture_identity(out / "inputs.json", config),
                    cache="primed dependencies, fresh application" if mode == "cold" else "successful cold state",
                    work=work, result=result, sample=sample, smt_busy_percent=busy, build=build_identity))
                values = compile_metrics(engine, mode, sample, work, result)
                if mode == "cold":
                    good_cold.add(engine)
            except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
                end, issue = utc(), str(error)
                target.mkdir(exist_ok=True)
                (target / "refusal.txt").write_text(issue + "\n")
            producer.sample(f"compile/langarena/{mode}", engine, pins, start, end,
                            f"raw/{target.name}/" + ("refusal.txt" if issue else "qualification.json"),
                            values, reason=issue)


def prepare_fixture(out, artifacts, original, packages):
    out.mkdir()
    rust = stage_arena_cargo(out)
    env = build.capped_env(out)
    fetch(rust, env)
    # Bundle the locked sources as well as the primed artifacts. The Boat guest
    # may have no Cargo registries populated and the measured command is offline.
    config = run(cargo("vendor", "--locked", "--offline", "vendor"), cwd=rust,
                 env=cargo_scope(env), stdout=subprocess.PIPE).stdout
    (rust / ".cargo").mkdir()
    (rust / ".cargo/config.toml").write_bytes(config)
    target = out / "target"
    prime_cargo("build", compile_profile(target), rust, target, "benchmarks", env, release=True)
    prepare_hirsel_compile(out, artifacts, env, packages=packages)
    fixture_for(out, original)
