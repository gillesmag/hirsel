"""Buck runners for Python tool unit suites."""

import ast
import tomllib

from starlark_emit import Raw, call, starlark


def python_gates(out, reads, root):
    exporter = {"HIRSEL_CONFIG_EXPORTER": "//:hirsel-config-export-bin-hirsel-config-export"}
    perf_feed = ["tools/perf-board", "tools/perf_board/catalog.py", "tools/perf_board/store.py", "tools/perf_board/wire.py",
                 "tools/perf_board/projection.py", "tools/perf_board/reader.py",
                 "tools/perf_board/retention.py", "bench/awfy/receipt_identity.py"]
    inventory = "crates/hirsel-distribution/src/tree/host-inventory-v1.hcfg"
    product = ["//tools/toolchain-dist:product.py", "//tools/toolchain-dist:hcfg.py", "//tools/toolchain-dist:product.hcfg", inventory]
    sync_test_sources = ["//tools/buck2:" + file for file in (
        "sync.py", "starlark_emit.py", "host_test_timing.py", "prepare.py", "cargo_units.py", "rust_environment.py", "generated.py",
        "action_sizes_from_log.py", "test_sizes_from_usage.py", "supply_chain.py", "bootstrap_store.py",
        "bootstrap_llvm.py", "runner_gates.py", "test_inputs.py", "core_gates.py", "distribution_gates.py",
        "python_gates.py", "apple_records.py", "build_script_inputs.py", "compiler_source.py",
        "bootstrap.py", "bootstrap_config_exporter.py", "merging.py", "project_config.py", "remote_prepare.py",
        "pins.json",
    )] + product + ["tools/native-toolchain/llvm_lock.py", "tools/check_boundaries.py", "tools/check_file_lengths.py"]
    out.append("\n" + call("hirsel_script_test", name="test-native-scratch-tools", script="tools/tests/buck2_sync.py",
                            args=["AtomicScratch", "ProductionFeatures", "CargoUnits", "ExecutorConfiguration", "ProjectionStamp", "AppleTargetRecords",
                                  "CompilerSourceLists"],
                            data=sync_test_sources + ["tools/native-toolchain/apple-targets.json", "crates/hirsel-build-inputs/src/compiler_source.rs",
                                                      "crates/hirsel-build-inputs/src/compiler_source.toml",
                                                      "//third-party:reindeer.toml"], files_env=exporter))
    out.append("\n" + call("hirsel_script_test", name="test-toolchain-std-closure", script="tools/tests/buck2_sync.py",
                            args=["ToolchainStdClosure.test_only_the_bundle_targets_contribute_release_std"], needs_llvm=False,
                            data=sync_test_sources + ["BUCK", "//third-party:reindeer.toml"], files_env=exporter))
    # Built inputs only: the producer and its sources run from the checkout (law_board.run_transfer_counts).
    out.append("\n" + call("filegroup", name="bench-store-transfer", copy=False, srcs={
        "libhirsel_core_rt.a": "//:core-driver-runtime-pic",
        "node": "//tools/buck2:sdk-node",
        "typescript.tgz": "//tools/buck2:sdk-typescript",
        "node-types.tgz": "//tools/buck2:sdk-node-types",
        "undici-types.tgz": "//tools/buck2:sdk-undici-types",
    }))
    out.append("\n" + call("filegroup", name="perf-native-sources", copy=False,
                            visibility=["//bench/perf-canary:"], srcs={
        "hirsel": "//:hirsel-cli-bin-hirsel",
        "runtime.a": "//:hirsel-core-rt-archives-host[x86_64]",
        "claim_rule-1.hpkg": "//:toolchain-package-claim_rule",
        "store-1.hpkg": "//:toolchain-package-store",
        "link-kit": "//tools/buck2/native-toolchain:kit",
        "llvm": "toolchains//:llvm",
    }))
    crates = {}
    for lock in ("core/langarena/rust/Cargo.lock", "bench/wire/Cargo.lock", "bench/core-std/rust/Cargo.lock"):
        packages = tomllib.loads(reads.text(root / lock))["package"]
        for package in packages:
            if package.get("source") != "registry+https://github.com/rust-lang/crates.io-index":
                continue
            name, version, checksum = (package[key] for key in ("name", "version", "checksum"))
            key = f"{name}-{version}"
            if crates.setdefault(key, (name, version, checksum)) != (name, version, checksum):
                raise ValueError(f"perf peer lock checksums disagree for {key}")
    for key, (name, version, checksum) in sorted(crates.items()):
        out.append("\n" + call("http_archive", name="perf-peer-crate-" + key,
                   urls=[f"https://static.crates.io/crates/{name}/{name}-{version}.crate"],
                   type="tar.gz", sha256=checksum, strip_prefix=key))
    out.append("\n" + call("filegroup", name="perf-board-crates", copy=False,
                            visibility=["//bench/perf-canary:"], srcs={
                                key: ":perf-peer-crate-" + key for key in sorted(crates)}))
    std_inputs = ["core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py",
                  "core/tools/case_progress.py", "tools/loopback_peer.py"]
    tools_lib_map = {
        f"tools/lib/{name}": f"//tools/lib:{name}"
        for name in ("__init__.py", "atomic.py", "hashutil.py", "hcfg.py")
    }
    std_inventory_tools = tools_lib_map | {"config-exporter": ":hirsel-config-export-bin-hirsel-config-export"}
    core_std_globs = ["core/core/*.hirsel", "core/std/**/*.hirsel", "core/std/hirsel.hcfg"]
    core_std_exclude = ["core/std/tests/**"]

    def bench_sources(globs=(), extras=(), excludes=(), mappings=None, include_std_inputs=True):
        patterns = list(globs) + core_std_globs
        files = list(extras) + (std_inputs if include_std_inputs else [])
        excluded = core_std_exclude + list(excludes)
        expr = f"{{p: p for p in glob({patterns!r}, exclude = {excluded!r}) + {files!r}}}"
        if mappings:
            expr += f" | {mappings!r}"
        return Raw(expr)

    out.append("\n" + call("filegroup", name="perf-board-kit-sources", copy=False,
                            visibility=["//bench/perf-canary:"],
                            srcs=bench_sources(
                                globs=[
                                    "bench/awfy/**", "bench/core-std/**", "bench/cross-place/**", "bench/structures/**", "bench/wire/**", "core/langarena/**",
                                    "core/tools/*.py", "core/programs/checkbox/**", "core/programs/checkbox_rules/*",
                                    "core/programs/wasm_numbers/*", "core/programs/store/*.hirsel",
                                    "core/programs/store/refusals/*.hirsel", "core/programs/claim_rule/*.hirsel",
                                    "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/**/*.hirsel",
                                    "core/programs/runner/hirsel.hcfg", "core/programs/runner/fixtures/**",
                                    "core/programs/runner/tests/**", "core/vendor/**", "crates/hirsel-client/src/**",
                                    "crates/hirsel-sdk/client/**", "tools/perf_board/*.py",
                                ],
                                excludes=["crates/hirsel-sdk/client/node_modules/**"],
                                extras=[
                                    "tools/capped", "tools/loopback_peer.py", "tools/perf_producer.py", "tools/perf_sr.py",
                                    "tools/perf_core_lease.py", "tools/tests/library_root.py", "tools/tests/wire_process.py",
                                ],
                                mappings={
                                    "bench/perf-canary/rows.json": "//bench/perf-canary:rows.json",
                                    "tools/buck2/toolchains/llvm-files": "toolchains//:llvm",
                                    "tools/toolchain-dist/hcfg.py": "//tools/toolchain-dist:hcfg.py",
                                    **std_inventory_tools,
                                },
                                include_std_inputs=False,
                            )))
    out.append("\n" + call("filegroup", name="perf-dev-tools", copy=False,
                            visibility=["//bench/perf-canary:"], srcs={
        "edit-latency": "//:edit-latency",
        "runtime.a": "//:core-driver-runtime-pic",
    }))
    out.append("\n" + call("hirsel_script_test", name="test-affected", script="tools/tests/affected.py", host=True,
                           data=["tools/affected", "//tools/toolchain-dist:hcfg.py"], files_env=exporter))
    qualification = ["//tools/toolchain-dist:full-tests", "//tools/buck2:event_logs.py",
                     "//tools/buck2:sentinel_depot.py", "//tools/buck2:test_qualification.py", "//tools/buck2:test_supervisor.py"]
    out.append("\n" + call("hirsel_script_test", name="test-main-sentinel", script="tools/tests/main_sentinel.py",
                           host=True, needs_llvm=False, data=["tools/main-sentinel", "tools/ci/tiers.py",
                           *qualification,
                           "deploy/main-sentinel/hirsel-main-sentinel.service",
                           "deploy/main-sentinel/hirsel-main-sentinel.timer"]))
    out.append("\n" + call("hirsel_script_test", name="test-full-tests", script="tools/tests/full_tests.py",
                           host=True, needs_llvm=False, data=qualification))
    out.append("\n" + call("hirsel_script_test", name="test-ci-dispatch", script="tools/tests/ci_dispatch.py",
                           host=True, needs_llvm=False,
                           data=["tools/ci-dispatch", "//tools/toolchain-dist:release_version.py"]))
    out.append("\n" + call("hirsel_script_test", name="test-bb9-accept", script="tools/bb9/test_accept.py",
                           needs_llvm=False, data=["tools/bb9/accept.py", "tools/bb9/observe.py"]))
    out.append("\n" + call("hirsel_script_test", name="test-external-dx-drill",
                           script="tools/external-dx/test_drill.py", host=True, needs_llvm=False,
                           data=["tools/external-dx/drill.sh", "tools/external-dx/drill.py",
                                 "tools/external-dx/fixtures/install.sh", "tools/external-dx/fixtures/curl",
                                 "tools/external-dx/fixtures/hirsel"]))
    check_jobs = ["tools/perf_board/check_jobs.py", "core/tools/pinned_workspace.py",
                  "//tools/toolchain-dist:hcfg.py"]
    perf_page = perf_feed + [
        "tools/tests/perf_board_fixture.py",
        "tools/perf_board/output.py", "tools/perf_board/render.py", "tools/perf_board/nightly.py",
        "tools/perf_board/live.py", "tools/perf_board/vopr_status.py",
        "tools/perf_schedule.py", "tools/perf_build.py", "bench/core-std/cases.json",
    ] + check_jobs
    perf_scheduler = [
        "tools/perf-schedule", "tools/perf_schedule.py", "tools/perf_schedule_worker.py",
        "tools/perf_board/deployment.py", "tools/perf_producer.py",
        "tools/boat-dispatch", "tools/perf_board_transport.py", "tools/perf_build.py",
        "tools/perf_core_lease.py", "tools/perf_board_guest.py",
        "core/tools/bench_cpus.py",
    ]
    perf_test_git = {"HIRSEL_PERF_TEST_GIT": "//tools/buck2/native-toolchain:git"}
    freshness_script = "tools/tests/test_board_freshness.py"
    freshness_owners = {
        "PerfScheduleLaw": ("test-perf-schedule", perf_scheduler + perf_feed + check_jobs, perf_test_git),
        "PerfBoardPageTest": ("test-perf-board-page", perf_page, {}),
    }
    classes = {node.name for node in ast.parse(reads.text(root / freshness_script)).body
               if isinstance(node, ast.ClassDef)}
    if classes != freshness_owners.keys():
        raise ValueError(f"{freshness_script} classes and Buck owners differ: {sorted(classes ^ freshness_owners.keys())}")
    for owner, (name, data, files_env) in freshness_owners.items():
        out.append("\n" + call("hirsel_script_test", name=name, script=freshness_script, args=[owner],
                               data=data, needs_llvm=False, files_env=files_env or None))
    out.append("\n" + call("suite", name="test-board-freshness",
                           tests=[":" + name for name, _, _ in freshness_owners.values()]))
    out.append("\n" + call("hirsel_script_test", name="test-fmt", script="tools/tests/fmt.py", host=True,
                           data=["//tools/buck2:" + file for file in ("fmt.py", "lint.py", "ci_gates.py", "gate_paths.py")]
                                + ["tools/fmt_corpus.py"],
                           files_env={"HIRSEL_TEST_CASE_FORMATTER": "//:hirsel-core-syntax-bin-hirsel-core-syntax"}))
    # Runs the driver against a loopback TLS proxy whose CA openssl creates on the host.
    out.append("\n" + call("hirsel_script_test", name="test-upgrade-read", script="tools/tests/upgrade_read.py",
                           host=True, needs_llvm=False, data=[],
                           files_env={"HIRSEL_UPGRADE_TEST_DRIVER": "//:hirsel-cli-bin-hirsel"}))
    out.append("\n" + call("hirsel_script_test", name="test-upgrade-apply", script="tools/tests/upgrade_apply.py",
                           host=True, needs_llvm=False,
                           data=product + ["tools/tests/upgrade_read.py", "tools/tests/upgrade_launcher.py", "//tools/toolchain-dist:fixtures/synthetic_releases.py",
                                           "//tools/toolchain-dist:install.sh.in", "//tools/toolchain-dist:validate-install"],
                           files_env={**exporter, "HIRSEL_UPGRADE_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
                                      "HIRSEL_UPGRADE_TEST_WORKER": "//:hirsel-distribution-bin-hirsel-install",
                                      "HIRSEL_UPGRADE_TEST_LAUNCHER": "//:hirsel-distribution-bin-hirsel-launcher",
                                      "HIRSEL_UPGRADE_TEST_FAULT_WORKER": "//:hirsel-distribution-example-fault-worker"}))
    out.append("\n" + call("hirsel_script_test", name="test-buck2-client", script="tools/tests/buck2_client.py",
                           files_env=exporter, data=["tools/tests/llvm_projection_fixture.py",
                                 "//tools/buck2:bootstrap.py", "//tools/buck2:bootstrap_store.py", "//tools/buck2:bootstrap_llvm.py",
                                 "//tools/buck2:client.py", "//tools/buck2:generated.py", "//tools/buck2:merging.py",
                                 "//tools/buck2:llvm-cxx-headers-lock.json", "tools/native-toolchain/native.lock.json",
                                 "//tools/buck2:pins.json", "tools/native-toolchain/llvm-23.lock", "tools/native-toolchain/llvm_lock.py", *product]))
    nightly_inputs = (
        [f"bench/awfy/{name}.py" for name in (
            "arena", "awfy_measure", "build", "elf_census", "pair_frames", "perf_language", "perf_pair",
            "profile_diff", "profile_peer", "receipt", "receipt_identity")]
        + [f"core/tools/{name}.py" for name in (
            "bench_cpus", "case_progress", "contract_exec", "frame_timing", "langarena", "measure",
            "measurement_artifacts", "scratch_xdg", "std_contracts", "std_native", "timing_shield")]
        + ["bench/core-std/core_std_bench.py", "bench/core-std/corpora.py", "bench/core-std/cases.json",
           "bench/cross-place/cross_place_bench.py", "bench/structures/structures_bench.py",
           "tools/perf_board/controller.py", "tools/perf_board/nightly.py", "tools/perf_board/output.py",
           "tools/perf_board/render.py", "tools/perf_board/planner.py", "tools/perf_board/wire.py",
           tools_lib_map["tools/lib/__init__.py"], tools_lib_map["tools/lib/atomic.py"],
           "tools/loopback_peer.py", "tools/perf_producer.py", "tools/perf_board_guest.py",
           "tools/perf_core_lease.py", "tools/perf-i9-lease"])
    python_units = [
        ("test-config-exporter-cache", "tools/tests/config_exporter_cache.py",
         ["//tools/buck2:bootstrap_config_exporter.py", "//tools/buck2:bootstrap_store.py", "//tools/buck2:rust_environment.py",
          "//tools/buck2:build_script_inputs.py", "//tools/buck2:compiler_source.py",
          *(tools_lib_map[f"tools/lib/{name}"] for name in ("__init__.py", "hashutil.py", "hcfg.py"))]),
        ("test-merging", "tools/tests/merging.py", ["//tools/buck2:merging.py"]),
        ("test-native-toolchain", "tools/tests/native_toolchain.py",
         ["//tools/buck2/native-toolchain:unpack-source", "tools/native-toolchain/engine_llvm.py", "//tools/buck2:runtime_parts.py",
          "tools/native-toolchain/wasm32/runtime_archive.py", "tools/native-toolchain/wasm32/wasm_object.py",
          *(f"tools/native-toolchain/wasm32/rt/{name}" for name in (
              "abi.h", "causes.h", "compute-rt.json", "drop.h", "heap.h", "map.h", "packet.h", "packet_owner.h",
              "packet_rt.c", "resource.h", "runtime.c", "runtime.h", "steps.h", "writers.h")),
          "crates/hirsel-core-layout/src/show/abort.c",
          "core/tools/langarena.py", "core/tools/m1.py", "core/tools/m2b.py",
          "core/tools/measure.py", "core/tools/measurement_artifacts.py",
          "core/langarena/run.py", "core/langarena/layout/measure.py", "core/langarena/layout/run.py",
          "core/langarena/layout/service.py", "core/langarena/layout/service_build.py"] + std_inputs + product),
        ("test-prelude-overlay", "tools/tests/prelude_overlay.py", ["//tools/buck2:prelude_overlay.py"]),
        ("test-deb-unpack", "tools/tests/deb_unpack.py",
         ["//tools/buck2/native-toolchain:deb_unpack.py"]),
        ("test-bootstrap-llvm", "tools/tests/bootstrap_llvm.py", ["tools/tests/llvm_projection_fixture.py",
         "//tools/buck2:bootstrap_llvm.py", "//tools/buck2:bootstrap_store.py", "//tools/buck2:pins.json",
         "//tools/buck2:llvm-cxx-headers-lock.json", "tools/native-toolchain/native.lock.json", "tools/native-toolchain/llvm-23.lock", "tools/native-toolchain/llvm_lock.py", *product]),
        ("test-action-sizes", "tools/tests/action_sizes.py", ["//tools/buck2:action_sizes_from_log.py"]),
        ("test-pool-usage", "tools/tests/pool_usage.py", ["//tools/buck2:pool_usage.py", "//tools/buck2:event_logs.py", "//tools/buck2:action_sizes_from_log.py"]),
        ("test-sizes-from-usage", "tools/tests/test_sizes_from_usage.py", ["//tools/buck2:test_sizes_from_usage.py", "//tools/buck2:event_logs.py"]),
        ("test-check-target", "tools/test_check_target.py", ["tools/check_target.py", "tools/check_file_lengths.py", "//tools/buck2:defs.bzl"]),
        ("test-check-pool-budgets", "tools/test_check_pool_budgets.py", ["tools/check_pool_budgets.py", "tools/check_file_lengths.py"]),
        ("test-io-measure", "core/tools/test_io_measure.py", ["core/tools/io_measure.py", "core/tools/langarena.py",
                                                             "core/tools/measurement_artifacts.py"] + std_inputs),
        ("test-core-measurement-artifacts", "core/tools/test_measurement_artifacts.py", ["core/tools/measurement_artifacts.py"] + std_inputs),
        ("test-http-assets", "core/tools/test_http_assets.py",
         ["core/tools/http_assets.py", "core/tools/http_assets_js.py"]),
        ("test-aarch64-modes", "core/tools/test_aarch64.py",
         ["core/tools/aarch64.py", "core/tools/front_native.py", "core/tools/m1.py",
          "core/tools/std_native_owners.json"] + std_inputs),
        ("test-std-native", "core/tools/test_std_native.py",
         ["core/std/tests/io.hirsel", "core/tools/std_native_owners.json"] + std_inputs),
        ("test-boat-dispatch", "tools/test_boat_dispatch.py", ["tools/boat-dispatch", "tools/perf_board_guest.py",
                                                             "tools/perf_core_lease.py", "core/tools/bench_cpus.py"]),
        ("test-sim-campaign", "tools/test_sim_campaign.py", ["tools/sim-campaign"]),
        ("test-perf-nightly", "tools/tests/perf_nightly.py", nightly_inputs),
        ("test-perf-metric-contract", "tools/tests/perf_metric_contract.py",
         nightly_inputs + ["tools/tests/perf_nightly.py"]),
        ("test-decoder-core-projections", "tools/tests/decoder_core_projections.py",
         ["//tools/decoder-fuzz:fixtures.py", "core/std/tests/json.hirsel", "core/std/tests/jwt.hirsel",
          "core/programs/store/store_format14_laws.hirsel",
          "core/programs/store/store_corpus_format25.hirsel", "core/programs/store/corpus/format-25/directory/MANIFEST.a",
          "core/programs/store/corpus/format-25/directory/p-11"]
         + ["core/tests/decoder-corpus/{}.json".format(stem)
            for stem in ("json", "jwt", "quic-tls", "qpack", "store-format25")]),
        ("test-decoder-fuzz", "tools/tests/test_decoder_fuzz.py",
         ["//tools/decoder-fuzz:discover.py", "//tools/decoder-fuzz:native_worker.py",
          "//tools/decoder-fuzz:fixtures.py", "core/tests/decoder-corpus/qpack.json",
          "core/tools/pinned_workspace.py", "//tools/toolchain-dist:hcfg.py"] + std_inputs),
        ("test-recovery-fuzz", "tools/tests/test_recovery_fuzz.py",
         ["tools/recovery_fuzz.py", "tools/frontend_fuzz.py"]),
        ("test-store-chaos", "tools/store-chaos/test_harness.py",
         ["tools/store-chaos/history.py", "tools/store-chaos/linux.py", "tools/store-chaos/log_writes.py",
          "tools/store-chaos/recover.py", "tools/store-chaos/relay.py"]),
        ("test-mac-aggregate", "tools/ci/test_mac_aggregate.py",
         [".github/workflows/mac-ci.yml", "tools/ci/mac_aggregate.py"]),
        ("test-ci-tiers", "tools/ci/test_tiers.py", ["tools/ci/tiers.py", "tools/ci/known-reds.toml",
                                                  ".github/workflows/linux-ci.yml", "tools/check_ci_reach.py",
                                                  "tools/ci/cadence.py"]),
        ("test-redteam-ctf", "tools/redteam_ctf/test_oracle.py",
         ["tools/redteam_ctf/ctf.py", "tools/redteam_ctf/oracle.py", "tools/redteam_ctf/stub_host.py",
          "tools/redteam_ctf/challenges/control_benign.hirsel", "tools/redteam_ctf/challenges/mod_truncated.hirsel"]),
        ("test-app-acceptance-fixtures", "tools/tests/test_app_acceptance_fixtures.py",
         ["tools/tests/app_acceptance_fixtures.py", "tools/tests/app_acceptance_workspaces.py"]),
        ("test-deploy-e2e-dev-wait", "tools/tests/test_deploy_e2e_dev_wait.py",
         ["tools/tests/deploy_e2e_golden_path.py", "tools/tests/deploy_e2e_processes.py",
          "tools/tests/deploy_e2e_golden_manifest.py"]),
        ("test-tools-lib", "tools/tests/test_tools_lib.py",
         ["//tools/buck2:bootstrap_reindeer.py", "//tools/buck2:bootstrap_store.py"]),
        ("test-store-crash-sim-gate", "tools/tests/test_store_crash_sim_gate.py",
         ["tools/tests/store_crash_sim_gate.py"]),
        ("test-runner-partition", "tools/tests/runner_partition.py",
         ["core/tools/runner_tests.py", "core/tools/runner_host_laws.py", "core/tools/store_r6.py", "core/tools/runner_host.py",
          "core/tools/runner_rest.py", "core/tools/frame_vectors.py", "core/tools/operator_fixture.py",
          "core/tools/scratch_xdg.py",
          "core/tools/store_tests.py", "core/tools/store_disk_tests.py", "core/tools/store_journal_tests.py",
          "core/tools/gate_evaluator.py", "core/tools/gate_native_laws.py", "core/tools/sdk_package.py",
          "core/tools/aarch64.py", "core/tools/front_native.py", "core/tools/m1.py",
          "core/tools/store_crash_tests.py", "core/tools/observe_drive_tests.py",
          "core/tools/observe_model_tests.py", "core/tools/observe_tests.py",
          "//tools/buck2:runner_gates.py", "//tools/buck2:starlark_emit.py",
          "//tools/buck2:host_test_timing.py",
          "//tools/buck2:action_sizes_from_log.py", "//tools/buck2:cargo_units.py",
          "//tools/buck2:test_inputs.py", "//tools/buck2:rust_environment.py"] + std_inputs
         + [f"core/programs/runner/runner-front-{name}-law.hirsel"
            for name in ("h2", "h3", "route", "edge", "fairness", "row", "h3-early", "link")]
         + ["crates/hirsel-core-driver/src/test_eval.rs"]),
    ]
    for target, script, inputs in python_units:
        files_env = perf_test_git if target == "test-perf-nightly" else exporter if product[0] in inputs else {}
        out.append("\n" + call("hirsel_script_test", name=target, script=script, data=inputs, files_env=files_env))
    workflow_tools = ["tools/check_workflows.py", "tools/check_ci_reach.py", "tools/ci/cadence.py", "tools/ci/tiers.py"]
    out.append("\n" + call("hirsel_script_test", name="test-check-workflows", script="tools/test_check_workflows.py",
                           data=Raw('glob([".github/workflows/*.yml", ".github/workflows/*.yaml"]) + '
                                    + starlark(workflow_tools))))
    out.append("\n" + call("hirsel_script_test", name="test-ci-cadence", script="tools/ci/test_cadence.py", needs_llvm=False,
                           data=["tools/ci/cadence.py", "tools/ci/tiers.py"],
                           files_env={"HIRSEL_TEST_GIT": "//tools/buck2/native-toolchain:git"}))
    out.append("\n" + call("hirsel_script_test", name="test-rust-mutants", script="tools/test_rust_mutants.py", needs_llvm=False,
                           data=["tools/rust_mutants.py",
                                 "crates/hirsel-rt-host/src/os_tls/cache.rs",
                                 "crates/hirsel-guard/src/admission/budget.rs",
                                 "crates/hirsel-code/src/slot.rs",
                                 "crates/hirsel-client-tap/src/lib.rs",
                                 "crates/hirsel-core-ir/src/ir/residue/domain.rs"]))
    out.append("\n" + call("hirsel_script_test", name="test-hirsel-mutants", script="tools/test_hirsel_mutants.py", needs_llvm=False,
                           data=["tools/hirsel_mutants.py", "core/programs/store/store-tiered-cache.hirsel"]))
    out.append("\n" + call("hirsel_script_test", name="test-darwin-sdk-symbols", script="tools/tests/darwin_symbol_laws.py", needs_llvm=False,
                           data=["//tools/buck2/native-toolchain:darwin_symbols.py", "//tools/buck2/native-toolchain:link-kit-source",
                                 "tools/native-toolchain/apple-targets.json", "tools/native-toolchain/system-libraries.json", "tools/native-toolchain/native.lock.json",
                                 "tools/native-toolchain/darwin/libSystem.symbols", "tools/native-toolchain/darwin/Security.symbols"],
                           files_env={"HIRSEL_ZIG_TBD": "//tools/buck2/native-toolchain:link-kit-libSystem-tbd",
                                      "HIRSEL_YAML_WHEEL": "//tools/buck2/native-toolchain:sdk-yaml"}))
    out.append("\n" + call("hirsel_script_test", name="test-install-cargo-toolchain",
                           script="tools/tests/install_cargo_toolchain.py", needs_llvm=False,
                           files_env=exporter,
                           data=Raw('glob(["tools/native-toolchain/darwin/*", "core/programs/*/hirsel.hcfg"]) + ' + repr([
                               "tools/install-cargo-toolchain.sh", "core/programs/toolchain-packages.hcfg", "//tools/toolchain-dist:compute_smoke.py",
                               "//tools/toolchain-dist:toolchain_programs.py",
                               "//tools/toolchain-dist:darwin_host.py", "//tools/toolchain-dist:darwin_foreign.py",
                               "//tools/buck2:apple_records.py", "//tools/buck2:generated.py",
                               "//tools/buck2/native-toolchain:link-kit-source",
                               "tools/native-toolchain/system-libraries.json", "tools/native-toolchain/apple-targets.json", "tools/native-toolchain/llvm-23.lock",
                               *product,
                           ]))))
    out.append("\n" + call("hirsel_script_test", name="test-doc-constants-self-test",
                           script="tools/doc_constants.py", args=["--self-test"],
                           data=Raw('glob(["core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/store/*.md"])'),
                           needs_llvm=False))
    out.append("\n" + call("hirsel_script_test", name="test-release-canary",
                            script="//tools/toolchain-dist:test_canary.py", needs_llvm=False,
                            files_env={"HIRSEL_TEST_GIT": "//tools/buck2/native-toolchain:git"},
                            data=["//tools/toolchain-dist:canary", "//tools/toolchain-dist:linux_cut.py",
                                  "//tools/toolchain-dist:release_record.py", "//tools/toolchain-dist:release_version.py",
                                  "//tools/toolchain-dist:product.py", "//tools/toolchain-dist:hcfg.py",
                                  "deploy/toolchain-canary/hirsel-canary.service", "deploy/toolchain-canary/hirsel-canary.timer"]))
    out.append("\n" + call("hirsel_script_test", name="test-verified-figments-kit",
                            script="//tools/toolchain-dist:test_verified_kit.py", needs_llvm=False,
                            data=["//tools/toolchain-dist:verified_kit.py"]))
    out.append("\n" + call("hirsel_script_test", name="test-toolchain-build-record",
                            script="//tools/toolchain-dist:test_build.py", needs_llvm=False,
                            data=["//tools/toolchain-dist:" + path for path in (
                                "build", "compute_smoke.py", "hcfg.py", "notices.py", "product.py",
                                "release_version.py", "version_stamp.py")]))
    out.append("\n" + call("hirsel_script_test", name="test-release-catalog",
                            script="//tools/toolchain-dist:test_catalog.py",
                            data=product + ["//tools/toolchain-dist:catalog", "//tools/toolchain-dist:sign-release",
                                  "//tools/toolchain-dist:canary", "//tools/toolchain-dist:linux_cut.py",
                                  "//tools/toolchain-dist:release_version.py",
                                  "//tools/toolchain-dist:release_record.py", "//tools/toolchain-dist:fixtures/synthetic_releases.py",
                                  "tools/native-toolchain/apple-targets.json",
                                  "crates/hirsel-distribution/src/statements/fixtures/corpus.json"],
                            files_env={**exporter, "HIRSEL_RELEASE_TOOL": "//:hirsel-distribution-bin-hirsel-release"},
                            needs_llvm=False))
    out.append("\n" + call("hirsel_script_test", name="test-board-history", script="tools/tests/test_board_history.py",
                            args=["BoardHistoryTest"],
                            data=["tools/perf_board/build_diagnostics.py", "core/tools/law_report.py",
                                  "//tools/buck2:event_logs.py", "tools/perf_sr.py",
                                  "bench/awfy/sr_perf_fixture.py"] + perf_feed + check_jobs,
                            needs_llvm=False))
    out.append("\n" + call("hirsel_script_test", name="test-perf-board-ranking",
                           script="tools/tests/test_board_history.py", args=["PerfBoardRankingTest"],
                           data=perf_page, needs_llvm=False))
    # These tests still use host services or a host checkout. List their
    # source and fixture inputs independently of the host launcher's bind.
    event_log_source = "//tools/buck2:event_logs.py"
    source_checks = ["tools/check_file_lengths.py", "tools/file_length_ratchet.json"]
    vopr = Raw('glob(["core/tools/*.py", "core/tools/*.json", "core/programs/**/*.hirsel", '
               '"core/programs/**/*.hcfg", "core/programs/**/*.lock", "core/core/**", "core/std/**", "core/vendor/**", '
               '"tools/perf_board/*.py"]) + ["tools/nightly-vopr.sh", "tools/sim-campaign", '
               '"tools/loopback_peer.py", "tools/boat-dispatch", "//tools/toolchain-dist:hcfg.py", "core/tools/sim_campaign.py"]')
    arena = Raw('glob(["core/langarena/**/*.py", "core/langarena/**/*.rs", "core/langarena/**/*.hirsel", '
                '"core/langarena/**/*.toml", "core/langarena/**/*.lock", "core/tools/*.py", "core/tools/*.json", '
                '"core/core/**", "core/std/**"]) + ["tools/capped", "//tools/toolchain-dist:hcfg.py"]')
    awfy_fixtures = Raw('glob(["bench/**/*.py", "bench/**/*.json", "bench/**/*.toml", "bench/**/*.hirsel", '
                        '"bench/**/*.hcfg", "bench/**/*.goose", "bench/**/*.rs", "core/tools/*.py", '
                        '"core/tools/*.json", "core/core/**", "core/std/**", "core/programs/**/*.hcfg", '
                        '"tools/perf_board/*.py", "tools/perf_schedule*.py"])'
                        ' + ["tools/perf-schedule", "tools/capped", "tools/boat-dispatch", '
                        '"tools/perf_core_lease.py", "tools/perf_board_transport.py", "tools/perf_board_guest.py", '
                        '"tools/perf_producer.py", "tools/perf-board", "//tools/toolchain-dist:hcfg.py", "core/std/hirsel.hcfg"]')
    store_transfer = Raw('glob(["bench/store-transfer/*.py", "bench/store-transfer/*.hirsel", "bench/store-transfer/*.c", '
                         '"bench/store-transfer/*.hcfg", "bench/store-transfer/*.ts", "core/core/**", "core/std/**", '
                         '"core/tools/*.py", "core/programs/**/*.hirsel", "core/programs/**/*.hcfg"]) '
                         '+ ["core/tools/law_board.py", "tools/loopback_peer.py", '
                         '"crates/hirsel-sdk/client/tests/packed-counts.json"]')
    for target, script, data in [
        ("test-capped", "tools/tests/capped.py",
         ["tools/capped", "core/tools/timing_shield.py", "core/tools/bench_cpus.py", "bench/wire/Cargo.toml"]),
        ("test-event-logs", "tools/tests/event_logs.py", [event_log_source]),
        ("test-fmt-checkers", "tools/tests/fmt_checkers.py",
         ["tools/check_agent_docs.py", "tools/check_doc_refs.py", "tools/check_repo_hygiene.py", "tools/check_spec_narration.py",
          "tools/check_workflows.py", "tools/doc_gate.py", "tools/doc_constants.py", "tools/sanitizers/run.py"]),
        ("test-check-file-lengths", "tools/test_check_file_lengths.py", source_checks),
        ("test-check-bug-classes", "tools/test_check_bug_classes.py",
         ["tools/check_bug_classes.py", "tools/bug_class_baseline.tsv"]),
        ("test-check-boundaries", "tools/test_check_boundaries.py", ["tools/check_boundaries.py", *source_checks]),
        ("test-ignored-tests", "tools/tests/ignored_tests.py", ["tools/check_test_runners.py", event_log_source]),
        ("test-vopr-failure-groups", "core/tools/test_vopr_failure_groups.py", vopr),
        ("test-vopr-nightly-receipt", "core/tools/test_vopr_nightly_receipt.py", vopr),
        ("test-place-density-dispatch", "tools/tests/test_place_density_dispatch.py",
         Raw('glob(["tools/perf_board/*.py", "bench/place-density/**", "core/tools/*.py"]) + ' +
             starlark(list(dict.fromkeys(perf_page + perf_scheduler))))),
        ("test-store-cross-build", "core/tools/test_store_cross_build.py", vopr),
        ("test-store-ace", "core/tools/test_store_ace.py", vopr),
        ("test-board-build-diagnostics", "tools/tests/test_board_build_diagnostics.py", awfy_fixtures),
        ("test-driver-acceptance-harness", "tools/tests/test_driver_acceptance_harness.py",
         ["tools/tests/driver_acceptance_harness.py"]),
        ("test-hot-files", "tools/tests/hot_files.py",
         [".gitattributes", "tools/check-hot-files", "//tools/buck2:merging.py", "//tools/buck2:fmt.py",
          "//tools/buck2:gate_paths.py"]),
        ("bench-awfy-measure", "bench/awfy/test_measure.py", awfy_fixtures),
        ("bench-awfy-receipt", "bench/awfy/test_receipt.py", awfy_fixtures),
        ("bench-awfy-weekly", "bench/awfy/test_weekly.py", awfy_fixtures),
        ("bench-store-transfer-producer", "bench/store-transfer/test_producer.py", store_transfer),
        ("test-langarena", "core/langarena/test_run.py", arena),
        ("test-langarena-peak", "core/langarena/layout/test_peak.py", ["core/langarena/layout/peak.py"]),
        ("test-langarena-service-build", "core/langarena/layout/test_service_build.py", arena),
    ]:
        out.append("\n" + call("hirsel_script_test", name=target, script=script, host=True, data=data))
    out.append("\n" + call("hirsel_script_test", name="bench-http-services", script="bench/http/test_services.py",
                            data=["bench/http/services.py", "bench/http/b1.py", "bench/http/allocations.py"],
                            needs_llvm=False))
    out.append("\n" + call("hirsel_script_test", name="bench-micro-http-instructions", script="bench/micro/http/test_instructions.py",
                            data=Raw('glob(["bench/micro/http/**"])')))
