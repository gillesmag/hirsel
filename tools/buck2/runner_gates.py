"""Build targets for the Runner contract and wire checks."""

from starlark_emit import Raw, call


# A build of a core/programs member resolves the whole workspace: every member's
# manifest and listed sources, and the lock.
WORKSPACE = '"core/programs/hirsel.hcfg", "core/programs/hirsel.lock", "core/programs/hirsel.test.lock", "core/programs/**/hirsel.hcfg", "core/programs/**/*.hirsel"'

RUNNER_BASE_DATA = (
    'glob(["core/core/**", "core/std/**", "core/programs/hirsel.lock", "core/programs/hirsel.test.lock", '
    '"core/programs/explore/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", '
    '"core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", '
    '"core/programs/runner/tests/*.hirsel", "core/programs/platform/*.hirsel", "core/programs/store-crash/*.hirsel", '
    '"core/programs/jwtbind/*.hirsel", "crates/hirsel-core-rt/include/**"]) + ["core/tools/runner_host_laws.py", "core/tools/store_r6.py", '
    '"core/tools/frame_vectors.py", "core/tools/runner_host.py", "core/tools/operator_fixture.py", "core/tools/runner_rest.py", '
    '"core/programs/hirsel.hcfg", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", '
    '"core/programs/platform/hirsel.hcfg", "core/programs/store-crash/hirsel.hcfg", "core/programs/jwtbind/hirsel.hcfg", '
    '"core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", '
    '"core/tools/store_tests.py", "core/tools/runner_count.c", "core/tools/store_crash_tests.py", '
    '"core/tools/runner_crash.c", "core/tools/fault_fixture.h", "core/tools/case_progress.py"]'
)
RUNNER_R0_DATA = RUNNER_BASE_DATA + ' + ["core/programs/runner/frame-vectors.json", "core/tools/runner_mark.c", "core/tools/store_crash.c"]'
RUNNER_PLACES_ENV = {
    "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
    "HIRSEL_RUNNER_TEST_INSTALL": "//:runner-places-test-install",
}

# Split specs: (name, part, backends, host, need_compiler, need_eval, files_env, extra_args)
RUNNER_R0_SPLITS = (
    ("core-runner-r0-eval-session", "r0-eval-session", (), False, True, True, {}, ()),
    ("core-runner-r0-eval-laws", "r0-eval-laws", (), False, False, True, {}, ()),
    ("core-runner-r0-eval-l12", "r0-eval-l12", (), False, False, True, {}, ()),
    ("core-runner-r0-eval-l10", "r0-eval-l10", (), False, False, True, {}, ()),
    *(
        (f"core-runner-r0-l12-{sub}-{eng}", f"r0-l12-{sub}", (eng,), False, True, True,
         {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"}, ())
        for sub in ("shared", "fresh")
        for eng in ("cranelift", "llvm")
    ),
    ("core-runner-r0-p19-cranelift", "r0-p19", ("cranelift",), False, True, False,
     {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"}, ()),
    *(
        (f"core-runner-r0-p19-{sub}-llvm", f"r0-p19-{sub}", ("llvm",), False, True, False,
         {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"}, ())
        for sub in ("shared", "fresh")
    ),
    *(
        (f"core-runner-r0-rss-{eng}", "r0-rss", (eng,), False, True, False,
         {"HIRSEL_CORE_RT_OBSERVED_ARCHIVES": "//:hirsel-core-rt-observed-archives"}, ())
        for eng in ("cranelift", "llvm")
    ),
    *(
        (f"core-runner-r0-l20-{sub}-{eng}", f"r0-l20-{sub}", (eng,), False, True, False,
         {"HIRSEL_CORE_RT_OBSERVED_ARCHIVES": "//:hirsel-core-rt-observed-archives"}, ())
        for sub in ("cover", "tail")
        for eng in ("cranelift", "llvm")
    ),
    *(
        (f"core-runner-r0-crash-{sub}-{eng}", f"r0-crash-{sub}", (eng,), True, True, False,
         {"HIRSEL_STORE_CRASH_RUNTIME": "//:core-store-crash-runtime"}, ())
        for sub in ("cross", "order")
        for eng in ("cranelift", "llvm")
    ),
)

RUNNER_HUNG_ENV = {
    "HIRSEL_RUNNER_HUNG_RUNTIME": "//:core-runner-hung-runtime",
    "HIRSEL_FAULT_TEST_COMPILER": "//:hirsel-cli-fault-laws",
    "HIRSEL_FAULT_LINK_KIT": "//tools/buck2/native-toolchain:kit",
    "HIRSEL_FAULT_PLACES_HARNESS": "//:toolchain-helpers[places_harness]",
}

RUNNER_R1_SPLITS = (
    ("core-runner-r1-admission-state", "r1-admission-state", (), False, True, True, {}, ()),
    ("core-runner-r1-admission-durable", "r1-admission-durable", (), False, False, True, {}, ()),
    ("core-runner-r1-admission-args", "r1-admission-args", (), False, False, True, {}, ()),
    ("core-runner-r1-admission-release", "r1-admission-release", (), False, False, True, {}, ()),
    ("core-runner-r1-subs-a", "r1-subs-a", (), False, False, True, {}, ()),
    ("core-runner-r1-subs-b", "r1-subs-b", (), False, False, True, {}, ()),
    *(
        (f"core-runner-{part}", part, (), False, False, True, {}, ())
        for part in (*(f"r1-calls-eval-{i}" for i in range(1, 9)),
                     "r1-calls-eval-refusals", "r1-calls-eval-charge")
    ),
    ("core-runner-r1-calls-persistent", "r1-calls-persistent", ("evaluator", "cranelift"), True, False, True,
     RUNNER_PLACES_ENV, ()),
    ("core-runner-r1-calls-counts-cranelift", "r1-calls-counts", ("cranelift",), False, False, False,
     {**RUNNER_PLACES_ENV, **RUNNER_HUNG_ENV}, ()),
    *(
        (f"core-runner-r1-calls-{slug}-llvm", "r1-calls-counts", ("llvm",), False, False, False,
         {**RUNNER_PLACES_ENV, **(RUNNER_HUNG_ENV if slug == "deadline-hung" else {})},
         ("--case", law))
        for slug, law in (("runs-once", "calls_runs_once"), ("deadline-hung", "calls_deadline_hung"))
    ),
    ("core-runner-r1-calls-placement-cranelift", "r1-calls-placement", ("cranelift",), True, False, False,
     RUNNER_PLACES_ENV, ()),
    *(
        (f"core-runner-r1-calls-{slug}-llvm", "r1-calls-placement", ("llvm",), True, False, False,
         RUNNER_PLACES_ENV,
         ("--case", law))
        for slug, law in (("ready", "ready_after_activation"), ("lag", "lag_window"))
    ),
    *(
        (f"core-runner-r1-idle-stop-{eng}", "idle-stop-core", (eng,), True, False, False,
         RUNNER_PLACES_ENV, ())
        for eng in ("cranelift", "llvm")
    ),
    *(
        (f"core-runner-r1-wake-report-{eng}", "wake-report", (eng,), True, True, False,
         {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"}, ())
        for eng in ("cranelift", "llvm")
    ),
    *(
        (f"core-runner-r1-{part}-{eng}", part, (eng,), True, True, False,
         {"HIRSEL_STORE_CRASH_RUNTIME": "//:core-store-crash-runtime"}, ())
        for part in ("deadline", "activation", "l61-staged", "l61-events", "l61-sessions")
        for eng in ("cranelift", "llvm")
    ),
    *(
        (f"core-runner-r1-{part}-{eng}", part, (eng,), True, True, False,
         {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"}, ())
        for part in ("rc1-secret", "rc1-jwt")
        for eng in ("cranelift", "llvm")
    ),
)


# The Runner Front's laws (NW-FR3) through `hirsel test`: a leaf per law file and engine (none
# where no law of the file is left for that engine: each is in a group, or on the evaluator takes a
# grant outside runner_rest.EVALUATOR_GRANTS) and one per runner_rest.FRONT_GROUPS group. The
# evaluator threads groups are known reds, never in the pull-request step.
# tools/tests/runner_partition.py checks these tables against runner_rest.
FRONT_FILES = ("h2", "h3", "route", "edge", "fairness", "row", "h3-early", "link")
FRONT_FILE_LEAVES = tuple((name, "cranelift") for name in FRONT_FILES) + tuple(
    (name, "evaluator") for name in FRONT_FILES)
FRONT_GROUP_LEAVES = (("h3", "threads", "evaluator"), ("edge", "threads", "evaluator"),
                      ("edge", "idle", "evaluator"), ("edge", "idle", "cranelift"))
RUNNER_FRONT_DATA = (
    'glob(["core/core/**", "core/std/**", "core/programs/runner/**", "crates/hirsel-core-rt/include/**", ' + WORKSPACE
    + ']) + ["core/tools/runner_host_laws.py", "core/tools/store_r6.py", "core/tools/frame_vectors.py", "core/tools/runner_host.py", '
    '"core/tools/operator_fixture.py", "core/tools/runner_rest.py", "core/tools/std_native.py", '
    '"core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", '
    '"core/tools/store_tests.py", "core/tools/store_crash_tests.py", "core/tools/case_progress.py"]'
)
_FRONT_ENV = {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"}
# Native route laws launch Places, so they run the installation that ships the places harness.
_FRONT_PLACES = frozenset({("route", "cranelift")})
RUNNER_FRONT_SPLITS = (
    *((f"core-runner-front-{name}-{eng}", f"front-{name}", (eng,), True, (name, eng) not in _FRONT_PLACES, False,
       RUNNER_PLACES_ENV if (name, eng) in _FRONT_PLACES else _FRONT_ENV, ())
      for name, eng in FRONT_FILE_LEAVES),
    *((f"core-runner-front-{name}-{group}-{eng}", f"front-{name}-{group}", (eng,), True, True, False, _FRONT_ENV, ())
      for name, group, eng in FRONT_GROUP_LEAVES),
)


def _emit_runner_splits(out, splits, data_expr):
    for name, part, backends, host, need_compiler, need_eval, files_env, extra_args in splits:
        args = []
        bin_exes = {}
        if need_compiler:
            args += ["--compiler", f"buck-out/tmp/cargo-bin-exe/{name}/hirsel"]
            bin_exes["hirsel"] = "//:hirsel-cli-bin-hirsel"
        if need_eval:
            args += ["--evaluator", f"buck-out/tmp/cargo-bin-exe/{name}/hirsel-core-contract-eval"]
            bin_exes["hirsel-core-contract-eval"] = "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"
        args += ["--part", part]
        for backend in backends:
            args += ["--backend", backend]
        args += list(extra_args)
        kwargs = {"host": True} if host else {}
        if files_env:
            kwargs["files_env"] = files_env
        out.append("\n" + call("hirsel_script_test", name=name, script="core/tools/runner_tests.py",
                               args=args, bin_exes=bin_exes, data=Raw(data_expr), **kwargs))


def runner_gates(out):
    # The runner and store archives and every toolchain package they bind (ToolchainPackageInfo
    # closure), so a new binding reaches the audit's installed toolchain without a hand list.
    out.append("\n" + call("hirsel_toolchain_packages", name="runner-backing-packages",
                            packages=["//:toolchain-package-runner", "//:toolchain-package-store"]))
    out.append("\n" + call("hirsel_script_test", name="core-runner-backing-authority",
                            script="core/tools/runner_backing_authority.py",
                            files_env={"HIRSEL_BACKING_COMPILER": "//:hirsel-cli-bin-hirsel",
                                       "HIRSEL_BACKING_PACKAGES": "//:runner-backing-packages"},
                            data=["core/programs/runner/tests/backing_authority.hirsel",
                                  "bench/place-density/hirsel.hcfg", "bench/place-density/main.hirsel"]))
    out.append("\n" + call("hirsel_script_test", name="core-sdk-recovery", script="core/tools/sdk_recovery.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-sdk-recovery/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-sdk-recovery/node"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/client*.mjs", "core/programs/runner/tests/client_recovery_place.hirsel", "crates/hirsel-sdk/client/*.ts", "crates/hirsel-sdk/client/*.js", "crates/hirsel-sdk/client/protocol/**"]) + ["crates/hirsel-sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    out.append("\n" + call("hirsel_script_test", name="core-room-client-parity", script="core/tools/sdk_room.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-room-client-parity/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-room-client-parity/node"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_SDK_TYPESCRIPT": "//tools/buck2:sdk-typescript"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/**/*.hirsel"]) + ["core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/programs/runner/tests/client_room.mjs", "core/programs/runner/tests/client_room.ts", "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py", "crates/hirsel-sdk/client/package.json"]')))
    # The client conformance corpus: Runner sessions checked against the Store, replayed into
    # the TypeScript client, then each recovery control, which the corpus must reject.
    out.append("\n" + call("hirsel_script_test", name="core-client-corpus", script="core/tools/client_corpus.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-client-corpus/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-client-corpus/node", "--check", "--control", "all"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/**", "crates/hirsel-sdk/client/*.ts", "crates/hirsel-sdk/client/*.js", "crates/hirsel-sdk/client/protocol/**"]) + ["crates/hirsel-sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "docs/spec/CLIENT-SPEC.md", "core/programs/runner/frame-schema.bin", "core/tools/store_tests.py", "core/tools/client_corpus.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    # The Rust port: the kernel and Place crates `hirsel sdk rust-remote` publishes, compiled by
    # plain rustc, run the same corpus against a real Runner, plain and with Tap.
    out.append("\n" + call("hirsel_script_test", name="core-client-corpus-rust", script="core/tools/client_corpus.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-client-corpus-rust/hirsel", "--rust",
                                  "--frames", "240", "--frame-seconds", "1"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_ARCHIVE_RUST": "toolchains//:test-rustc"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/**", "crates/hirsel-client/src/**", "crates/hirsel-sdk/client/protocol/**"]) + ["crates/hirsel-sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "docs/spec/CLIENT-SPEC.md", "core/programs/runner/frame-schema.bin", "core/tools/store_tests.py", "core/tools/client_corpus.py", "core/tools/frame_timing.py", "core/tools/client_erasure.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    out.append("\n" + call("hirsel_script_test", name="core-runner-frame-schema", script="core/tools/frame_schema.py",
                            production=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-runner-frame-schema/hirsel", "--check"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel"]) + ["crates/hirsel-sdk/client/package.json", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/programs/runner/frame-schema.bin", "core/tools/store_tests.py", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "core/tools/case_progress.py", "tools/loopback_peer.py"]')))
    # Runner laws that launch Places need the helper in the compiler installation.
    out.append("\n" + call("genrule", name="runner-places-test-install", out="install", remote=True,
                            cmd='mkdir -p "$OUT/libexec/hirsel" && '
                            'tar -m -C "$OUT" -xf "$(location //:hirsel-toolchain-base)" && '
                            'cp "$(location //:toolchain-helpers[places_harness])/places_harness" "$OUT/libexec/hirsel/"'))
    # R1 exercises durable calls, runs-once and store refusal across the evaluator
    # and native engines. R0 includes crash cuts and memory retention laws.
    # Both split into <=5 min sub-targets, with pure evaluator/non-Dir parts on RE.
    _emit_runner_splits(out, RUNNER_R1_SPLITS, RUNNER_BASE_DATA)
    _emit_runner_splits(out, RUNNER_R0_SPLITS, RUNNER_R0_DATA)
    _emit_runner_splits(out, RUNNER_FRONT_SPLITS, RUNNER_FRONT_DATA)
    out.append("\n" + call("hirsel_script_test", name="core-runner-wire", script="core/tools/runner_tests.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-runner-wire/hirsel",
                                  "--evaluator", "buck-out/tmp/cargo-bin-exe/core-runner-wire/hirsel-core-contract-eval", "--part", "wire"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "hirsel-core-contract-eval": "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_WIRE_FAULT_INSTALL": "//:place-fault-install"},
                            data=Raw('glob(["core/core/**", "core/std/**", "crates/hirsel-core-rt/include/**", ' + WORKSPACE + ']) + ["core/tools/runner_host_laws.py", "core/tools/store_r6.py", "core/tools/frame_vectors.py", "core/tools/runner_host.py", "core/tools/operator_fixture.py", "core/tools/runner_rest.py", "core/programs/runner/frame-vectors.json", "core/tools/std_native.py", "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/tools/store_tests.py", "core/tools/store_crash_tests.py", "tools/tests/wire_build.py", "tools/tests/wire_admission.py", "tools/tests/wire_migration.py", "tools/tests/wire_wsock.py", "tools/tests/wire_process.py"] + ["core/tools/case_progress.py"]')))
    # The wire fixtures (core/programs/wire) and their loopback checks.
    out.append("\n" + call("hirsel_script_test", name="core-wire-fixtures", script="tools/tests/wire_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-wire-fixtures/hirsel"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_WIRE_FAULT_INSTALL": "//:place-fault-install"},
                            data=Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + ']) + ["tools/tests/wire_gate.py", "tools/tests/wire_build.py", "tools/tests/wire_wsock.py", "tools/tests/wire_finish.py", "tools/tests/wire_admission.py", "tools/tests/wire_migration.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
    # Dev watches an installed package through an edit on the same subscription.
    out.append("\n" + call("hirsel_script_test", name="core-wire-dev-subscription", script="tools/tests/wire_gate.py",
                            host=True,
                            args=["--case", "cli_dev_restores_subscription"],
                            files_env={"HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
                                       "HIRSEL_PLACE_TEST_HOST": "//:toolchain-helpers[platform_main]"},
                            data=["core/programs/wire/dev.hirsel", "core/programs/runner/fixtures/ingress.hirsel",
                                  "tools/tests/wire_admission.py", "tools/tests/wire_migration.py",
                                  "tools/tests/wire_wsock.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]))
    # The pinned Autobahn fuzzingclient (Docker), sections 1-7 and 9, against the LLVM echo:
    # every case OK or INFORMATIONAL on behavior and close.
    out.append("\n" + call("hirsel_script_test", name="core-wire-autobahn", script="tools/tests/wire_autobahn.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-wire-autobahn/hirsel"],
                            # The script enters a Docker anchor's loopback-only namespace itself.
                            extra_env={"HIRSEL_TEST_OWNS_NETNS": "1"},
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + ']) + ["tools/tests/wire_autobahn.py", "tools/tests/wire_build.py", "tools/tests/wire_wsock.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
    # The checkbox wire laws: bit_order_msb and unchecked_u32_arg each turn their case red,
    # then HEAD passes every case against its expected board bytes.
    out.append("\n" + call("hirsel_script_test", name="core-checkbox-wire", script="tools/tests/checkbox_wire.py",
                            host=True, native_tools=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-checkbox-wire/hirsel",
                                  "--node", "buck-out/tmp/cargo-bin-exe/core-checkbox-wire/node"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel",
                                      "node": "//tools/buck2:sdk-node[bin/node]"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/programs/runner/tests/client*.mjs", "crates/hirsel-sdk/client/*.ts", "crates/hirsel-sdk/client/*.js", "crates/hirsel-sdk/client/protocol/**", ' + WORKSPACE + ']) + ["crates/hirsel-sdk/client/package.json", "core/programs/checkbox/qualify.py", "core/programs/checkbox/wire-laws.mjs", "tools/tests/checkbox_wire.py", "tools/tests/library_root.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
    # The Edge Front's HTTP/2 path under h2spec --strict (pinned in the script):
    # 147 executed, 145 pass + 2 exact upstream h2spec 2.6.0 hardcoded-4096 bugs.
    out.append("\n" + call("hirsel_script_test", name="core-h2spec", script="tools/tests/h2spec_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-h2spec/hirsel"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_H2SPEC": "//tools/buck2:h2spec[h2spec]"},
                            data=Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + ']) + ["tools/tests/h2spec_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
    # The Edge Front's HTTP/3 path under h3spec 0.1.15 (//tools/buck2:h3spec): every case but the
    # real reds executes, all pass except the exact upstream h3spec bugs. Each real red is its own
    # //:core-h3spec-<slug> target, run alone, with a tools/ci/known-reds.toml entry.
    h3spec_data = Raw('glob(["core/core/**", "core/std/**", ' + WORKSPACE + '], exclude = ["core/std/tests/**"]) + ["tools/tests/h3spec_gate.py", "tools/tests/qns_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py", "//tools/toolchain-dist:hcfg.py"]')
    for name, red in [("core-h3spec", None)] + [("core-h3spec-" + slug, slug) for slug in ()]:
        out.append("\n" + call("hirsel_script_test", name=name, script="tools/tests/h3spec_gate.py",
                                host=True,
                                args=["--compiler", f"buck-out/tmp/cargo-bin-exe/{name}/hirsel"] + (["--red", red] if red else []),
                                bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                                files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                           "HIRSEL_H3SPEC": "//tools/buck2:h3spec"},
                                data=h3spec_data))
    # deploy/front: its package laws, the control-socket E2E and the driver's real-SIGHUP law.
    out.append("\n" + call("hirsel_script_test", name="core-deploy-front", script="tools/tests/front_gate.py",
                            host=True,
                            files_env={"HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
                                       "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_FRONT_DRIVER_TESTS": "//:hirsel-core-driver-unittest-harness"},
                            data=Raw('glob(["deploy/front/**", "core/core/**"]) + ["crates/hirsel-core-driver/Cargo.toml", "tools/tests/front_gate.py"]')))
    # QUIC/HTTP/3 interop runner gate: runner.serve_edge_h3 (`http3`) + QUIC hq-interop cases.
    out.append("\n" + call("hirsel_script_test", name="core-qns-prep", script="tools/tests/qns_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-qns-prep/hirsel", "--mode", "prep"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_QNS_H3_SRC": "//tools/buck2:qns-h3-src",
                                       "HIRSEL_QNS_QUIC_SRC": "//tools/buck2:qns-quic-src",
                                       "HIRSEL_QNS_BITPACK_SRC": "//tools/buck2:qns-bitpack-src"},
                            data=Raw('glob(["core/core/**", "core/std/**", "tools/qns/**", ' + WORKSPACE + '], exclude = ["core/std/tests/**"]) + ["tools/tests/qns_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py", "//tools/toolchain-dist:hcfg.py"]')))
    out.append("\n" + call("hirsel_script_test", name="ingress-front", script="tools/tests/ingress_front.py",
                            host=True, args=[
                                "--only", "edge_feed_follows_catalog",
                                "--compiler", "buck-out/tmp/cargo-bin-exe/ingress-front/hirsel",
                            ],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
                                       "HIRSEL_QNS_H3_SRC": "//tools/buck2:qns-h3-src",
                                       "HIRSEL_QNS_QUIC_SRC": "//tools/buck2:qns-quic-src",
                                       "HIRSEL_QNS_BITPACK_SRC": "//tools/buck2:qns-bitpack-src",
                                       "HIRSEL_TOOLCHAIN_BUNDLE": "//:hirsel-toolchain"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/vendor/**", "tools/qns/**", '
                                     '"tools/tests/fixtures/store-recovery-release/*", ' + WORKSPACE
                                     + '], exclude = ["core/std/tests/**"]) + ' + repr([
                                         "crates/hirsel-cli-launcher/src/launcher/fixtures/socket_activation.py",
                                         "core/tools/operator_fixture.py", "tools/tests/fleet_deploy_delivery.py",
                                         "tools/tests/store_object_server.py", "tools/tests/qns_gate.py",
                                         "tools/tests/wire_process.py", "tools/loopback_peer.py",
                                         "//tools/toolchain-dist:hcfg.py",
                                     ]))))
    # 168-ESM-module Edge Front latency gate prep check (preload + TLS/H2 + H3 asset serve).
    out.append("\n" + call("hirsel_script_test", name="core-edge-latency-prep", script="tools/tests/edge_latency_gate.py",
                            host=True,
                            args=["--compiler", "buck-out/tmp/cargo-bin-exe/core-edge-latency-prep/hirsel", "--mode", "prep"],
                            bin_exes={"hirsel": "//:hirsel-cli-bin-hirsel"},
                            files_env={"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
                            data=Raw('glob(["core/core/**", "core/std/**", "core/vendor/**", ' + WORKSPACE + '], exclude = ["core/std/tests/**"]) + ["core/tools/http_assets.py", "core/tools/http_assets_js.py", "tools/tests/edge_latency_fixture.py", "tools/tests/edge_latency_gate.py", "tools/tests/wire_process.py", "tools/loopback_peer.py"]')))
