"""Public Buck2 build rules and macros re-exported for BUCK files.

Rule families live in cohesive sibling `.bzl` modules under `tools/buck2/`:
- `rust_rules.bzl`: Cargo/Rust libraries, binaries, build scripts, and tests.
- `script_tests.bzl`: Hermetic script test harnesses.
- `toolchain_dist.bzl`: Core images, fixture caches, and toolchain bundles.
- `runtime_archives.bzl`: PIC staticlibs, runtime archives, and Darwin archive laws.
- `native_tests.bzl`: Native driver, archive, and LLVM test macros.
- `ios_gate.bzl`: iOS SDK gate package and symbol fixture rules.
"""

load(":ios_gate.bzl", _hirsel_ios_gate_inputs = "hirsel_ios_gate_inputs")
load(":native_tests.bzl",
     _hirsel_core_driver_native_test = "hirsel_core_driver_native_test",
     _hirsel_core_llvm_native_test = "hirsel_core_llvm_native_test",
     _hirsel_driver_archive_test = "hirsel_driver_archive_test",
)
load(":runtime_archives.bzl",
     _hirsel_core_runtime_archives = "hirsel_core_runtime_archives",
     _hirsel_pic_staticlib = "hirsel_pic_staticlib",
     _runtime_target_key = "runtime_target_key",
)
load(":rust_rules.bzl",
     _BIN_EXE_DIR = "BIN_EXE_DIR",
     _CLIPPY_TWINS = "CLIPPY_TWINS",
     _DECODER_FUZZ_COVERAGE = "DECODER_FUZZ_COVERAGE",
     _DECODER_FUZZ_HOSTS = "DECODER_FUZZ_HOSTS",
     _DEV_CODEGEN_UNITS = "DEV_CODEGEN_UNITS",
     _DIST_BOLT = "DIST_BOLT",
     _DIST_COMPILER_LINK_FLAGS = "DIST_COMPILER_LINK_FLAGS",
     _EXECUTABLE_LINK_FLAGS = "EXECUTABLE_LINK_FLAGS",
     _LLVM_RPATH = "LLVM_RPATH",
     _SCRATCH_SH = "SCRATCH_SH",
     _TESTS_ON_HOST = "TESTS_ON_HOST",
     _TEST_TMPDIR = "TEST_TMPDIR",
     _cargo_platforms = "cargo_platforms",
     _dist_link_probe = "dist_link_probe",
     _hirsel_binary = "hirsel_binary",
     _hirsel_build_script = "hirsel_build_script",
     _hirsel_library = "hirsel_library",
     _hirsel_test = "hirsel_test",
     _native_tool_inputs = "native_tool_inputs",
)
load(":script_tests.bzl", _hirsel_script_test = "hirsel_script_test")
load(":toolchain_dist.bzl",
     _INSTALLED_SH = "INSTALLED_SH",
     _PRODUCT_MEMORY_LIMIT = "PRODUCT_MEMORY_LIMIT",
     _TAR_SH = "TAR_SH",
     _ToolchainPackageInfo = "ToolchainPackageInfo",
     _hirsel_compiler_pair = "hirsel_compiler_pair",
     _hirsel_core_image = "hirsel_core_image",
     _hirsel_darwin_foreign_kit = "hirsel_darwin_foreign_kit",
     _hirsel_dev_fixture_cache = "hirsel_dev_fixture_cache",
     _hirsel_place_test_install = "hirsel_place_test_install",
     _hirsel_std_release = "hirsel_std_release",
     _hirsel_store_retain = "hirsel_store_retain",
     _hirsel_toolchain_base = "hirsel_toolchain_base",
     _hirsel_toolchain_bundle = "hirsel_toolchain_bundle",
     _hirsel_toolchain_helpers = "hirsel_toolchain_helpers",
     _hirsel_toolchain_package = "hirsel_toolchain_package",
     _hirsel_toolchain_packages = "hirsel_toolchain_packages",
)

BIN_EXE_DIR = _BIN_EXE_DIR
CLIPPY_TWINS = _CLIPPY_TWINS
DECODER_FUZZ_COVERAGE = _DECODER_FUZZ_COVERAGE
DECODER_FUZZ_HOSTS = _DECODER_FUZZ_HOSTS
DEV_CODEGEN_UNITS = _DEV_CODEGEN_UNITS
DIST_BOLT = _DIST_BOLT
DIST_COMPILER_LINK_FLAGS = _DIST_COMPILER_LINK_FLAGS
EXECUTABLE_LINK_FLAGS = _EXECUTABLE_LINK_FLAGS
INSTALLED_SH = _INSTALLED_SH
LLVM_RPATH = _LLVM_RPATH
PRODUCT_MEMORY_LIMIT = _PRODUCT_MEMORY_LIMIT
SCRATCH_SH = _SCRATCH_SH
TAR_SH = _TAR_SH
TESTS_ON_HOST = _TESTS_ON_HOST
TEST_TMPDIR = _TEST_TMPDIR
ToolchainPackageInfo = _ToolchainPackageInfo

cargo_platforms = _cargo_platforms
dist_link_probe = _dist_link_probe
hirsel_binary = _hirsel_binary
hirsel_build_script = _hirsel_build_script
hirsel_compiler_pair = _hirsel_compiler_pair
hirsel_core_driver_native_test = _hirsel_core_driver_native_test
hirsel_core_image = _hirsel_core_image
hirsel_core_llvm_native_test = _hirsel_core_llvm_native_test
hirsel_core_runtime_archives = _hirsel_core_runtime_archives
hirsel_darwin_foreign_kit = _hirsel_darwin_foreign_kit
hirsel_dev_fixture_cache = _hirsel_dev_fixture_cache
hirsel_driver_archive_test = _hirsel_driver_archive_test
hirsel_ios_gate_inputs = _hirsel_ios_gate_inputs
hirsel_library = _hirsel_library
hirsel_pic_staticlib = _hirsel_pic_staticlib
hirsel_place_test_install = _hirsel_place_test_install
hirsel_script_test = _hirsel_script_test
hirsel_std_release = _hirsel_std_release
hirsel_store_retain = _hirsel_store_retain
hirsel_test = _hirsel_test
hirsel_toolchain_base = _hirsel_toolchain_base
hirsel_toolchain_bundle = _hirsel_toolchain_bundle
hirsel_toolchain_helpers = _hirsel_toolchain_helpers
hirsel_toolchain_package = _hirsel_toolchain_package
hirsel_toolchain_packages = _hirsel_toolchain_packages
native_tool_inputs = _native_tool_inputs
runtime_target_key = _runtime_target_key
