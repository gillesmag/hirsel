"""Repository inputs read by Rust test binaries at runtime."""

REVIEWED_HTTP1 = {"HIRSEL_REVIEWED_HTTP1": "//tools/decoder-fuzz:http1"}

FAULT_LAW_FILES = {
    "HIRSEL_PLACE_FAULT_INSTALL": "//:place-fault-install",
    "HIRSEL_DEV_FAULT_CACHE": "//:dev-fault-cache",
    "HIRSEL_DEV_FAULT_RUNTIME": "//:core-driver-fault-runtime-pic",
}

TEST_NATIVE_FILES = {
    "HIRSEL_FAULT_LINK_KIT": "//tools/buck2/native-toolchain:kit",
    "HIRSEL_PROVIDER_M3_RUNTIME": "//:core-provider-m3-runtime",
    "HIRSEL_RL8_RUNTIME": "//:core-rl8-runtime",
    "HIRSEL_LINK_TEST_AARCH64_RUNTIME": "//:hirsel-core-rt-archives[aarch64]",
    "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
    "HIRSEL_PROF_HELPER": "//:hirsel-prof-bin-hirsel-prof",
    "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "//:core-scripted-runtime-pic",
    "HIRSEL_RUNTIME_LAUNCHER": "//:hirsel-distribution-bin-hirsel-launcher",
    "HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
}

TEST_FILES_ENV = {
    "hirsel-check-tests-test-link": {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
    "hirsel-driver-tests-test-command": {
        "HIRSEL_CONFIG_EXPORTER": "//:hirsel-config-export-bin-hirsel-config-export",
        "HIRSEL_PANIC_FIXTURE": "//:panic-fixture",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
        "HIRSEL_PROF_HELPER": "//:hirsel-prof-bin-hirsel-prof",
        "HIRSEL_PLACE_TEST_PACKAGES": "//:place-starter-packages",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
    },
    "hirsel-driver-tests-test-native": {
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
    },
    "hirsel-driver-tests-test-record": {
        "HIRSEL_CORE_RT_SCRIPTED_RECORD_ARCHIVE": "//:core-scripted-record-runtime-pic",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
        "HIRSEL_CORE_RT_PROF_RECORD_ARCHIVE": "//:hirsel-core-rt-prof-record-archives[x86_64]",
    },
    "hirsel-core-program-tests-test-native_differential": {
        "HIRSEL_CONTRACT_EVAL": "//:hirsel-core-contract-eval-bin-hirsel-core-contract-eval",
    },
    "hirsel-core-program-tests-test-wasm_differential": {
        "HIRSEL_COMPUTE_INSTALL": "//:wasm32-compute-install",
    },
    "hirsel-sdk-unittest": {
        "HIRSEL_SDK_NODE": "//tools/buck2:sdk-node[bin/node]",
        "HIRSEL_SDK_TYPESCRIPT": "//tools/buck2:sdk-typescript",
    },
    "hirsel-driver-tests-test-native_laws": TEST_NATIVE_FILES,
    "hirsel-core-driver-unittest": {
        "HIRSEL_LINK_TEST_AARCH64_RUNTIME": "//:hirsel-core-rt-archives[aarch64]",
        "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
        "HIRSEL_PROF_HELPER": "//:hirsel-prof-bin-hirsel-prof",
        "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "//:core-scripted-runtime-pic",
        "HIRSEL_RUNTIME_LAUNCHER": "//:hirsel-distribution-bin-hirsel-launcher",
        "HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
    },
    "hirsel-test-runner-unittest": {
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
        "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "//:core-scripted-runtime-pic",
        "HIRSEL_CORE_RT_SIM_ARCHIVE": "//:core-driver-sim-world-runtime-pic",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
    },
    "hirsel-test-runner-test-admission": {
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_OBSERVED_ARCHIVE": "//:core-driver-observed-runtime-pic",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
    },
    "hirsel-test-runner-test-io_sweep": {
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_OBSERVED_ARCHIVE": "//:core-driver-observed-runtime-pic",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
    },
    "hirsel-cli-test-remote_test": {
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_LINK_KIT": "//tools/buck2/native-toolchain:kit",
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_CORE_RT_RECORD_ARCHIVE": "//:core-driver-record-runtime-pic",
    },
    "hirsel-cli-test-native_roots": {"HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel"},
    "hirsel-cli-test-cli_dx": {"HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic"},
    "hirsel-cli-package-unittest": {
        "HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_ENGINE_FREE_WORKER": "//:hirsel-worker-bin-hirsel-worker",
        "HIRSEL_PACKAGE_FAULT_COMPILER": "//:hirsel-cli-fault-laws",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_LINK_KIT": "//tools/buck2/native-toolchain:kit",
    },
    "hirsel-cli-unittest": FAULT_LAW_FILES | {
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_DEV_TEST_CACHE": "//:dev-fixture-cache",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
        "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "//:core-scripted-runtime-pic",
        "HIRSEL_PLACE_TEST_NODE": "//tools/buck2:sdk-node[bin/node]",
        "HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
        "HIRSEL_TEST_SUPERVISOR": "//:toolchain-helpers[supervisor]",
        "HIRSEL_PLACE_TEST_HOST": "//:toolchain-helpers[platform_main]",
        "HIRSEL_PACK_HOST_TEST_HELPER": "//:hirsel-cli-bin-hirsel-pack-host",
    },
    "hirsel-cli-operator-unittest": {
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
    },
    "hirsel-cli-launcher-unittest": {
        "HIRSEL_DEV_FAULT_RUNTIME": "//:core-driver-fault-runtime-pic",
        "HIRSEL_DEV_TEST_DRIVER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_DEV_TEST_CACHE": "//:dev-fixture-cache",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
        "HIRSEL_CORE_RT_SCRIPTED_ARCHIVE": "//:core-scripted-runtime-pic",
        "HIRSEL_PLACE_TEST_NODE": "//tools/buck2:sdk-node[bin/node]",
        "HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
        "HIRSEL_TEST_SUPERVISOR": "//:toolchain-helpers[supervisor]",
        "HIRSEL_PLACE_TEST_HOST": "//:toolchain-helpers[platform_main]",
        "HIRSEL_PACK_HOST_TEST_HELPER": "//:hirsel-cli-bin-hirsel-pack-host",
        "HIRSEL_FLEET_TEST_CONTROL": "//:toolchain-helpers[fleet_control]",
        "HIRSEL_FLEET_TEST_JANITOR": "//:toolchain-helpers[fleet_janitor]",
    },
    "hirsel-pack-test-pack_export_abi": {
        "HIRSEL_TEST_SUPERVISOR": "//:toolchain-helpers[supervisor]",
        "HIRSEL_PACK_TEST_TOOLCHAIN": "//:hirsel-toolchain-base",
        "HIRSEL_PREPARED_INSTALL": "//:prepared-install-fixture",
        **{f"HIRSEL_RECIPE_{arm.upper()}_{part.upper()}": f"//:mixed-recipe-{arm}-{part}"
           for arm in ("installed", "source") for part in ("prepare", "0", "1", "2")},
        "HIRSEL_SERIAL_CRANELIFT_0": "//:mixed-place-cranelift-serial0",
        "HIRSEL_SERIAL_CRANELIFT_1": "//:mixed-place-cranelift-serial1",
        "HIRSEL_SERIAL_LLVM_0": "//:mixed-place-llvm-serial0",
        **{f"HIRSEL_MIXED_{engine.upper()}_{kind.upper()}": f"//:mixed-place-{engine}-{kind}"
           for engine in ("cranelift", "llvm")
           for kind in ("place", "callers", "starter", "exe")},
        "HIRSEL_COMPILER_WORKER": "//:hirsel-cli-bin-hirsel",
        "HIRSEL_PLACE_TEST_PACKAGES": "//:place-starter-packages",
    },
    "hirsel-core-rt-test-compiler_input": {
        "HIRSEL_COMPILER_WORKER": "//:hirsel-cli-bin-hirsel",
    },
    "hirsel-compiler-unittest": {
        "HIRSEL_CORE_RT_ARCHIVE": "//:core-driver-runtime-pic",
        "HIRSEL_COMPILER_WORKER": "//:hirsel-compiler-pair[hirsel]",
        "HIRSEL_ENGINE_FREE_WORKER": "//:hirsel-compiler-pair[hirsel-worker]",
    },
    "hirsel-cli-test-sdk_manifest": {
        "HIRSEL_PLACE_TEST_INSTALL": "//:place-test-install",
        "HIRSEL_SWIFT_LINK_KIT": "//tools/buck2/native-toolchain:kit",
        "HIRSEL_SWIFT_MAC_RUNTIME": "//:hirsel-core-rt-archives[aarch64-apple-darwin]",
        "HIRSEL_SWIFT_MAC_EMBED": "//:hirsel-core-rt-embed-archives[aarch64-apple-darwin]",
        "HIRSEL_SWIFT_IOS_EMBED": "//:hirsel-core-rt-ios-embed-archives",
    },
    "hirsel-core-program-tests-test-llvm_source": {
        "HIRSEL_BASELINE_FMA": "toolchains//:baseline-fma",
        "HIRSEL_X86_64_FLOOR_SYSROOT": "//tools/buck2/native-toolchain:dist-sysroot-amd64",
    },
    "hirsel-core-program-tests-test-cranelift_source": {
        "HIRSEL_BASELINE_FMA": "toolchains//:baseline-fma",
        "HIRSEL_X86_64_FLOOR_SYSROOT": "//tools/buck2/native-toolchain:dist-sysroot-amd64",
    },
    "hirsel-core-program-tests-test-cranelift_source_aarch64": {
        "HIRSEL_CONTAINED_DRIVER_TESTS": "//:hirsel-driver-tests-test-native_laws-harness",
        "HIRSEL_REQUEST_TEST_HARNESS": "//:hirsel-cli-unittest-harness",
        "HIRSEL_CONTAINED_RUNTIME": "//:hirsel-core-rt-archives[aarch64]",
        "HIRSEL_CONTAINED_RECORD_RUNTIME": "//:hirsel-core-rt-record-archives[aarch64]",
    },
}
TEST_FILES_ENV["hirsel-core-check-unittest"] = TEST_FILES_ENV["hirsel-core-driver-unittest"]

# What each crate's tests read at run time outside their crate: repository
# paths they reach from CARGO_MANIFEST_DIR. A test runs from the project root
# and sees only its declared inputs on the pool. Those inputs are part of its
# cached verdict's key.
RUNTIME_DATA = {
    # tools/native-toolchain/check reads the LLVM lock and Cargo.lock's llvm-sys pin.
    "hirsel-llvm": ["core/core/**", "crates/hirsel-core-ir/samples/**", "crates/hirsel-core-rt/include/**", "core/front/**", "Cargo.lock", "tools/native-toolchain/llvm-23.lock", "tools/native-toolchain/llvm_lock.py", "tools/native-toolchain/check", "tools/native-toolchain/fixtures/**"],
}

# What a test binary reads at run time from its own crate, beyond the non-Rust
# files in its own directory (`src/` or `tests/<name>/`: snapshots, ratchets
# and goldens), which it always carries. No binary carries its crate's other
# files: editing one binary's tests, or a crate's library source, must not
# invalidate another binary's passing verdicts. A source change still reruns
# every test whose harness it changes.
DOC_REGISTRY = "docs/gated-documents.txt"
DOC_CHECK_HARNESS = "hirsel-core-program-tests-unittest"


def gated_doc_inputs(registry):
    """Literal sources for the fence and command checks."""
    paths = [DOC_REGISTRY]
    checkable = {"fences", "fences-std", "commands"}
    for line in registry.splitlines():
        words = line.split()
        if not words or words[0].startswith("#"):
            continue
        path, *gates = words
        if gates and gates[0] != "exempt:" and checkable.intersection(gates):
            paths.append(path)
    return paths


TEST_DATA = {
    "hirsel-test-runner-test-admission": ["core/core/**", "core/std/**"],
    "hirsel-test-runner-test-io_sweep": ["core/core/**", "core/std/**"],
    "hirsel-pack-test-pack_export_abi": ["core/core/**", "core/std/**"],
    "hirsel-check-tests-test-check": ["core/core/**", "core/std/**"],
    "hirsel-check-tests-test-link": ["core/core/**", "core/std/**"],
    "hirsel-driver-tests-test-native": [
        "core/core/**", "core/std/**", "core/front/runtime/**",
        "core/front/fixtures/numeric-generics/oracle/**",
    ],
    "hirsel-driver-tests-test-command": [
        "core/core/**", "core/std/**", "core/vendor/**", "core/tools/http_assets.py", "core/tools/http_assets_js.py",
        "core/tools/std_native.py", "core/tools/std_native_owners.json",
        "core/tools/std_contracts.py", "core/tools/case_progress.py", "core/tools/contract_exec.py",
        "//tools/lib:__init__.py", "//tools/lib:hcfg.py", "tools/loopback_peer.py",
        "core/programs/runner/**", "core/programs/store/**", "core/programs/claim_rule/**",
    ],
    "hirsel-driver-tests-test-record": ["core/core/**", "core/std/**", "crates/hirsel-core-rt/include/**"],
    "hirsel-sdk-unittest": [
        "Cargo.toml", "crates/hirsel-sdk/client/protocol/**",
        "crates/hirsel-client/Cargo.toml", "crates/hirsel-client/src/**/*.rs",
        "crates/hirsel-client-tap/Cargo.toml", "crates/hirsel-client-tap/src/**/*.rs",
    ],
    "hirsel-core-ir-unittest": ["proofs/core-ir/OwnSoundness/ProgFixture.lean"],
    "hirsel-core-syntax-unittest": [
        "core/core/**", "core/std/**", "core/front/cases/**", "core/front/fixtures/**",
        "core/programs/m1/**", "core/programs/m2b/**", "core/corpus/m2b/**",
        "core/programs/runner/**/*.hirsel", "core/programs/store/**/*.hirsel", "core/programs/claim_rule/*.hirsel",
        "core/langarena/**/*.hirsel", "core/twins/**/*.hirsel",
    ],
    "hirsel-core-diag-unittest": ["docs/spec/**", "crates/hirsel-core-syntax/src/**", "crates/hirsel-core-resolve/src/**", "crates/hirsel-core-front/src/**"],
    "hirsel-core-resolve-unittest": ["core/core/**", "core/std/**"],
    "hirsel-core-front-unittest": ["core/front/**", "core/core/**", "core/std/**", "core/programs/m1/**"],
    "hirsel-core-program-tests-unittest": [
        "core/programs/hirsel.lock", "core/programs/hirsel.test.lock", "core/programs/toolchain-packages.hcfg",
        "core/front/**", "core/core/**", "core/std/**", "core/programs/m1/**",
        "core/programs/**/hirsel.hcfg", "core/programs/**/*.hirsel",
        "core/programs/**/*.a", "core/programs/**/*.wasm",
        "crates/hirsel-core-front/src/testdata/**", "crates/hirsel-core-rt/fixtures/order/step-bounds.hirsel",
        "crates/hirsel-config-schema/schemas/**", "crates/hirsel-config-schema/fixtures/**",
        "docs/spec/**",
    ],
    "hirsel-core-program-tests-test-front_lowering": ["core/front/cases/**", "core/core/**", "core/std/**"],
    "hirsel-core-program-tests-test-cranelift_source": ["core/front/**", "core/core/**", "core/std/**", "crates/hirsel-core-rt/include/**"],
    "hirsel-core-program-tests-test-cranelift_source_aarch64": [
        "core/front/**", "core/core/**", "core/std/**", "core/programs/wasm_laws/**", "core/programs/checkbox_rules/**", "core/programs/wasm_numbers/**",
        "crates/hirsel-driver-tests/Cargo.toml", "crates/hirsel-core-rt/include/**",
    ],
    "hirsel-core-program-tests-test-llvm_source": ["core/front/**", "core/core/**", "core/std/**", "crates/hirsel-core-rt/include/**"],
    "hirsel-core-program-tests-test-native_differential": ["core/core/**", "crates/hirsel-core-rt/include/**"],
    "hirsel-core-program-tests-test-wasm_differential": ["core/core/**"],
    "hirsel-pkg-unittest": ["crates/hirsel-reviewed-corpus/fixtures/archive.json"],
    "hirsel-pkg-registry-unittest": ["crates/hirsel-reviewed-corpus/fixtures/registry.json"],
    "hirsel-test-runner-unittest": ["core/core/**", "core/std/**", "core/front/cases/rules/FAIL-17-stack.hirsel", "core/programs/wasm_laws/**", "core/programs/ffi_laws/**"],
    "hirsel-core-driver-unittest": [
        "core/programs/hirsel.lock", "core/programs/hirsel.test.lock", "core/programs/toolchain-packages.hcfg",
        "core/programs/**/hirsel.hcfg", "core/programs/**/*.hirsel",
        "core/programs/**/*.a", "core/programs/**/*.wasm",
        "core/vendor/**", "core/programs/store-crash/*.hirsel", "core/programs/store-crash/hirsel.hcfg", "core/programs/jwtbind/*.hirsel", "core/programs/jwtbind/hirsel.hcfg", "core/programs/platform/*.hirsel", "core/programs/platform/hirsel.hcfg", "crates/hirsel-config-schema/schemas/*.hirsel", "crates/hirsel-config-schema/rules/*", "core/programs/registry_policy/policy-schema.hirsel",
        "core/tools/store_tests.py", "core/tools/case_progress.py", "core/tools/std_native.py",
        "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/core/**", "core/programs/ffi_laws/**", "core/programs/wasm_laws/**", "core/programs/checkbox_rules/**", "core/programs/wasm_numbers/**", "core/front/**", "core/std/**", "core/programs/m1/**", "core/programs/m2b/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/*.hirsel", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/langarena/**/*.hirsel", "core/HOOK-ALLOWLIST", "crates/hirsel-core-rt/include/**"],
    "hirsel-driver-tests-test-native_laws": [
        "core/programs/hirsel.lock", "core/programs/hirsel.test.lock", "core/programs/toolchain-packages.hcfg",
        "core/programs/**/hirsel.hcfg", "core/programs/**/*.hirsel",
        "core/programs/**/*.a", "core/programs/**/*.wasm",
        "core/vendor/**", "core/programs/store-crash/*.hirsel", "core/programs/store-crash/hirsel.hcfg", "core/programs/jwtbind/*.hirsel", "core/programs/jwtbind/hirsel.hcfg", "core/programs/platform/*.hirsel", "core/programs/platform/hirsel.hcfg", "crates/hirsel-config-schema/schemas/*.hirsel", "crates/hirsel-config-schema/rules/*", "core/programs/registry_policy/policy-schema.hirsel",
        "core/tools/store_tests.py", "core/tools/case_progress.py", "core/tools/std_native.py",
        "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/core/**", "core/programs/ffi_laws/**", "core/programs/wasm_laws/**", "core/programs/checkbox_rules/**", "core/programs/wasm_numbers/**", "core/front/**", "core/std/**", "core/programs/m1/**", "core/programs/m2b/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/*.hirsel", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/langarena/**/*.hirsel", "core/HOOK-ALLOWLIST", "crates/hirsel-core-rt/include/**"],
    "hirsel-cli-test-remote_test": ["core/core/**", "core/std/**"],
    "hirsel-cli-test-cli_dx": ["core/core/**", "core/std/**"],
    "hirsel-cli-package-unittest": ["core/core/**", "core/std/**", "core/vendor/**",
        "core/programs/toolchain-packages.hcfg", "core/tools/toolchain_pins.py",
        "tools/loopback_peer.py", "crates/hirsel-core-rt/include/**"],
    "hirsel-cli-unittest": ["core/programs/store/refusals/*.hirsel",
        "crates/hirsel-config-schema/fixtures/stack.hcfg", "core/vendor/**", "core/programs/platform/*.hirsel", "core/programs/platform/hirsel.hcfg",
        "core/tools/store_tests.py", "core/tools/case_progress.py", "core/tools/std_native.py",
        "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/core/**", "core/programs/ffi_laws/**", "core/programs/wasm_laws/**", "core/front/**", "core/std/**", "core/programs/m1/**", "core/programs/m2b/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/*.hirsel", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/langarena/**/*.hirsel", "core/HOOK-ALLOWLIST", "crates/hirsel-core-rt/include/**"],
    "hirsel-cli-operator-unittest": [
        "crates/hirsel-config-schema/fixtures/stack.hcfg", "core/core/**", "core/std/**",
        "core/vendor/**", "core/programs/platform/*.hirsel", "core/programs/platform/hirsel.hcfg",
        "core/tools/store_tests.py", "core/tools/case_progress.py", "core/tools/std_native.py",
        "core/tools/contract_exec.py", "core/tools/std_contracts.py",
    ],
    "hirsel-cli-launcher-unittest": [ "crates/hirsel-config-schema/fixtures/stack.hcfg", "core/vendor/**", "core/programs/platform/*.hirsel", "core/programs/platform/hirsel.hcfg",
        "core/tools/store_tests.py", "core/tools/case_progress.py", "core/tools/std_native.py",
        "core/tools/contract_exec.py", "core/tools/std_contracts.py", "tools/loopback_peer.py", "core/core/**", "core/programs/ffi_laws/**", "core/programs/wasm_laws/**", "core/front/**", "core/std/**", "core/programs/m1/**", "core/programs/m2b/**", "core/programs/store/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/tests/*.hirsel", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/hirsel.hcfg", "core/langarena/**/*.hirsel", "core/HOOK-ALLOWLIST", "crates/hirsel-core-rt/include/**"],
    "hirsel-core-driver-test-compute_admission": ["core/core/**", "core/std/**", "core/programs/wasm_laws/**"],
    "hirsel-cli-test-sdk_manifest": ["core/core/**", "core/std/**", "core/programs/store/*.hirsel", "core/programs/store/refusals/*.hirsel", "core/programs/claim_rule/*.hirsel", "core/programs/store/hirsel.hcfg", "core/programs/claim_rule/hirsel.hcfg", "core/programs/runner/*.hirsel", "core/programs/runner/fixtures/**", "core/programs/runner/observe/*.hirsel", "core/programs/runner/refusals/*.hirsel", "core/programs/runner/hirsel.hcfg", "core/programs/runner/tests/*.hirsel", "crates/hirsel-sdk/client/tests/packed_consumer.hirsel", "crates/hirsel-sdk/client/tests/packed_consumer.hcfg"],
    "hirsel-cranelift-test-core_native": ["core/front/**", "core/core/**"],
    "hirsel-cranelift-test-core_aarch64": ["core/front/**", "core/core/**"],
}
TEST_DATA["hirsel-core-check-unittest"] = TEST_DATA["hirsel-core-driver-unittest"]
