"""Rendered Buck targets for release bundles and distribution tests."""

import ast
import hashlib
import importlib.util
import json
import os
import tomllib

from cargo_units import calls, reindeer_config
from compiler_source import TOOLCHAIN_MANIFEST, hcfg, toolchain_packages


def release_product(reads):
    path = reads.root / "tools/toolchain-dist/product.hcfg"
    reads.bytes(path)
    return hcfg.product(path)


def toolchain_package(reads, package, packages):
    """The archive name of toolchain package `package` and the toolchain
    packages its manifest binds, as their action's inputs. A pinned published
    binding is no input: the compiler embeds its vendored copy."""
    path = reads.root / "core/programs" / package / "hirsel.hcfg"
    reads.bytes(path)
    manifest = hcfg.read(path, "pkg_v1.Package")
    deps = []
    for _, dependency in manifest["dependencies"]:
        bound = dependency["fields"]["package"]
        if dependency["case"] != "Published" and bound != "std":
            assert bound in packages, f"{path}: {bound} is not a toolchain package"
            deps.append(bound)
    return f"{manifest['name']}-{manifest['version'].split('.')[0]}.hpkg", deps


def archive_slots(reads):
    return {name: slot for name, slot in release_product(reads)["runtime_slots"].items()
            if "buck_suffix" in slot}


def buck_host_triple(reads):
    platforms = tomllib.loads(reindeer_config(reads.text(reads.root / "third-party/reindeer.toml")))["platform"]
    (host,) = (row["target"] for row in platforms.values() if row["execution-platform"])
    return host


def compute_kit_gate(out, call, Raw, host):
    kit = "//:wasm32-compute-kit"
    # The kit is wasm32 bytes and the same on every host: the pinned clang
    # builds its runtime.
    out.append("\n" + call(
        "genrule", name="wasm32-compute-kit", out="compute",
        srcs=Raw('glob(["tools/native-toolchain/wasm32/**"], exclude = ["**/__pycache__/**"]) + ["tools/native-toolchain/build-compute-kit", "tools/native-toolchain/llvm-23.lock", "tools/native-toolchain/llvm_lock.py", "crates/hirsel-core-layout/src/show/abort.c"]'),
        cmd='python3 "$SRCDIR/tools/native-toolchain/build-compute-kit" $(location toolchains//:clang) '
            '"$OUT/.." "$BUCK_SCRATCH_PATH/wasm-kit" '
            '--source-archive $(location //tools/buck2/native-toolchain:llvm-source)'))
    # The host kit in an installation's layout: `compute/` beside the
    # installed linker `bin/ld.lld`, which `ComputeKit` links with.
    out.append("\n" + call(
        "genrule", name="wasm32-compute-install", out="install",
        cmd='mkdir -p "$OUT/bin" && cp -R $(location :wasm32-compute-kit) "$OUT/compute" && '
            'cp $(location //tools/buck2/native-toolchain:kit)/ld.lld "$OUT/bin/ld.lld"'))
    out.append("\n" + call("hirsel_script_test", name="test-wasm32-compute-dx",
                            script="//tools/toolchain-dist:compute_smoke.py",
                            data=["//tools/toolchain-dist:compute_smoke.py", "crates/hirsel-sdk/src/compute_loader_bytes",
                                  "//tools/toolchain-dist:fixtures/compute-packet.hirsel",
                                  "core/front/fixtures/unwrap-abort.hirsel"],
                            files_env={"HIRSEL_COMPUTE_COMPILER": "//:hirsel-cli-bin-hirsel",
                                       "HIRSEL_COMPUTE_KIT": kit,
                                       "HIRSEL_WASM_PACKET_ORACLE": "//:hirsel-core-driver-example-wasm_packet",
                                       "HIRSEL_COMPUTE_PACKET_FIXTURE": "//:hirsel-core-driver-test-compute_admission-harness",
                                       "HIRSEL_RESERVATION_PACKAGE": "//:toolchain-package-reservation",
                                       "HIRSEL_NATIVE_LINK_KIT": "//tools/buck2/native-toolchain:kit",
                                       "HIRSEL_NATIVE_RUNTIME": "//:core-driver-runtime-pic",
                                       "HIRSEL_NODE": "//tools/buck2:sdk-node[bin/node]",
                                       "HIRSEL_TYPESCRIPT": "//tools/buck2:sdk-typescript"},
                            extra_env={"HIRSEL_JOBS": "1", "HIRSEL_NATIVE_TARGET": host}))
    return kit


# The wasm32 parity sweep's corpora: (target suffix, corpus, shards, data). std_laws and front_cases
# take 16 and 8 shards: 8 std shards ran 13-16 min on Kiln RE.
WASM_PARITY_LIBRARIES = ["core/core/**", "core/std/**"]
WASM_PARITY = (
    # data_decode's vector generator reads the config schemas and two program schemas.
    ("std", "std_laws", 16, ["crates/hirsel-config-schema/schemas/**", "crates/hirsel-config-schema/fixtures/**",
                             "core/programs/platform/host-settings.hirsel",
                             "core/programs/runner/edge-policy-schema.hirsel"]),
    ("front", "front_cases", 8, ["core/front/cases/**"]),
    # Tier M's fixed leaf (tools/ci/tiers.py FIXED): the CoreIR samples and the G4 UI-frame program.
    ("smoke", "core_ir,frame", 1, ["crates/hirsel-core-ir/samples/**",
                                   "crates/hirsel-core-driver/examples/wasm_compute/frame.hirsel"]),
    ("packages", "packages", 1, ["core/programs/**", "core/vendor/**"]),
    ("awfy", "awfy", 1, ["bench/awfy/hirsel/**"]),
    ("langarena", "langarena", 3, ["core/langarena/**"]),
)


def wasm_parity_gates(out, call, Raw):
    """Eval == x86_64 native == Wasmtime per export over each corpus (examples/wasm_parity.rs).
    `--keep-going` so a red shard still reports every mismatch it holds."""
    for suffix, corpus, shards, data in WASM_PARITY:
        for shard in range(1, shards + 1):
            name = f"core-wasm-parity-{suffix}" + (f"-{shard}" if shards > 1 else "")
            globs = json.dumps(WASM_PARITY_LIBRARIES + data)
            out.append("\n" + call(
                "hirsel_script_test", name=name, script="//:hirsel-core-driver-example-wasm_parity",
                args=["--corpus", corpus, "--keep-going"] + (["--shard", f"{shard}/{shards}"] if shards > 1 else []),
                data=Raw(f'glob({globs}) + ["crates/hirsel-core-driver/examples/wasm_parity/exclusions.json"]'),
                files_env={"HIRSEL_COMPUTE_INSTALL": "//:wasm32-compute-install",
                           "HIRSEL_CORE_RT_ARCHIVE": "//:core-native-runtime-fixture-pic"}))


def crate_archives(buck, lock, registry, call):
    """third-party/BUCK's crate archives. Every one carries the exact length of
    the registry-cache `.crate` whose SHA-256 is its pin, so Buck2 declares the
    download without a HEAD request (prelude download_file `size_bytes`).
    Generation fails if no cached file hashes to the pin. Also adds the
    registry crates Reindeer did not name, for the Apple checks' registry."""
    sizes = {}

    def size_bytes(archive, sha256):
        if archive not in sizes:
            found = [path.read_bytes() for path in sorted(registry.glob(f'cache/*/{archive}'))]
            matching = [len(data) for data in found if hashlib.sha256(data).hexdigest() == sha256]
            if not matching:
                raise ValueError(f'{archive}: no registry-cache file has the pinned SHA-256 {sha256}. '
                                 'Run `cargo fetch --locked`.')
            sizes[archive] = matching[0]
        return sizes[archive]

    offsets = [0]
    for line in buck.splitlines(keepends=True):
        offsets.append(offsets[-1] + len(line))
    pieces, cursor, archives = [], 0, set()
    for statement, invocation, fields in calls(buck):
        if invocation.func.id != 'third_party_http_archive':
            continue
        name = ast.literal_eval(fields['name'])
        archives.add(name)
        invocation.keywords = [keyword for keyword in invocation.keywords if keyword.arg != 'size_bytes']
        invocation.keywords.append(ast.keyword('size_bytes', ast.Constant(
            size_bytes(name, ast.literal_eval(fields['sha256'])))))
        pieces += [buck[cursor:offsets[statement.lineno - 1] + statement.col_offset], ast.unparse(statement)]
        cursor = offsets[statement.end_lineno - 1] + statement.end_col_offset
    pieces.append(buck[cursor:])
    rules = ['load("//tools/buck2:apple_check.bzl", "cargo_registry")\n', ''.join(pieces)]
    crates = {}
    for package in lock['package']:
        if 'source' not in package:
            continue
        if package['source'] != 'registry+https://github.com/rust-lang/crates.io-index':
            raise ValueError(f"Apple checks cannot vendor {package['source']}")
        name, version, checksum = (package[key] for key in ('name', 'version', 'checksum'))
        archive = f'{name}-{version}.crate'
        if archive not in archives:
            rules.append(call('third_party_http_archive', name=archive,
                              urls=[f'https://static.crates.io/crates/{name}/{version}/download'],
                              strip_prefix=f'{name}-{version}', sha256=checksum,
                              size_bytes=size_bytes(archive, checksum)))
        crates[':' + archive] = checksum
    rules.append(call('cargo_registry', name='apple-check-registry', crates=crates, visibility=['root//:']))
    return '\n'.join(rules)


def apple_metadata_gate(reads, starlark):
    product = release_product(reads)
    apple = {'aarch64-apple-darwin': ['--workspace', '--tests', '--exclude', 'hirsel-llvm',
                                     '--exclude', 'hirsel-core-program-tests']}
    for triple in ('aarch64-apple-ios', 'aarch64-apple-ios-sim'):
        (slot_name,) = product['runtime_targets'][triple]['slots']
        slot = product['runtime_slots'][slot_name]
        apple[triple] = ['--package', slot['crate_name'], '--no-default-features']
        if slot['features']:
            apple[triple].extend(('--features', ','.join(slot['features'])))
    return '\napple_metadata_checks(' + starlark(apple) + ')\n'


def runtime_product_bzl(reads, starlark, header):
    product = release_product(reads)
    platforms = {triple: row["platform"] for triple, row in product["runtime_targets"].items()
                 if "slots" not in row}
    embed_platforms = {triple: row["platform"] for triple, row in product["runtime_targets"].items()
                       if "embed-runtime" in row.get("slots", [])}
    exec_helper_platforms = {triple: row["platform"] for triple, row in product["runtime_targets"].items()
                             if row.get("exec_helper")}
    built_helpers = {name: bool(helper.get("embedded")) for name, helper in product["helpers"].items()
                     if name != "store_retain"}
    return (header + f"RUNTIME_TARGETS = {starlark(platforms, 0)}\n"
            + f"EMBED_RUNTIME_TARGETS = {starlark(embed_platforms, 0)}\n"
            + f"EXEC_HELPER_TARGETS = {starlark(exec_helper_platforms, 0)}\n"
            + f"BUCK_HOST = {starlark(buck_host_triple(reads), 0)}\n"
            + f"HOSTS = {starlark(product['hosts'], 0)}\n"
            # Each helper the installed compiler builds, and whether hirsel embeds it.
            + f"BUILT_HELPERS = {starlark(built_helpers, 0)}\n")


def adapted_citations_present(reads):
    """The cited files that exist in the tree. The gate reports missing files."""
    path = reads.root / "tools/toolchain-dist/notices.py"
    reads.bytes(path)
    spec = importlib.util.spec_from_file_location("notices", path)
    notices = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(notices)
    cited = {cited for _, paths in notices.citations(reads.text(reads.root / notices.ADAPTED)) for cited in paths}
    return sorted(path for path in cited if reads.is_file(reads.root / path))


def distribution_license_paths(reads):
    sources = json.loads(reads.text(reads.root / "tools/toolchain-dist/notice-sources.json"))
    tables = [sources["host_runtimes"], *(host["host_runtimes"] for host in sources["host_overrides"].values())]
    return sorted({path for table in tables for runtime in table.values() for path in runtime["texts"]})


def native_toolchain_pins(reads, header) -> str:
    from llvm_lock import parse_lock

    directory = reads.root / "tools/native-toolchain"
    registry = json.loads(reads.text(directory / "system-libraries.json"))
    records = parse_lock(reads.text(directory / "llvm-23.lock"))
    reads.bytes(directory / "llvm_lock.py")
    (pool,) = records["asset_pool"]
    arm = os.uname().machine == "aarch64"
    def llvm_asset(name):
        sha, size, asset = records[name]
        return {"url": f"{pool}/{asset}", "sha256": sha, "size": int(size)}
    pins = json.loads(reads.text(directory / "native.lock.json"))
    darwin_headers = json.loads(reads.text(directory / "darwin/zig-headers.lock.json"))["archive"]
    native_arm_gcc = pins.pop("arm_aarch64")
    if arm:
        pins["arm"] = native_arm_gcc
    valgrind_runtime = pins.pop("valgrind_runtime")
    link_kit = pins.pop("link_kit")
    dist_sysroot = json.loads(reads.text(directory / "dist-sysroot.lock.json"))
    return (header + "BOOTSTRAP_LLVM = " + json.dumps(llvm_asset("bootstrap_llvm_aarch64" if arm else "bootstrap_llvm"), indent=4)
            + "\nSTATIC_LLD = " + json.dumps(llvm_asset("static_lld_aarch64" if arm else "static_lld"), indent=4)
            + "\nLLVM_SOURCE = " + json.dumps({"url": records["source_url"][0], "sha256": records["source_sha256"][0]}, indent=4)
            + "\nVALGRIND_DEBS = " + json.dumps(valgrind_runtime, indent=4)
            + "\nLINK_KIT = " + json.dumps(link_kit, indent=4)
            + "\nDARWIN_SYSTEM_LIBRARIES = " + json.dumps(sorted(registry["darwin"]))
            + "\nAPPLE_RUNTIME_LIBRARIES = " + json.dumps(registry["apple_runtime"])
            + "\nDARWIN_HEADERS = " + json.dumps(darwin_headers, indent=4)
            + "\nDIST_SYSROOT = " + json.dumps(dist_sysroot, indent=4)
            + "\nNATIVE = " + json.dumps({k: v for k, v in pins.items() if k != "schema"}, indent=4) + "\n")


def distribution_gates(out, call, Raw, reads, slots):
    out.append("\n" + call("export_file", name="system-library-registry", src="tools/native-toolchain/system-libraries.json", mode="reference", visibility=["PUBLIC"]))
    for family in ("darwin", "ios", "linux"):
        for path in reads.glob(reads.root / "tools/native-toolchain" / family, "*.symbols"):
            out.append("\n" + call("export_file", name=f"{family}-{path.stem.lower()}-symbols",
                                   src=path.relative_to(reads.root).as_posix(), visibility=["PUBLIC"]))
    out.append("\n" + call("export_file", name="ffi-system-libraries-c",
                           src="core/programs/ffi_laws/system_libraries.c", visibility=["PUBLIC"]))
    out.append("\n" + call("hirsel_core_runtime_archives", name="hirsel-core-rt-ios-embed-archives",
                            library="//:hirsel-core-rt-embed", archive_name="libhirsel_core_rt.a",
                            role="program", embed=True))
    out.append("\n" + call("hirsel_core_runtime_archives", name="hirsel-core-rt-ios-embed-gate-archives",
                            library="//:hirsel-core-rt-embed-gate", archive_name="libhirsel_core_rt.a",
                            role="program", embed=True, shipped=False))
    out.append("\n" + call("hirsel_ios_gate_inputs", name="ios-gate-inputs",
                            script="tools/ci/ios_gate/export.py",
                            sources=Raw('glob(["core/core/**", "core/std/**", "core/programs/runner/**", '
                                        '"core/programs/store/**", "core/programs/claim_rule/**", "tools/ci/ios_gate/*.hirsel", '
                                        '"crates/hirsel-core-rt/testdata/embed_place/*.hirsel"])'),
                            exec_compatible_with=Raw('[special_budget("ios_gate_inputs")]')))
    packages = toolchain_packages(reads, reads.root)
    package_deps = {}
    for package in packages:
        archive, deps = toolchain_package(reads, package, packages)
        package_deps[package] = deps
        out.append("\n" + call("hirsel_toolchain_package", name=f"toolchain-package-{package}",
                                hirsel="//:hirsel-cli-bin-hirsel", package=package, archive=archive,
                                deps=[f":toolchain-package-{dep}" for dep in deps]))
    out.append("\n" + call("hirsel_toolchain_packages", name="toolchain-packages",
                            packages=[f":toolchain-package-{package}" for package in packages]))
    out.append("\n" + call("hirsel_toolchain_packages", name="place-starter-packages",
                            packages=[f":toolchain-package-{package}" for package in ("claim_rule", "store", "runner", "jwtbind")]))
    out.append("\n" + call("hirsel_script_test", name="test-toolchain-packages", script="tools/tests/toolchain_packages.py",
                            # The vendored-store law regenerates core/vendor from every in-tree pin
                            # and the commit records of each in-tree workspace lock.
                            data=Raw('glob(["core/core/**/*.hirsel", "core/std/**/*.hirsel", "core/std/hirsel.hcfg", "core/programs/**/hirsel.hcfg", '
                                     '"core/programs/hirsel.lock", "core/hosts/**/hirsel.hcfg", "core/hosts/**/hirsel.lock", "core/vendor/**"], '
                                     'exclude = ["core/std/tests/**"]) + ["//tools/toolchain-dist:hcfg.py", "//tools/toolchain-dist:product.hcfg", '
                                     '"core/programs/toolchain-packages.hcfg", "core/tools/toolchain_pins.py", "crates/hirsel-cli-package/src/registry_publish/laws/verify/hirsel.hcfg", '
                                     '"//bench/perf-canary:doc-hirsel.hcfg", "//bench/perf-canary:doc-hirsel.lock"]'),
                            files_env={"HIRSEL_PACK_COMPILER": "//:hirsel-cli-bin-hirsel",
                                       "HIRSEL_PACK_PROGRAMS": "//tools/toolchain-dist:toolchain_programs.py",
                                       "HIRSEL_CONFIG_EXPORTER": "//:hirsel-config-export-bin-hirsel-config-export"},
                            extra_env={"HIRSEL_JOBS": "1"}))
    runtimes = {flag: "//:hirsel-core-rt" + slot["buck_suffix"] + "-archives"
                for flag, slot in slots.items()}
    # Check native host compilation in every shipped standalone runtime profile.
    out.append("\n" + call("filegroup", name="native-host-release-archives", copy=False,
                           srcs={flag: target for flag, target in runtimes.items()
                                 if "standalone" in slots[flag]["features"]}))
    helpers = release_product(reads)['helpers'].values()
    helper_packages = {helper.get('package', 'platform') for helper in helpers}
    helper_packages.update(member for helper in helpers
                           for member in helper.get('source_workspace', []))
    helper_patterns = ["core/core/**/*.hirsel", "core/std/**/*.hirsel", "core/std/hirsel.hcfg"]
    helper_patterns.extend(f"core/programs/{package}/**/{file}" for package in sorted(helper_packages)
                           for file in ("*.hirsel", "hirsel.hcfg"))
    helper_patterns.extend(f"core/{helper['source_package']}/{file}" for helper in helpers
                           if 'source_package' in helper for file in ("*.hirsel", "hirsel.hcfg", "hirsel.lock"))
    platform_sources = Raw(f'glob({helper_patterns!r}, exclude = ["core/core/tests/**", "core/std/tests/**"])')
    retain_patterns = ["core/core/**/*.hirsel", "core/std/**/*.hirsel", "core/std/hirsel.hcfg"] + [
        f"core/programs/{package}/**/*.{ext}"
        for package in ("claim_rule", "platform", "runner", "store") for ext in ("hirsel", "hcfg")
    ]
    retain_sources = Raw(f'glob({retain_patterns!r}, exclude = ["core/std/tests/**"])')
    out.append("\n" + call("hirsel_store_retain", name="store-retain", hirsel="//:hirsel-cli-bin-hirsel",
                            receiver="//:hirsel-store-retain", sources=retain_sources, visibility=["PUBLIC"]))
    out.append("\n" + call("genrule", name="darwin-sysroot-headers",
                            srcs=["tools/native-toolchain/darwin/prepare-inputs.py",
                                  "tools/native-toolchain/darwin/zig-headers.lock.json"],
                            out="headers", cmd='python3 "$SRCDIR/tools/native-toolchain/darwin/prepare-inputs.py" '
                            '--headers "$SRCDIR/tools/native-toolchain/darwin/zig-headers.lock.json" '
                            '$(location //tools/buck2/native-toolchain:darwin-headers-archive) "$OUT"',
                            visibility=["//tools/buck2/native-toolchain:"]))
    out.append("\n" + call("hirsel_darwin_foreign_kit", name="darwin-foreign-kit",
                            llvm_lock="tools/native-toolchain/llvm-23.lock",
                            sources=["tools/native-toolchain/darwin/" + name for name in (
                                "foreign-alloc.h", "foreign-archive.sh", "foreign-cc.sh", "foreign-env.sh",
                                "foreign-lto.cmake", "prepare-inputs.py", "zig-headers.lock.json",
                            )]))
    std_release = {}
    for triple, row in release_product(reads)["runtime_targets"].items():
        if "slots" in row:
            continue
        name = f"std-release-{triple}"
        std_release[triple] = f"//:{name}"
        out.append("\n" + call("hirsel_std_release", name=name, triple=triple, hirsel="//:hirsel-cli-bin-hirsel"))
    host = buck_host_triple(reads)
    compute_kit = compute_kit_gate(out, call, Raw, host)
    wasm_parity_gates(out, call, Raw)
    out.append("\n" + call("hirsel_toolchain_base", name="hirsel-toolchain-dist-base", hirsel="//:hirsel-cli-bin-hirsel",
                            runtimes=runtimes,
                            embed_runtime="//:hirsel-core-rt-ios-embed-archives",
                            foreign_kit="//:darwin-foreign-kit",
                            exec_helpers="//:hirsel-exec-helpers",
                            std_release=std_release))
    for name, choices in (
        ("hirsel-toolchain", [host]),
        ("hirsel-toolchain-linux-dist", [target for target in std_release if "-linux-" in target]),
    ):
        is_dist = name.endswith("-dist")
        scope = "-linux" if is_dist else "-host"
        out.append("\n" + call("hirsel_toolchain_base", name=f"{name}-base", hirsel="//:hirsel-cli-bin-hirsel",
                                runtimes={flag: archive + scope for flag, archive in runtimes.items()},
                                exec_helpers="//:hirsel-exec-helpers" + scope,
                                std_release={target: std_release[target] for target in choices},
                                **({"foreign_kit": "//:darwin-foreign-kit"} if is_dist else {"compute_kit": compute_kit})))
    # tools/buck2/fault_packaging.py analyses these: a law compiler, then a law runtime archive, in a release package.
    host_runtimes = {flag: archive + "-host" for flag, archive in runtimes.items()}
    for case, hirsel, law_runtimes in (
        ("cli", "//:hirsel-cli-fault-laws", {}),
        ("runtime", "//:hirsel-cli-bin-hirsel", {next(iter(host_runtimes)): "//:core-driver-fault-runtime-pic"}),
        ("fixture", "//:hirsel-cli-bin-hirsel", {next(iter(host_runtimes)): "//:core-std-host-runtime[x86_64]"}),
    ):
        out.append("\n" + call("hirsel_toolchain_base", name=f"hirsel-toolchain-fault-refusal-{case}", hirsel=hirsel,
                                runtimes={**host_runtimes, **law_runtimes},
                                exec_helpers="//:hirsel-exec-helpers-host", std_release={host: std_release[host]},
                                fault_test=True))
    for name in ("hirsel-toolchain", "hirsel-toolchain-dist", "hirsel-toolchain-linux-dist"):
        helpers = "toolchain-helpers" if name == "hirsel-toolchain" else f"{name}-helpers"
        out.append("\n" + call("hirsel_toolchain_helpers", name=helpers, base=f"//:{name}-base",
                                toolchain_packages="//:toolchain-packages",
                                platform_sources=platform_sources))
        out.append("\n" + call("hirsel_toolchain_bundle", name=name, base=f"//:{name}-base",
                                helpers=f"//:{helpers}",
                                pack_host="//:hirsel-cli-bin-hirsel-pack-host",
                                compiler_worker="//:hirsel-worker-bin-hirsel-worker",
                                retain_helper="//:store-retain",
                                prof_helper="//:hirsel-prof-bin-hirsel-prof",
                                toolchain_packages="//:toolchain-packages",
                                visibility=["PUBLIC"]))
    land_packages = {"runner", "platform"}
    pending = list(land_packages)
    while pending:
        for dep in package_deps[pending.pop()]:
            if dep not in land_packages:
                land_packages.add(dep)
                pending.append(dep)
    land_sources = ["core/core/**/*.hirsel", "core/std/**/*.hirsel", "core/std/hirsel.hcfg"]
    land_sources += [f"core/programs/{package}/**/{pattern}" for package in sorted(land_packages)
                     for pattern in ("*.hirsel", "*.hcfg")]
    land_driver = "tools/tests/land_combined_tree.py"
    out.append("\n" + call(
        "genrule", name="land-combined-tree-inputs", out="combined-tree",
        srcs=Raw(f'glob({land_sources!r}, exclude = ["core/core/tests/**", "core/std/tests/**"])'
                 f' + {[land_driver, "//tools/lib:__init__.py", "//tools/lib:hcfg.py"]!r}'),
        cmd=f'python3 "$SRCDIR/{land_driver}" stage "$SRCDIR/core" "$OUT" ' + " ".join(sorted(land_packages))))
    land_env = {"HIRSEL_LAND_TREE": ":land-combined-tree-inputs",
                "HIRSEL_RUNNER_TEST_INSTALL": "//:runner-places-test-install"}
    out.append("\n" + call("hirsel_script_test", name="store-compiler-recipe", host=True,
                            script="tools/tests/store_compiler_recipe.py", files_env=land_env, needs_llvm=False,
                            data=Raw('glob(["core/programs/ffi_laws/*.hirsel", "core/programs/ffi_laws/*.a", '
                                     '"core/programs/ffi_laws/hirsel.hcfg"])')))
    land_leaves = {
        "check-runner": ["check", "runner"],
        "check-platform": ["check", "platform"],
        "cranelift-sse": ["witness", "cranelift", "runner@1/runner/app_http_refuses_sse_handoff_over_budget"],
        # Every app HTTP Runner law, SSE included, so a new app_http_* law joins without an edit.
        "cranelift-app-http": ["laws", "cranelift", "runner@1/runner/app_http_"],
        "cranelift-front-watch": ["witness", "cranelift", "runner@1/runner/front_watch_verdict_freezes_delivered_frames"],
        "llvm-release-sse": ["witness", "llvm", "runner@1/runner/app_http_refuses_sse_handoff_over_budget", "--release"],
        "llvm-release-budget": ["witness", "llvm", "runner@1/runner/operate_derived_budgets", "--release"],
    }
    for suffix, args in land_leaves.items():
        out.append("\n" + call("hirsel_script_test", name=f"land-combined-tree-{suffix}", script=land_driver,
                                args=args, data=[], files_env=land_env, needs_llvm=False))
    out.append("\n" + call("suite", name="land-combined-tree",
                            tests=[f":land-combined-tree-{suffix}" for suffix in land_leaves]))
    # The generation-switch laws, and the app HTTP front's switch laws beside them.
    # Their Dir grants need the host.
    out.append("\n" + call("hirsel_script_test", name="core-runner-generation-laws", script=land_driver, host=True,
                            args=["exact", "cranelift", "--laws-of", "runner_generation_laws.hirsel",
                                  "--laws-of", "runner_generation_http_laws.hirsel"],
                            data=[], files_env=land_env, needs_llvm=False,
                            expected_wall_time=(187, "sr-handoff-5340/REPORT.md")))
    out.append("\n" + call("hirsel_script_test", name="operator-ingress", script="tools/tests/operator_ingress.py",
                            host=True, data=[], files_env={"HIRSEL_PLACE_TEST_HOST": "//:toolchain-helpers[platform_main]"}))
    # The ledger fixture's two releases and the compiler store they assemble from
    # are build work: the test's `op decide` links them warm.
    lifecycle = "tools/tests/fixtures/operator-lifecycle"
    release_build = "tools/tests/operator_remote_release.py"
    out.append("\n" + call(
        "genrule", name="operator-remote-releases", out="releases", remote=True,
        srcs=[release_build, f"{lifecycle}/place.hcfg", f"{lifecycle}/place.hirsel"],
        cmd=f'HIRSEL_JOBS=1 HIRSEL_MEMORY_LIMIT=2G python3 "$SRCDIR/{release_build}" '
            '"$(location //:hirsel-toolchain)" "$OUT"'))
    out.append("\n" + call("hirsel_script_test", name="operator-remote", script="tools/tests/operator_remote.py",
                            host=True, data=[f"{lifecycle}/hirsel.hcfg", f"{lifecycle}/main.hirsel",
                                             f"{lifecycle}/place.hcfg", f"{lifecycle}/place.hirsel"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain",
                                       "HIRSEL_OPERATOR_RELEASES": ":operator-remote-releases",
                                       "HIRSEL_DEV_FAULT_RUNTIME": "//:core-driver-fault-runtime-pic"}))
    # The installed Store helpers open Directory grants with openat2.
    out.append("\n" + call("hirsel_script_test", name="store-restore-directory", script="tools/tests/store_restore.py", host=True,
                            data=Raw('glob(["core/programs/store/corpus/format-25/directory/*"]) + ["core/tools/operator_fixture.py"]'),
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="query-replay", script="tools/tests/replay.py", host=True,
                            data=Raw('glob(["tools/tests/fixtures/replay/*"])'),
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    if "-linux-" in host:
        out.append("\n" + call("hirsel_script_test", name="hirsel-prof-toolchain", script="tools/tests/prof_toolchain.py",
                                host=True, needs_llvm=False, data=[],
                                files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    # The shipped CLI publishes, adds, fetches and checks against the registry's
    # local-boot release on loopback (tools/tests/pkg_e2e_local.py).
    out.append("\n" + call("hirsel_script_test", name="pkg-e2e-local", script="tools/tests/pkg_e2e_local.py", host=True,
                            data=[], needs_llvm=False,
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain",
                                       "HIRSEL_PKG_E2E_MINIMUM": "//tools/buck2:pkg-e2e-minimum",
                                       "HIRSEL_REGISTRY_BOOT": "//tools/buck2:registry-local-boot"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-host-erase", script="tools/tests/fleet_host_erase.py", host=True,
                            data=["tools/tests/store_object_server.py",
                                  "core/programs/fleet/live_control.hirsel",
                                  "core/programs/fleet/live_removal.hirsel",
                                  "core/programs/platform/launcher.hirsel"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-deploy-delivery", script="tools/tests/fleet_deploy_delivery.py", host=True,
                            data=["core/tools/operator_fixture.py", "tools/tests/store_object_server.py",
                                  "tools/tests/fixtures/fleet-seat/main.hirsel",
                                  "tools/tests/fixtures/fleet-seat/hirsel.hcfg"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-link-grant", script="tools/tests/fleet_link_grant.py", host=True,
                            data=["core/tools/operator_fixture.py", "tools/tests/fleet_deploy_delivery.py",
                                  "tools/tests/store_object_server.py", "//tools/toolchain-dist:hcfg.py",
                                  "//tools/toolchain-dist:product.hcfg"],
                            files_env={"HIRSEL_COMPUTE_INSTALL": "//:wasm32-compute-install",
                                       "HIRSEL_CONFIG_EXPORTER": "//:hirsel-config-export-bin-hirsel-config-export",
                                       "HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-journal", script="tools/tests/fleet_journal_law.py", host=True,
                            data=["core/tools/operator_fixture.py",
                                  "tools/tests/fleet_deploy_delivery.py", "tools/tests/store_object_server.py",
                                  "tools/tests/fixtures/fleet-journal/main.hirsel",
                                  "tools/tests/fixtures/fleet-journal/hirsel.hcfg"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-host-move", script="tools/tests/fleet_host_move.py", host=True,
                            data=["tools/tests/fleet_journal_law.py", "core/tools/operator_fixture.py",
                                  "tools/tests/fleet_deploy_delivery.py", "tools/tests/store_object_server.py",
                                  "tools/tests/fixtures/fleet-journal/main.hirsel",
                                  "tools/tests/fixtures/fleet-journal/hirsel.hcfg"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="cold-wake-probe", script="tools/tests/cold_wake_probe.py",
                            host=True, args=["--cold-repeat"],
                            data=Raw('glob(["tools/tests/fixtures/store-recovery-release/*"]) + ' + repr([
                                "core/tools/operator_fixture.py", "tools/tests/fleet_deploy_delivery.py",
                                "tools/tests/store_object_server.py",
                            ])),
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-host-seat", script="tools/tests/fleet_deploy_delivery.py", host=True,
                            args=["--seat"],
                            data=["core/tools/operator_fixture.py", "tools/tests/store_object_server.py",
                                  "tools/tests/fixtures/fleet-seat/main.hirsel",
                                  "tools/tests/fixtures/fleet-seat/hirsel.hcfg"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="fleet-code-prefix", script="tools/tests/fleet_code_prefix_law.py", host=True,
                            data=["core/tools/operator_fixture.py", "tools/tests/fleet_deploy_delivery.py",
                                  "tools/tests/store_object_server.py"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="store-host-recovery", script="tools/tests/store_host_recovery.py", host=True,
                            data=["core/tools/operator_fixture.py",
                                  "tools/tests/store_object_server.py",
                                  "tools/tests/fixtures/store-recovery-release/hirsel.lock",
                                  "tools/tests/fixtures/store-recovery-release/main.hirsel",
                                  "tools/tests/fixtures/store-recovery-release/hirsel.hcfg"],
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    golden_fixtures = ["tools/tests/deploy_e2e_golden_manifest.py",
                       "tools/tests/deploy_e2e_processes.py",
                       "tools/tests/fixtures/deploy-golden-path/hub/hirsel.hcfg",
                       "tools/tests/fixtures/deploy-golden-path/hub/main.hirsel",
                       "tools/tests/fixtures/deploy-golden-path/hub-v2/hirsel.hcfg",
                       "tools/tests/fixtures/deploy-golden-path/hub-v2/main.hirsel",
                       "tools/tests/fixtures/deploy-golden-path/item/hirsel.hcfg",
                       "tools/tests/fixtures/deploy-golden-path/item/main.hirsel",
                       "tools/tests/fixtures/deploy-golden-path/sidecar/hirsel.hcfg",
                       "tools/tests/fixtures/deploy-golden-path/sidecar/main.hirsel"]
    for name, args in [("core-deploy-e2e-golden-path", []), ("core-hub-calls", ["--hub-calls"])]:
        out.append("\n" + call("hirsel_script_test", name=name, args=args,
                               script="tools/tests/deploy_e2e_golden_path.py", host=True,
                               data=golden_fixtures,
                               files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="core-place-origin", host=True,
                            script="tools/tests/place_origin.py",
                            data=["tools/tests/deploy_e2e_golden_path.py", *golden_fixtures],
                            extra_env={"HIRSEL_TEST_OPERATOR_ROOT": "1"},
                            files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="core-supplied-pure", host=True,
                            script="tools/tests/supplied_pure.py",
                            data=["tools/tests/deploy_e2e_golden_path.py",
                                  "tools/tests/fixtures/supplied-pure/child.hirsel",
                                  "tools/tests/fixtures/supplied-pure/publish.hirsel", *golden_fixtures],
                            extra_env={"HIRSEL_TEST_OPERATOR_ROOT": "1"},
                            files_env={"HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
                                       "HIRSEL_PLACE_TEST_HOST": "//:toolchain-helpers[platform_main]"}))
    for name, backing, recorded in [
        ("directory-place-fork", "directory", False),
        ("local-bucket-place-fork", "local_bucket", False),
        ("fleet-bucket-place-fork", "fleet_bucket", False),
        ("local-bucket-place-fork-recorded", "local_bucket", True),
    ]:
        extra_env = {"HIRSEL_TEST_OPERATOR_ROOT": "1", "HIRSEL_FORK_BACKING": backing}
        if recorded:
            extra_env["HIRSEL_FORK_RECORDED"] = "1"
        data = ["tools/tests/deploy_e2e_golden_path.py", *golden_fixtures]
        if backing in ("local_bucket", "fleet_bucket"):
            data.extend(["core/tools/operator_fixture.py", "tools/tests/fleet_deploy_delivery.py",
                         "tools/tests/store_object_server.py"])
        out.append("\n" + call("hirsel_script_test", name=name,
                                script="tools/tests/place_fork.py", host=True,
                                extra_env=extra_env,
                                data=data,
                                files_env={"HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"}))
    out.append("\n" + call("hirsel_script_test", name="check-installer", script="//tools/toolchain-dist:check-installer",
                            # The installer's transport is the host's curl; the pool has none.
                            args=["sh"], host=True,
                            files_env={"HIRSEL_CONFIG_EXPORTER":"//:hirsel-config-export-bin-hirsel-config-export"},
                            data=["//tools/toolchain-dist:install.sh.in", "//tools/toolchain-dist:installer_transport.py", "//tools/toolchain-dist:product.py", "//tools/toolchain-dist:hcfg.py",
                                  "//tools/toolchain-dist:product.hcfg", "crates/hirsel-distribution/src/tree/host-inventory-v1.hcfg", "tools/native-toolchain/apple-targets.json"]))
    out.append("\n" + call("hirsel_script_test", name="test-host-dist-inventory", script="tools/tests/host_dist_inventory.py",
                            needs_llvm=False,
                            data=["//tools/toolchain-dist:archive_members.py", "//tools/toolchain-dist:product.py",
                                  "//tools/toolchain-dist:hcfg.py", "//tools/toolchain-dist:product.hcfg", "crates/hirsel-distribution/src/tree/host-inventory-v1.hcfg",
                                  "//tools/toolchain-dist:release_queue.py", "//tools/toolchain-dist:release_record.py", "//tools/toolchain-dist:release_version.py", "//tools/toolchain-dist:fixtures/synthetic_releases.py"],
                            files_env={"HIRSEL_CONFIG_EXPORTER": "//:hirsel-config-export-bin-hirsel-config-export"}))
    out.append("\n" + call("hirsel_script_test", name="gate-distribution-notices", script="tools/tests/distribution_notices.py",
                            args=["--present", *adapted_citations_present(reads)],
                            data=["tools/tests/distribution_notices.py", TOOLCHAIN_MANIFEST, "//tools/toolchain-dist:build",
                                  "//tools/toolchain-dist:darwin_host.py", "//tools/toolchain-dist:darwin_foreign.py",
                                  "//tools/toolchain-dist:toolchain_programs.py",
                                  "//tools/toolchain-dist:compute_smoke.py",
                                  "//tools/toolchain-dist:version_stamp.py", "//tools/toolchain-dist:release_version.py",
                                  "//tools/buck2/native-toolchain:link-kit-source",
                                  "//tools/buck2:apple_records.py", "//tools/buck2:generated.py",
                                  "tools/native-toolchain/system-libraries.json", "tools/native-toolchain/apple-targets.json",
                                  "//tools/toolchain-dist:install.sh.in", "//tools/toolchain-dist:product.py", "//tools/toolchain-dist:hcfg.py",
                                  "//tools/toolchain-dist:product.hcfg", "crates/hirsel-distribution/src/tree/host-inventory-v1.hcfg",
                                  *(path.name for path in reads.glob(reads.root, "NOTICES*.md")), "Cargo.lock",
                                  "//tools/buck2:bootstrap_rust_toolchain.py", "//tools/buck2:bootstrap_store.py",
                                  *("tools/tests/fixtures/glibc-gate/" + name for name in ("strong-glibc239", "weak-dynsym", "weak-symtab")),
                                  "//third-party:NOTICES.md", "tools/native-toolchain/llvm-23.lock", "//tools/toolchain-dist:notice-sources.json",
                                  *("//tools/toolchain-dist:" + path.removeprefix("tools/toolchain-dist/") for path in distribution_license_paths(reads))],
                            files_env={"HIRSEL_CONFIG_EXPORTER": "//:hirsel-config-export-bin-hirsel-config-export",
                                       "HIRSEL_DISTRIBUTION_NOTICES": "//tools/toolchain-dist:notices.py",
                                       "HIRSEL_DISTRIBUTION_LLVM": "//tools/buck2/native-toolchain:llvm",
                                       "HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain-linux-dist"}))
