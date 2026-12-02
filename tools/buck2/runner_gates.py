"""Build targets for the Runner contract and wire checks."""

from starlark_emit import Raw, call


# A build of a core/programs member resolves the whole workspace: every member's
# manifest and listed sources, and the lock.
WORKSPACE = '"core/programs/hirsel.hcfg", "core/programs/hirsel.lock", "core/programs/**/hirsel.hcfg", "core/programs/**/*.hirsel"'


def runner_gates(out):
    out.append("\n" + call("hirsel_script_test", name="core-runner-backing-authority",
                            script="core/tools/runner_backing_authority.py",
                            files_env={"HIRSEL_BACKING_COMPILER": "//:hirsel-cli-bin-hirsel",
                                       "HIRSEL_BACKING_RUNNER": "//:toolchain-package-runner",
                                       "HIRSEL_BACKING_STORE": "//:toolchain-package-store"},
                            data=["core/programs/runner/tests/backing_authority.hirsel",
                                  "bench/place-density/hirsel.hcfg", "bench/place-density/main.hirsel"]))
    out.append("\n" + call("hirsel_script_test", name="core-sdk-recovery", script="core/tools/sdk_recovery.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-sdk-recovery/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-sdk-recovery/node"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/client*.mjs", "core/programs/runner/tests/client_recovery_place.hirsel", "sdk/client/*.ts", "sdk/client/*.js", "sdk/client/protocol/**"]) + ["sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    out.append("\n" + call("hirsel_script_test", name="core-room-client-parity", script="core/tools/sdk_room.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-room-client-parity/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-room-client-parity/node"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_SDK_TYPESCRIPT": "//tools/buck2:sdk-typescript"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/**/*.hirsel"]) + ["core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/programs/runner/tests/client_room.mjs", "core/programs/runner/tests/client_room.ts", "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py", "sdk/client/package.json"]')))
    # The client conformance corpus: Runner sessions checked against the Store, replayed into
    # the TypeScript client, then each recovery control, which the corpus must reject.
    out.append("\n" + call("hirsel_script_test", name="core-client-corpus", script="core/tools/client_corpus.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-client-corpus/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-client-corpus/node", "--check", "--control", "all"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/**", "sdk/client/*.ts", "sdk/client/*.js", "sdk/client/protocol/**"]) + ["sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "docs/spec/CLIENT-SPEC.md", "core/programs/runner/frame-schema.bin", "core/tools/store_tests.py", "core/tools/client_corpus.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    # The Rust port: the kernel and Place crates `hirsel sdk rust-remote` publishes, compiled by
    # plain rustc, run the same corpus against a real Runner, plain and with Tap.
    out.append("\n" + call("hirsel_script_test", name="core-client-corpus-rust", script="core/tools/client_corpus.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-client-corpus-rust/hirsel", "--rust",
                                  "--frames", "240", "--frame-seconds", "1"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_ARCHIVE_RUST": "toolchains//:test-rustc"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/**", "crates/hirsel-client/src/**", "sdk/client/protocol/**"]) + ["sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "docs/spec/CLIENT-SPEC.md", "core/programs/runner/frame-schema.bin", "core/tools/store_tests.py", "core/tools/client_corpus.py", "core/tools/client_erasure.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    out.append("\n" + call("hirsel_script_test", name="core-runner-frame-schema", script="core/tools/frame_schema.py",
                            production=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-runner-frame-schema/hirsel", "--check"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel"]) + ["sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/programs/runner/frame-schema.bin", "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    # R1 exercises durable calls, runs-once and store refusal across the evaluator
    # and native engines. R0 includes crash cuts.
    out.append("\n" + call("hirsel_script_test", name="core-runner-r1", script="core/tools/runner_tests.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-runner-r1/hirsel",
                                  "--evaluator", "buck-out/tmp/cargo-bin-exe/core-runner-r1/hirsel-core-contract-eval", "--part", "r1"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "hirsel-core-contract-eval": "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "//:core-scripted-runtime-pic",
                                       "HIRSEL_CORE_RT_OBSERVED_ARCHIVES": "//:hirsel-core-rt-observed-archives",
                                       "HIRSEL_STORE_CRASH_BRIDGE": "//:core-store-crash-provider[shared]"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/platform/*.hirsel", "core/programs/store-crash/*.hirsel", "core/programs/jwtbind/*.hirsel", "crates/hirsel-core-rt/include/**"]) + ["core/tools/runner_host_laws.py", "core/tools/frame_vectors.py", "core/tools/runner_host.py", "core/tools/operator_fixture.py", "core/tools/runner_rest.py", "core/programs/hirsel.hcfg", "core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/programs/platform/hirsel.hcfg", "core/programs/store-crash/hirsel.hcfg", "core/programs/jwtbind/hirsel.hcfg", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/tools/store_tests.py", "core/tools/runner_count.c", "core/tools/store_crash_tests.py", "core/tools/runner_crash.c"] + ["core/tools/case_progress.py"]')))
    out.append("\n" + call("hirsel_script_test", name="core-runner-r0", script="core/tools/runner_tests.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-runner-r0/hirsel",
                                  "--evaluator", "buck-out/tmp/cargo-bin-exe/core-runner-r0/hirsel-core-contract-eval", "--part", "r0"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "hirsel-core-contract-eval": "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_CORE_RT_OBSERVED_ARCHIVES": "//:hirsel-core-rt-observed-archives",
                                       "HIRSEL_STORE_CRASH_BRIDGE": "//:core-store-crash-provider[shared]"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/platform/*.hirsel", "core/programs/store-crash/*.hirsel", "core/programs/jwtbind/*.hirsel", "crates/hirsel-core-rt/include/**"]) + ["core/tools/runner_host_laws.py", "core/tools/frame_vectors.py", "core/tools/runner_host.py", "core/tools/operator_fixture.py", "core/tools/runner_rest.py", "core/programs/hirsel.hcfg", "core/programs/store/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/programs/platform/hirsel.hcfg", "core/programs/store-crash/hirsel.hcfg", "core/programs/jwtbind/hirsel.hcfg", "core/programs/runner/frame-vectors.json", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/tools/store_tests.py", "core/tools/runner_count.c", "core/tools/runner_mark.c", "core/tools/store_crash_tests.py", "core/tools/store_crash.c", "core/tools/runner_crash.c"] + ["core/tools/case_progress.py"]')))
    out.append("\n" + call("hirsel_script_test", name="core-runner-wire", script="core/tools/runner_tests.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-runner-wire/hirsel",
                                  "--evaluator", "buck-out/tmp/cargo-bin-exe/core-runner-wire/hirsel-core-contract-eval", "--part", "wire"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "hirsel-core-contract-eval": "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "crates/hirsel-core-rt/include/**", ' + WORKSPACE + ']) + ["core/tools/runner_host_laws.py", "core/tools/frame_vectors.py", "core/tools/runner_host.py", "core/tools/operator_fixture.py", "core/tools/runner_rest.py", "core/programs/runner/frame-vectors.json", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/tools/store_tests.py", "core/tools/store_crash_tests.py", "core/tools/std_socket.c", "tools/tests/wire_build.py", "tools/tests/wire_admission.py", "tools/tests/wire_migration.py", "tools/tests/wire_wsock.py", "tools/tests/wire_process.py"] + ["core/tools/case_progress.py"]')))
    # The wire fixtures (core/programs/wire) and their loopback checks.
    out.append("\n" + call("hirsel_script_test", name="core-wire-fixtures", script="tools/tests/wire_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-wire-fixtures/hirsel"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + ']) + ["tools/tests/wire_gate.py", "tools/tests/wire_build.py", "tools/tests/wire_wsock.py", "tools/tests/wire_finish.py", "tools/tests/wire_admission.py", "tools/tests/wire_migration.py", "tools/tests/wire_process.py", "tools/loopback_peer.py", "core/tools/std_socket.c"]')))
    # The Edge Front's HTTP/2 path under h2spec --strict (pinned in the script):
    # 147 executed, 145 pass + 2 exact upstream h2spec 2.6.0 hardcoded-4096 bugs.
    out.append("\n" + call("hirsel_script_test", name="core-h2spec", script="tools/tests/h2spec_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-h2spec/hirsel"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_H2SPEC": "//tools/buck2:h2spec[h2spec]"},
                            data=Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + ']) + ["tools/tests/h2spec_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
    # E-qns QUIC/HTTP/3 interop runner gate: live runner.serve_edge_h3 (`http3`) + QUIC hq-interop cases.
    out.append("\n" + call("hirsel_script_test", name="core-qns-prep", script="tools/tests/qns_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-qns-prep/hirsel", "--mode", "prep"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_QNS_H3_SRC": "//tools/buck2:qns-h3-src",
                                       "HIRSEL_QNS_QUIC_SRC": "//tools/buck2:qns-quic-src"},
                            data=Raw('glob(["core/core/**", "core/std/**", "tools/qns/**", ' + WORKSPACE + '], exclude = ["core/std/tests/**"]) + ["tools/tests/qns_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py", "//tools/toolchain-dist:hcfg.py"]')))
    # E-latency 168-ESM-module Edge Front latency gate prep check (A1 preload + TLS/H2 + H3 asset serve).
    out.append("\n" + call("hirsel_script_test", name="core-edge-latency-prep", script="tools/tests/edge_latency_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-edge-latency-prep/hirsel", "--mode", "prep"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + '], exclude = ["core/std/tests/**"]) + ["core/tools/http_assets.py", "core/tools/http_assets_js.py", "tools/tests/edge_latency_fixture.py", "tools/tests/edge_latency_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
