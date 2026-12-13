"""The rules Reindeer's third-party/BUCK calls (tools/buck2/reindeer.toml)."""

load("@prelude//rust:cargo_buildscript.bzl", "buildscript_run")
load("@prelude//rust:cargo_package.bzl", "cargo", "get_reindeer_platforms")
load("@prelude//utils:selects.bzl", "selects")
load(":profile.bzl", "runtime_profile_flags", "third_party_profile_flags")
load(":platforms.bzl", "budget_constraint", "compile_request", "floor_exec", "pool_budget_name")

def third_party_http_archive(name, sha256, size_bytes, **kwargs):
    # The prelude's http_archive unpacks remotely when the archive has a
    # SHA-256 (prelude http_archive/http_archive.bzl `prefer_local`): on the
    # default pool platform, so a second checkout gets an action-cache hit and
    # never downloads or unpacks the crate on this host.
    # `size_bytes` (sync.py, distribution_gates.crate_archives) lets Buck2
    # declare the download without an HTTP HEAD per crate on daemon start.
    # Offline builders can serve the cached .crate files on loopback. The
    # generated Cargo.lock checksum still pins every archive.
    mirror = read_root_config("hirsel", "crate_mirror")
    if mirror:
        kwargs["urls"] = [mirror.rstrip("/") + "/" + name]
    native.http_archive(name = name, sha256 = sha256, size_bytes = size_bytes, **kwargs)
    if name == "wasmtime-48.0.10.crate":
        native.genrule(
            name = "wasmtime-checkpoints",
            srcs = {"checkpoints.py": "fixups/wasmtime/checkpoints.py"},
            out = name,
            cmd = " && ".join([
                'mkdir -p "$OUT"',
                'cp -R "$(location :wasmtime-48.0.10.crate)/." "$OUT"',
                'python3 "$SRCDIR/checkpoints.py" "$OUT"',
            ]),
        )
    if name == "aws-lc-sys-0.47.0.crate":
        native.genrule(
            name = "aws-lc-sys-0.47.0-cleanse",
            srcs = {
                "runtime-lifecycle.py": "fixups/aws-lc-sys/runtime-lifecycle.py",
                "hpke-cleanse.py": "fixups/aws-lc-sys/hpke-cleanse.py",
            },
            out = "aws-lc-sys-0.47.0",
            cmd = " && ".join([
                'mkdir -p "$OUT"',
                'cp -R "$(location :aws-lc-sys-0.47.0.crate)/." "$OUT"',
                'python3 "$SRCDIR/hpke-cleanse.py" "$OUT"',
                'python3 "$SRCDIR/runtime-lifecycle.py" "$OUT"',
            ]),
        )

def _compatible(platforms, kwargs):
    compatible = kwargs.pop("target_compatible_with", [])
    if kwargs.get("proc_macro", False) or len(platforms) == 0:
        return compatible
    return selects.apply(
        get_reindeer_platforms(),
        lambda platform: compatible if platform in platforms else ["prelude//:none"],
    )

def _flags(kwargs):
    host_code = kwargs.get("proc_macro", False) or kwargs.get("crate", "").startswith("build_script")
    kwargs["rustc_flags"] = third_party_profile_flags(host_code) + kwargs.get("rustc_flags", []) + runtime_profile_flags(kwargs.get("crate", ""))
    return kwargs

def _compile_constraints(name):
    target = "third-party:" + name
    return select({
        "root//tools/buck2:profile_release": [budget_constraint(pool_budget_name(*compile_request("release", target)))],
        "root//tools/buck2:profile_dist": [budget_constraint(pool_budget_name(*compile_request("release", target)))],
        "root//tools/buck2:profile_runtime": [budget_constraint(pool_budget_name(*compile_request("release", target)))],
        "root//tools/buck2:profile_profiling": [budget_constraint(pool_budget_name(*compile_request("release", target)))],
        "DEFAULT": [budget_constraint(pool_budget_name(*compile_request("dev", target)))],
    })

def third_party_rust_library(name, platform = {}, **kwargs):
    if kwargs.get("crate") == "wasmtime":
        if kwargs["srcs"] != [":wasmtime-48.0.10.crate"]:
            fail("Review the Wasmtime continuation patch before upgrading")
        kwargs["srcs"] = [":wasmtime-checkpoints"]
    compatible = _compatible(platform, kwargs)
    constraints = _compile_constraints(name)
    if kwargs.get("proc_macro", False):
        kwargs["incoming_transition"] = "root//tools/buck2:host_transition"
        # The floor image's compiler loads it (platforms.bzl floor_exec).
        constraints = floor_exec(constraints)
    cargo.rust_library(name = name, platform = platform, target_compatible_with = compatible, exec_compatible_with = constraints, **_flags(kwargs))

def third_party_rust_binary(name, platform = {}, **kwargs):
    compatible = _compatible(platform, kwargs)
    if kwargs.get("crate", "").startswith("build_script"):
        kwargs["incoming_transition"] = "root//tools/buck2:host_transition"
    cargo.rust_binary(name = name, platform = platform, target_compatible_with = compatible, exec_compatible_with = _compile_constraints(name), **_flags(kwargs))

def third_party_buildscript_run(name, package_name, **kwargs):
    if package_name == "aws-lc-sys":
        version = kwargs["version"]
        if version != "0.47.0":
            fail("Recheck AWS-LC HPKE key-schedule cleanup and runtime lifecycle fixups on upgrade to " + version)
        kwargs["manifest_dir"] = ":aws-lc-sys-0.47.0-cleanse"
        # The store-retain link kit uses the distribution libc even in checked builds.
        # Pass the matching headers through the build script's relocatable CC shim.
        flags = {
            "linux-x86_64": ["--sysroot=$(location root//tools/buck2/native-toolchain:dist-sysroot-amd64)"],
            "linux-arm64": ["--sysroot=$(location root//tools/buck2/native-toolchain:dist-sysroot-arm64)"],
        }
        # The iOS CC shim already supplies the versioned target and pinned sysroot.
        # Keep cc-rs from asking Xcode for a second sysroot, and keep its C optimization and PIC flags.
        ios = ["ios-arm64", "ios-sim-arm64"]
        platforms = get_reindeer_platforms()
        env = kwargs.pop("env", {})
        kwargs["env"] = selects.apply(platforms, lambda platform: dict(env, CRATE_CC_NO_DEFAULTS = "1") if platform in ios else env)
        kwargs["cxx_flags"] = selects.apply(platforms, lambda platform: ["-O3", "-fPIC"] if platform in ios else flags.get(platform, []))
    buildscript_run(name = name, package_name = package_name, **kwargs)

def third_party_cxx_library(name, platform = {}, **kwargs):
    compatible = _compatible(platform, kwargs)
    native.cxx_library(name = name, target_compatible_with = compatible, **kwargs)

def third_party_prebuilt_cxx_library(name, platform = {}, **kwargs):
    compatible = _compatible(platform, kwargs)
    native.prebuilt_cxx_library(name = name, target_compatible_with = compatible, **kwargs)
