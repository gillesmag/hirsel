import compiler_source

# Workspace files each Cargo-style build script reads at run time.

BUILD_SCRIPT_INPUTS = {
    "hirsel-config-schema": ["crates/hirsel-config-schema/schemas/*.hirsel", "core/programs/platform/host-settings.hirsel", "core/programs/registry/policy-schema.hirsel"],
    "hirsel-core-diag": ["docs/spec/*.md", "core/front/cases/**/*.hirsel"],
    "hirsel-core-front": [
        "core/core/core.hirsel",
        "crates/hirsel-core-front/src/body/core_ops/net_class.rs",
        "crates/hirsel-core-net/src/class.rs",
    ],
}


def workspace_inputs(reads, root, name, member, nodes, packages, members):
    if name == "hirsel-core-driver":
        return compiler_source.identity_inputs(reads, root, member, nodes, packages, members)
    if name == "hirsel-bundled":
        return compiler_source.bundle_inputs(reads, root)
    return BUILD_SCRIPT_INPUTS[name], [], None
