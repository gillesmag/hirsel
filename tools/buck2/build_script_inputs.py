import compiler_source

# Workspace files each Cargo-style build script reads at run time.

BUILD_SCRIPT_INPUTS = {
    "hirsel-config-schema": ["crates/hirsel-config-schema/schemas/*.hirsel", "crates/hirsel-config-schema/rules/*", "core/programs/platform/host-settings.hirsel", "core/programs/runner/edge-policy-schema.hirsel", "core/programs/registry_policy/policy-schema.hirsel"],
    "hirsel-core-diag": ["docs/spec/*.md", "core/front/cases/**/*.hirsel"],
    "hirsel-core-front": [
        "core/core/core.hirsel",
        "crates/hirsel-core-front/src/body/core_ops/net_class.rs",
        "crates/hirsel-core-net/src/class.rs",
    ],
}


def workspace_inputs(reads, root, name, member, nodes, packages, members):
    if name == "hirsel-core-driver":
        return [], [], {
            ".hirsel-native-inputs/baseline-fma.o": "toolchains//:baseline-fma",
        }
    if name == "hirsel-cli":
        return [compiler_source.OPERATOR, compiler_source.EDGE_POLICY, compiler_source.ARCHIVE_BINDING], [], None
    if name == "hirsel-compiler-id":
        cli = next(m for m in members if packages[m]["name"] == "hirsel-cli-bin")
        globs, exclude, paths = compiler_source.identity_inputs(
            reads, root, cli, nodes, packages, members)
        paths[".hirsel-native-inputs/foreign-x86-closure"] = "//:foreign-x86-closure"
        return globs, exclude, paths
    if name == "hirsel-bundled":
        return compiler_source.bundle_inputs(reads, root)
    return BUILD_SCRIPT_INPUTS[name], [], None
