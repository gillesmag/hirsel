import compiler_source

# Workspace files each Cargo-style build script reads at run time.

BUILD_SCRIPT_INPUTS = {
    "hirsel-config-schema": ["crates/hirsel-config-schema/schemas/*.hirsel", "crates/hirsel-config-schema/rules/*", "core/programs/platform/host-settings.hirsel", "core/programs/runner/edge-policy-schema.hirsel", "core/programs/registry_policy/policy-schema.hirsel"],
    "hirsel-core-diag": [
        "docs/spec/*.md", "core/front/cases/**/*.hirsel",
        "crates/hirsel-core-syntax/src/**/*.rs", "crates/hirsel-core-resolve/src/**/*.rs",
        "crates/hirsel-core-front/src/**/*.rs",
    ],
}


def workspace_inputs(reads, root, name, member, nodes, packages, members):
    if name == "hirsel-core-driver":
        return ["tools/native-toolchain/system-libraries.json", "tools/native-toolchain/darwin/*.symbols"], [], {
            ".hirsel-native-inputs/baseline-fma.o": "toolchains//:baseline-fma",
        }
    if name == "hirsel-cli-launcher":
        return [compiler_source.OPERATOR, compiler_source.EDGE_POLICY], [], None
    if name == "hirsel-compiler-id":
        cli = next(m for m in members if packages[m]["name"] == "hirsel-cli-bin")
        globs, exclude, paths = compiler_source.identity_inputs(
            reads, root, cli, nodes, packages, members)
        paths[".hirsel-native-inputs/foreign-x86-closure"] = "//:foreign-x86-closure"
        return globs, exclude, paths
    if name == "hirsel-bundled":
        return compiler_source.bundle_inputs(reads, root)
    return BUILD_SCRIPT_INPUTS[name], [], None
