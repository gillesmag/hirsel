//! Dependency allowlist: implementation crates never depend on one another;
//! the driver composes them.
//!
//! Reads `cargo metadata`, classifies every workspace crate, and checks each
//! declared workspace edge by kind. Production and build edges must respect the
//! layering; dev edges (test-only) are reported and allowed.
hirsel_guard::install!();

use serde_json::Value;
use std::process::Command;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Class {
    /// Shared data crates: identities, IR, layouts. They depend only on data crates.
    Data,
    /// Independent implementation crates: the front-end phases, the backends
    /// and the runtime.
    Implementation,
    /// Dependency-free utilities any layer may consume.
    LeafUtility,
    /// The driver composes implementation crates.
    Wiring,
    /// Test support crates reached only by dev dependencies or an explicit testing feature.
    TestFixture,
    /// Tools beside the compiler: never a compiler dependency.
    Tool,
}

const CRATES: &[(&str, Class)] = &[
    ("hirsel-guard", Class::LeafUtility),
    ("hirsel-stack", Class::LeafUtility),
    // The one HTTPS client: rustls over native roots.
    ("hirsel-http", Class::LeafUtility),
    ("hirsel-client", Class::LeafUtility),
    // Zstandard frames, read only under a caller's byte cap.
    ("hirsel-zstd", Class::LeafUtility),
    ("hirsel-dirs", Class::LeafUtility),
    // Wasmtime artifact utility. The driver supplies the target's ISA baseline.
    ("hirsel-core-contained", Class::LeafUtility),
    ("hirsel-reviewed-corpus", Class::TestFixture),
    ("hirsel-driver-fixtures", Class::TestFixture),
    ("hirsel-test-platform", Class::TestFixture),
    ("hirsel-native-fixtures", Class::TestFixture),
    ("hirsel-driver-tests", Class::TestFixture),
    ("hirsel-check-tests", Class::TestFixture),
    ("hirsel-rt-crash-model", Class::TestFixture),
    ("hirsel-build-inputs", Class::Data),
    ("hirsel-bundled", Class::Data),
    ("hirsel-host-tools", Class::Implementation),
    ("hirsel-client-tap", Class::Implementation),
    ("hirsel-launch", Class::Implementation),
    ("hirsel-resolver", Class::Implementation),
    ("hirsel-tls", Class::Implementation),
    ("hirsel-native-link", Class::Implementation),
    ("hirsel-pkg", Class::Implementation),
    ("hirsel-meter", Class::Implementation),
    ("hirsel-store", Class::Implementation),
    ("hirsel-code-admission", Class::Implementation),
    ("hirsel-code-admission-host", Class::Implementation),
    ("hirsel-compute", Class::Implementation),
    // Toolchain releases: `hirsel version`, `hirsel upgrade` and `hirsel-install`.
    ("hirsel-distribution", Class::Implementation),
    ("hirsel-sdk", Class::Data),
    ("hirsel-intern", Class::Data),
    ("hirsel-data", Class::Data),
    ("hirsel-config-schema", Class::Data),
    ("hirsel-core-ids", Class::Data),
    ("hirsel-envelope", Class::Data),
    ("hirsel-core-diag", Class::Data),
    ("hirsel-core-syntax", Class::Data),
    ("hirsel-core-ir", Class::Data),
    ("hirsel-core-layout", Class::Data),
    ("hirsel-rt-kernel", Class::Data),
    ("hirsel-core-net", Class::Data),
    ("hirsel-rt-reactor", Class::Implementation),
    ("hirsel-tape-format", Class::Data),
    // The `.hirsel-mod` format and the import row table.
    ("hirsel-mod", Class::Data),
    // The runtime observation stream format shared by its writer and readers.
    ("hirsel-observation-format", Class::Data),
    // The `Compiler` service's supervisor: a pack host links it and no compiler.
    ("hirsel-compiler", Class::Implementation),
    // The code loader: a pack host links it to run the modules a worker built.
    ("hirsel-code", Class::Implementation),
    ("hirsel-core-resolve", Class::Implementation),
    ("hirsel-core-front", Class::Implementation),
    // One instance's module from its identity and its arguments' closures.
    ("hirsel-core-materialize", Class::Implementation),
    ("hirsel-core-rt", Class::Implementation),
    // The Linux contained engine: Wasmtime behind the kernel's descriptors.
    ("hirsel-rt-contained", Class::Implementation),
    // The concrete host owners: files, processes, sockets, TLS, secrets and
    // the entry tables, over the kernel's system primitives.
    ("hirsel-rt-host", Class::Implementation),
    ("hirsel-cranelift", Class::Implementation),
    ("hirsel-llvm", Class::Implementation),
    ("hirsel-llvm-lazy", Class::Implementation),
    // The evaluator runs compile-time constants. Its test world is the oracle
    // for backend and front-end cases.
    ("hirsel-core-eval", Class::Implementation),
    // Native profiles: samples, symbolization and the profile store.
    ("hirsel-prof", Class::Implementation),
    ("hirsel-cli-args", Class::Implementation),
    ("hirsel-compiler-id", Class::Data),
    ("hirsel-cli", Class::Wiring),
    ("hirsel-cli-output", Class::Wiring),
    ("hirsel-cli-package", Class::Wiring),
    ("hirsel-cli-bin", Class::Wiring),
    ("hirsel-test-runner", Class::Wiring),
    ("hirsel-core-driver", Class::Wiring),
    // The shipped Exec helper is a composition root for the runtime.
    ("hirsel-exec-helper", Class::Wiring),
    ("hirsel-pack", Class::Wiring),
    ("hirsel-native-host", Class::Wiring),
    ("hirsel-config-export", Class::Tool),
    ("hirsel-core-contract-eval", Class::Tool),
    ("hirsel-core-program-tests", Class::Tool),
    ("hirsel-store-retain", Class::Tool),
];

/// External crates the `hirsel` binary must not link: SQLite costs its clean
/// build a long C compile, and only the installed profiler
/// (`libexec/hirsel/prof`) reads a profile's database.
const NOT_IN_HIRSEL: &[&str] = &["rusqlite", "libsqlite3-sys"];

/// Shared utilities and data crates that take no external production dependency.
const NO_EXTERNAL_PRODUCTION: &[&str] = &[
    "hirsel-core-ir",
    "hirsel-core-layout",
    "hirsel-rt-crash-model",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Production,
    Dev,
    Build,
}

#[derive(Clone, Debug)]
struct EdgeRow {
    from: String,
    to: String,
    kind: Kind,
    workspace: bool,
    from_library: bool,
}

fn class(name: &str) -> Option<Class> {
    CRATES.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The rule for one edge between workspace crates; `Err` names the violation.
fn check_edge(from: &str, to: &str, kind: Kind) -> Result<(), String> {
    let (Some(source), Some(target)) = (class(from), class(to)) else {
        return Err(format!("unclassified crate in {from} -> {to}"));
    };
    if from == "hirsel-core-driver" && to == "hirsel-cli" {
        return Err(format!(
            "{kind:?} edge from the compiler driver to the installed CLI"
        ));
    }
    if from == "hirsel-test-runner" {
        let allowed = match kind {
            Kind::Production => matches!(
                to,
                "hirsel-compiler"
                    | "hirsel-core-driver"
                    | "hirsel-core-ids"
                    | "hirsel-core-ir"
                    | "hirsel-core-layout"
                    | "hirsel-core-net"
                    | "hirsel-core-resolve"
                    | "hirsel-core-syntax"
                    | "hirsel-envelope"
                    | "hirsel-guard"
                    | "hirsel-host-tools"
                    | "hirsel-launch"
                    | "hirsel-native-link"
                    | "hirsel-observation-format"
                    | "hirsel-pkg"
                    | "hirsel-zstd"
                    | "hirsel-meter"
                    | "hirsel-store"
            ),
            Kind::Dev => matches!(
                to,
                "hirsel-core-driver"
                    | "hirsel-compiler-id"
                    | "hirsel-driver-fixtures"
                    | "hirsel-guard"
                    | "hirsel-mod"
                    | "hirsel-native-fixtures"
                    | "hirsel-test-platform"
                    | "hirsel-reviewed-corpus"
            ),
            Kind::Build => false,
        };
        return if allowed {
            Ok(())
        } else {
            Err(format!("{kind:?} edge {from} -> {to}"))
        };
    }
    if to == "hirsel-test-runner" {
        let allowed = match kind {
            Kind::Production => from == "hirsel-cli",
            Kind::Dev => {
                matches!(source, Class::TestFixture)
                    || matches!(from, "hirsel-cli-bin" | "hirsel-core-driver")
            }
            Kind::Build => false,
        };
        return if allowed {
            Ok(())
        } else {
            Err(format!("{kind:?} edge {from} -> {to}"))
        };
    }
    if kind == Kind::Dev {
        return Ok(());
    }
    let allowed = match (source, target) {
        _ if to == "hirsel-native-host" => false,
        _ if from == "hirsel-native-host" => {
            matches!(
                to,
                "hirsel-code"
                    | "hirsel-compiler"
                    | "hirsel-core-ids"
                    | "hirsel-core-rt"
                    | "hirsel-mod"
                    | "hirsel-rt-kernel"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-rt-reactor" => {
            matches!(
                from,
                "hirsel-cli"
                    | "hirsel-core-eval"
                    | "hirsel-core-rt"
                    | "hirsel-rt-host"
                    | "hirsel-rt-kernel"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-resolver" => {
            matches!(from, "hirsel-core-net" | "hirsel-launch") && kind == Kind::Production
        }
        _ if from == "hirsel-resolver" => to == "hirsel-core-ids" && kind == Kind::Production,
        _ if to == "hirsel-tls" => {
            matches!(from, "hirsel-cli" | "hirsel-http" | "hirsel-rt-host")
                && kind == Kind::Production
        }
        _ if from == "hirsel-tls" => false,
        _ if from == "hirsel-cli" => {
            kind == Kind::Production
                && matches!(
                    to,
                    "hirsel-bundled"
                        | "hirsel-cli-args"
                        | "hirsel-cli-output"
                        | "hirsel-cli-package"
                        | "hirsel-client"
                        | "hirsel-code"
                        | "hirsel-compiler"
                        | "hirsel-config-schema"
                        | "hirsel-core-contained"
                        | "hirsel-core-diag"
                        | "hirsel-core-driver"
                        | "hirsel-core-eval"
                        | "hirsel-core-front"
                        | "hirsel-core-ids"
                        | "hirsel-core-ir"
                        | "hirsel-core-layout"
                        | "hirsel-core-materialize"
                        | "hirsel-core-net"
                        | "hirsel-core-resolve"
                        | "hirsel-core-rt"
                        | "hirsel-core-syntax"
                        | "hirsel-data"
                        | "hirsel-distribution"
                        | "hirsel-envelope"
                        | "hirsel-guard"
                        | "hirsel-host-tools"
                        | "hirsel-http"
                        | "hirsel-intern"
                        | "hirsel-launch"
                        | "hirsel-llvm-lazy"
                        | "hirsel-mod"
                        | "hirsel-native-link"
                        | "hirsel-pack"
                        | "hirsel-pkg"
                        | "hirsel-rt-host"
                        | "hirsel-rt-kernel"
                        | "hirsel-sdk"
                        | "hirsel-tape-format"
                        | "hirsel-dirs"
                        | "hirsel-zstd"
                        | "hirsel-meter"
                        | "hirsel-store"
                )
                || kind == Kind::Build && to == "hirsel-build-inputs"
        }
        _ if from == "hirsel-cli-package" => {
            kind == Kind::Production
                && matches!(
                    to,
                    "hirsel-bundled"
                        | "hirsel-cli-args"
                        | "hirsel-cli-output"
                        | "hirsel-compiler"
                        | "hirsel-config-schema"
                        | "hirsel-core-diag"
                        | "hirsel-core-driver"
                        | "hirsel-core-eval"
                        | "hirsel-core-ids"
                        | "hirsel-core-layout"
                        | "hirsel-core-net"
                        | "hirsel-core-resolve"
                        | "hirsel-core-syntax"
                        | "hirsel-distribution"
                        | "hirsel-envelope"
                        | "hirsel-guard"
                        | "hirsel-host-tools"
                        | "hirsel-pkg"
                        | "hirsel-zstd"
                )
        }
        _ if from == "hirsel-cli-output" => {
            kind == Kind::Production
                && matches!(
                    to,
                    "hirsel-cli-args"
                        | "hirsel-config-schema"
                        | "hirsel-core-driver"
                        | "hirsel-distribution"
                        | "hirsel-envelope"
                        | "hirsel-guard"
                )
        }
        _ if to == "hirsel-cli-output" || to == "hirsel-cli-package" => false,
        _ if from == "hirsel-cli-bin" => {
            kind == Kind::Production
                && matches!(
                    to,
                    "hirsel-cli"
                        | "hirsel-compiler-id"
                        | "hirsel-core-driver"
                        | "hirsel-core-eval"
                        | "hirsel-core-front"
                        | "hirsel-core-ids"
                        | "hirsel-core-ir"
                        | "hirsel-core-resolve"
                        | "hirsel-distribution"
                        | "hirsel-envelope"
                        | "hirsel-guard"
                        | "hirsel-host-tools"
                        | "hirsel-intern"
                )
        }
        _ if to == "hirsel-cli" => from == "hirsel-core-contract-eval" && kind == Kind::Production,
        _ if from == "hirsel-compiler-id" => {
            kind == Kind::Production && to == "hirsel-core-ids"
                || kind == Kind::Build && matches!(to, "hirsel-build-inputs" | "hirsel-bundled")
        }
        _ if from == "hirsel-native-fixtures" => {
            kind == Kind::Production
                && matches!(to, "hirsel-driver-fixtures" | "hirsel-native-link")
        }
        _ if to == "hirsel-compiler-id" => {
            kind == Kind::Production && from == "hirsel-core-contract-eval"
        }
        _ if from == "hirsel-launch" => {
            kind == Kind::Production
                && matches!(
                    to,
                    "hirsel-core-ids" | "hirsel-core-net" | "hirsel-host-tools" | "hirsel-mod"
                )
        }
        // render::emit_json writes envelopes through the guard's patient
        // streams for both hirsel-cli and hirsel-distribution; hirsel-guard is
        // a LeafUtility any layer may consume.
        _ if from == "hirsel-cli-args" => {
            matches!(to, "hirsel-core-ids" | "hirsel-envelope" | "hirsel-guard")
                && kind == Kind::Production
        }
        _ if to == "hirsel-cli-args" => from == "hirsel-distribution" && kind == Kind::Production,
        _ if from == "hirsel-host-tools" => to == "hirsel-bundled" && kind == Kind::Production,
        _ if from == "hirsel-native-link" => {
            matches!(
                to,
                "hirsel-core-ids"
                    | "hirsel-core-ir"
                    | "hirsel-core-layout"
                    | "hirsel-guard"
                    | "hirsel-mod"
                    | "hirsel-observation-format"
            ) && kind == Kind::Production
        }
        // The installed profiler resolves symbols as the driver does.
        _ if to == "hirsel-native-link" => {
            matches!(
                from,
                "hirsel-core-driver" | "hirsel-prof" | "hirsel-code-admission"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-pkg" => {
            matches!(
                to,
                "hirsel-host-tools"
                    | "hirsel-config-schema"
                    | "hirsel-bundled"
                    | "hirsel-compiler"
                    | "hirsel-core-eval"
                    | "hirsel-core-ids"
                    | "hirsel-core-ir"
                    | "hirsel-core-net"
                    | "hirsel-core-resolve"
                    | "hirsel-core-syntax"
                    | "hirsel-data"
                    | "hirsel-guard"
                    | "hirsel-http"
                    | "hirsel-dirs"
                    | "hirsel-zstd"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-distribution" => {
            matches!(
                to,
                "hirsel-cli-args"
                    | "hirsel-config-schema"
                    | "hirsel-dirs"
                    | "hirsel-envelope"
                    | "hirsel-guard"
                    | "hirsel-http"
                    | "hirsel-launch"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-distribution" => {
            from == "hirsel-core-driver" && kind == Kind::Production
        }
        // `durable_publish` (invariant D) lives in hirsel-host-tools: the profiler's
        // reports and the SDK's published trees go through it.
        _ if to == "hirsel-host-tools" => {
            matches!(
                from,
                "hirsel-core-driver"
                    | "hirsel-llvm-lazy"
                    | "hirsel-prof"
                    | "hirsel-sdk"
                    | "hirsel-meter"
                    | "hirsel-store"
                    | "hirsel-code-admission"
                    | "hirsel-code-admission-host"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-pkg" => {
            matches!(
                from,
                "hirsel-core-driver"
                    | "hirsel-core-program-tests"
                    | "hirsel-code-admission"
                    | "hirsel-store-retain"
                    | "hirsel-code-admission-host"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-build-inputs" => {
            to == "hirsel-core-syntax" && kind == Kind::Production
        }
        _ if to == "hirsel-build-inputs" => from == "hirsel-core-driver" && kind == Kind::Build,
        _ if from == "hirsel-bundled" => to == "hirsel-config-schema" && kind == Kind::Build,
        _ if to == "hirsel-bundled" => {
            from == "hirsel-core-driver" && matches!(kind, Kind::Production | Kind::Build)
                || matches!(from, "hirsel-core-contract-eval" | "hirsel-prof")
                    && kind == Kind::Production
        }
        // Only the runtime archive links the contained engine, and the engine
        // alone loads Wasmtime artifacts: it sees the kernel, never the runtime.
        _ if to == "hirsel-rt-contained" => from == "hirsel-core-rt" && kind == Kind::Production,
        _ if from == "hirsel-rt-contained" => {
            matches!(
                to,
                "hirsel-rt-kernel"
                    | "hirsel-core-contained"
                    | "hirsel-core-ids"
                    | "hirsel-core-layout"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-core-rt" && to == "hirsel-core-contained" => false,
        // The runtime archive and the composition roots link the host owners;
        // the host owners see the kernel and reach the runtime only through
        // its link contracts.
        _ if to == "hirsel-rt-host" => {
            matches!(
                from,
                "hirsel-core-rt"
                    | "hirsel-core-driver"
                    | "hirsel-cli"
                    | "hirsel-pack"
                    | "hirsel-exec-helper"
                    | "hirsel-store-retain"
            ) && kind == Kind::Production
                || from == "hirsel-core-rt" && kind == Kind::Dev
        }
        _ if from == "hirsel-rt-host" => {
            matches!(
                to,
                "hirsel-rt-kernel"
                    | "hirsel-compiler"
                    | "hirsel-core-ids"
                    | "hirsel-core-layout"
                    | "hirsel-core-net"
                    | "hirsel-tape-format"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-rt-kernel" => {
            matches!(
                to,
                "hirsel-core-layout"
                    | "hirsel-core-ids"
                    | "hirsel-data"
                    | "hirsel-core-net"
                    | "hirsel-observation-format"
                    | "hirsel-stack"
                    | "hirsel-tape-format"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-rt-kernel" => {
            matches!(
                from,
                "hirsel-core-rt"
                    | "hirsel-rt-host"
                    | "hirsel-core-driver"
                    | "hirsel-pack"
                    | "hirsel-store-retain"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-sdk" => {
            matches!(
                from,
                "hirsel-core-driver" | "hirsel-core-contract-eval" | "hirsel-compute"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-sdk" => {
            matches!(
                to,
                "hirsel-core-ids" | "hirsel-core-layout" | "hirsel-core-syntax"
            ) && kind == Kind::Production
        }
        _ if to == "hirsel-rt-crash-model" => from == "hirsel-core-rt" && kind == Kind::Production,
        (_, Class::TestFixture) => false,
        _ if from == "hirsel-rt-crash-model" => false,
        _ if from == "hirsel-driver-fixtures" => {
            matches!(
                to,
                "hirsel-config-schema"
                    | "hirsel-core-ids"
                    | "hirsel-core-resolve"
                    | "hirsel-tape-format"
            ) && kind == Kind::Production
        }
        (Class::TestFixture, _) => to == "hirsel-core-ids" && kind == Kind::Production,
        _ if from == "hirsel-store-retain" => {
            matches!(
                to,
                "hirsel-code-admission"
                    | "hirsel-code-admission-host"
                    | "hirsel-core-ids"
                    | "hirsel-core-layout"
                    | "hirsel-core-rt"
                    | "hirsel-guard"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-code-admission" => {
            matches!(
                to,
                "hirsel-core-ids"
                    | "hirsel-core-ir"
                    | "hirsel-core-layout"
                    | "hirsel-guard"
                    | "hirsel-meter"
                    | "hirsel-pkg"
                    | "hirsel-zstd"
                    | "hirsel-host-tools"
                    | "hirsel-native-link"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-code-admission-host" => {
            matches!(
                to,
                "hirsel-code-admission"
                    | "hirsel-core-contained"
                    | "hirsel-core-ids"
                    | "hirsel-core-ir"
                    | "hirsel-core-layout"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-compute" => {
            matches!(
                to,
                "hirsel-core-contained"
                    | "hirsel-core-eval"
                    | "hirsel-core-front"
                    | "hirsel-core-ids"
                    | "hirsel-core-ir"
                    | "hirsel-core-layout"
                    | "hirsel-core-materialize"
                    | "hirsel-core-resolve"
                    | "hirsel-llvm-lazy"
                    | "hirsel-sdk"
                    | "hirsel-store"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-store" => {
            matches!(
                to,
                "hirsel-config-schema"
                    | "hirsel-core-ids"
                    | "hirsel-core-net"
                    | "hirsel-dirs"
                    | "hirsel-meter"
            ) && kind == Kind::Production
        }
        _ if from == "hirsel-core-driver" => {
            matches!(
                to,
                "hirsel-core-ids"
                    | "hirsel-core-diag"
                    | "hirsel-envelope"
                    | "hirsel-core-syntax"
                    | "hirsel-core-resolve"
                    | "hirsel-core-front"
                    | "hirsel-core-materialize"
                    | "hirsel-core-ir"
                    | "hirsel-core-layout"
                    | "hirsel-core-net"
                    | "hirsel-core-contained"
                    | "hirsel-core-eval"
                    | "hirsel-tape-format"
                    | "hirsel-mod"
                    | "hirsel-intern"
                    | "hirsel-guard"
                    | "hirsel-cranelift"
                    | "hirsel-llvm-lazy"
                    | "hirsel-launch"
                    | "hirsel-prof"
                    | "hirsel-compiler"
                    | "hirsel-config-schema"
                    | "hirsel-data"
                    | "hirsel-dirs"
                    | "hirsel-zstd"
                    | "hirsel-meter"
                    | "hirsel-store"
                    | "hirsel-code-admission"
                    | "hirsel-code-admission-host"
                    | "hirsel-compute"
            ) || to == "hirsel-core-rt" && kind == Kind::Production
        }
        _ if from == "hirsel-core-materialize" => matches!(
            to,
            "hirsel-core-front"
                | "hirsel-core-ids"
                | "hirsel-core-ir"
                | "hirsel-core-layout"
                | "hirsel-guard"
        ),
        _ if from == "hirsel-core-resolve" => matches!(
            to,
            "hirsel-core-syntax" | "hirsel-core-ids" | "hirsel-guard"
        ),
        _ if from == "hirsel-core-front" => matches!(
            to,
            "hirsel-core-ids"
                | "hirsel-core-ir"
                | "hirsel-core-layout"
                | "hirsel-core-syntax"
                | "hirsel-core-resolve"
                | "hirsel-data"
                | "hirsel-guard"
        ),
        _ if from == "hirsel-core-syntax" => {
            matches!(to, "hirsel-core-ids" | "hirsel-guard")
        }
        (Class::LeafUtility, _) => false,
        _ if from == "hirsel-core-rt" && matches!(to, "hirsel-compiler" | "hirsel-core-eval") => {
            kind == Kind::Production
        }
        _ if from == "hirsel-core-eval" && to == "hirsel-code" => kind == Kind::Production,
        _ if from == "hirsel-data" && to == "hirsel-core-syntax" => kind == Kind::Production,
        (_, Class::LeafUtility) => true,
        (_, Class::Data) => true,
        (Class::Wiring, Class::Implementation) => true,
        (Class::Tool, Class::Wiring | Class::Implementation) => true,
        (Class::Data | Class::Implementation, _) => false,
        (_, Class::Tool) => false,
        (Class::Wiring, Class::Wiring) => false,
    };
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "{kind:?} edge {from} ({source:?}) -> {to} ({target:?})"
        ))
    }
}

fn metadata() -> Value {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let prepared = std::path::Path::new(root).join("tools/buck2/workspace-metadata.json");
    if prepared.is_file() {
        return serde_json::from_slice(&std::fs::read(prepared).unwrap())
            .expect("prepared Cargo metadata JSON");
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(root)
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("cargo metadata JSON")
}

fn edges(metadata: &Value) -> (Vec<String>, Vec<EdgeRow>) {
    let mut members = Vec::new();
    let mut edges = Vec::new();
    for package in metadata["packages"].as_array().expect("packages") {
        let from = package["name"].as_str().expect("package name").to_string();
        let from_library = package["targets"]
            .as_array()
            .expect("targets")
            .iter()
            .flat_map(|target| target["kind"].as_array().expect("target kinds"))
            .any(|kind| {
                matches!(
                    kind.as_str(),
                    Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro")
                )
            });
        for dependency in package["dependencies"].as_array().expect("dependencies") {
            let kind = match dependency["kind"].as_str() {
                None => Kind::Production,
                Some("dev") => Kind::Dev,
                Some("build") => Kind::Build,
                Some(other) => panic!("unknown dependency kind {other}"),
            };
            if from == "hirsel-core-rt" && dependency["name"] == "hirsel-rt-crash-model" {
                assert_eq!(dependency["optional"], true);
                let owners: Vec<_> = package["features"]
                    .as_object()
                    .expect("features")
                    .iter()
                    .filter(|(_, features)| {
                        features
                            .as_array()
                            .expect("feature list")
                            .iter()
                            .any(|feature| feature == "dep:hirsel-rt-crash-model")
                    })
                    .map(|(name, _)| name.as_str())
                    .collect();
                assert_eq!(owners, ["testing"]);
            }
            edges.push(EdgeRow {
                from: from.clone(),
                to: dependency["name"].as_str().expect("dependency name").into(),
                kind,
                workspace: dependency.get("path").is_some_and(|p| !p.is_null()),
                from_library,
            });
        }
        members.push(from);
    }
    (members, edges)
}

#[test]
fn workspace_edges_respect_the_crate_layering() {
    let (members, edges) = edges(&metadata());
    let unclassified: Vec<_> = members.iter().filter(|m| class(m).is_none()).collect();
    assert!(
        unclassified.is_empty(),
        "classify every workspace crate in crates/hirsel-core-driver/tests/layering.rs: {unclassified:?}"
    );
    let stale: Vec<_> = CRATES
        .iter()
        .filter(|(name, _)| !members.iter().any(|m| m == name))
        .collect();
    assert!(
        stale.is_empty(),
        "classified crates that are gone: {stale:?}"
    );
    let mut violations = Vec::new();
    let mut counts = [0usize; 3];
    for edge in edges.iter().filter(|e| e.workspace) {
        counts[edge.kind as usize] += 1;
        if edge.from_library && edge.to == "hirsel-compiler-id" && edge.kind != Kind::Dev {
            violations.push(format!(
                "{:?} edge {} -> {} pulls executable identity into a library",
                edge.kind, edge.from, edge.to
            ));
        } else if let Err(violation) = check_edge(&edge.from, &edge.to, edge.kind) {
            violations.push(violation);
        }
    }
    for edge in &edges {
        if !edge.workspace
            && edge.kind == Kind::Production
            && NO_EXTERNAL_PRODUCTION.contains(&edge.from.as_str())
            && !(matches!(edge.from.as_str(), "hirsel-core-ir" | "hirsel-core-layout")
                && edge.to == "serde")
        {
            violations.push(format!(
                "external production dependency {} -> {}",
                edge.from, edge.to
            ));
        }
    }
    println!(
        "{} workspace crates; workspace edges: {} production, {} dev, {} build",
        members.len(),
        counts[0],
        counts[1],
        counts[2]
    );
    assert!(
        violations.is_empty(),
        "dependency violations: {violations:#?}"
    );
    assert!(
        counts[0] > 0 && counts[1] > 0,
        "metadata parse saw no edges"
    );
}

/// Walks the workspace crates the `hirsel` binary links, from `hirsel-cli-bin`
/// through production edges, and refuses any external dependency they declare
/// that [`NOT_IN_HIRSEL`] names.
#[test]
fn the_hirsel_binary_links_no_sqlite() {
    let (_, edges) = edges(&metadata());
    let mut seen = std::collections::BTreeSet::new();
    let mut linked = vec!["hirsel-cli-bin"];
    let mut violations = Vec::new();
    while let Some(crate_name) = linked.pop() {
        if !seen.insert(crate_name) {
            continue;
        }
        for edge in edges
            .iter()
            .filter(|e| e.from == crate_name && e.kind == Kind::Production)
        {
            if edge.workspace {
                linked.push(edge.to.as_str());
            } else if NOT_IN_HIRSEL.contains(&edge.to.as_str()) {
                violations.push(format!(
                    "the hirsel binary links {} through {}",
                    edge.to, edge.from
                ));
            }
        }
    }
    assert!(violations.is_empty(), "{violations:#?}");
}

#[test]
fn layering_controls() {
    for kind in [Kind::Production, Kind::Build, Kind::Dev] {
        assert!(check_edge("hirsel-core-driver", "hirsel-cli", kind).is_err());
        assert!(check_edge("hirsel-test-runner", "hirsel-cli", kind).is_err());
        assert_eq!(
            check_edge("hirsel-core-driver", "hirsel-test-runner", kind).is_ok(),
            kind == Kind::Dev
        );
    }
    assert!(check_edge("hirsel-cli", "hirsel-core-driver", Kind::Production).is_ok());
    assert!(check_edge("hirsel-cli", "hirsel-test-runner", Kind::Production).is_ok());
    assert!(check_edge("hirsel-test-runner", "hirsel-core-driver", Kind::Production).is_ok());
    assert!(
        check_edge(
            "hirsel-test-runner",
            "hirsel-native-fixtures",
            Kind::Production
        )
        .is_err()
    );
    assert!(check_edge("hirsel-core-driver", "hirsel-core-front", Kind::Production).is_ok());
    assert!(check_edge("hirsel-core-driver", "hirsel-store", Kind::Production).is_ok());
    assert!(
        check_edge(
            "hirsel-store-retain",
            "hirsel-core-driver",
            Kind::Production
        )
        .is_err()
    );
    assert!(
        check_edge(
            "hirsel-code-admission",
            "hirsel-core-driver",
            Kind::Production
        )
        .is_err()
    );
    assert!(
        check_edge(
            "hirsel-code-admission",
            "hirsel-core-contained",
            Kind::Production
        )
        .is_err()
    );
    assert!(check_edge("hirsel-store", "hirsel-meter", Kind::Production).is_ok());
    assert!(check_edge("hirsel-store", "hirsel-core-front", Kind::Production).is_err());
    assert!(check_edge("hirsel-store", "hirsel-pkg", Kind::Production).is_err());
    assert!(check_edge("hirsel-store", "hirsel-core-driver", Kind::Production).is_err());
    assert!(check_edge("hirsel-core-driver", "hirsel-llvm-lazy", Kind::Production).is_ok());
    // The driver reaches LLVM only through the lazily loaded component.
    assert!(check_edge("hirsel-core-driver", "hirsel-llvm", Kind::Production).is_err());
    assert!(
        check_edge(
            "hirsel-core-front",
            "hirsel-core-materialize",
            Kind::Production
        )
        .is_err()
    );
    assert!(check_edge("hirsel-cranelift", "hirsel-core-front", Kind::Production).is_err());
    assert!(check_edge("hirsel-cranelift", "hirsel-core-front", Kind::Dev).is_ok());
    assert!(check_edge("hirsel-core-ir", "hirsel-cranelift", Kind::Production).is_err());
    assert!(check_edge("hirsel-core-ir", "hirsel-core-net", Kind::Production).is_ok());
    assert!(check_edge("hirsel-core-rt", "hirsel-core-net", Kind::Production).is_ok());
    assert!(check_edge("hirsel-core-driver", "hirsel-core-net", Kind::Production).is_ok());
    assert!(check_edge("hirsel-core-front", "hirsel-core-net", Kind::Production).is_err());
    assert!(check_edge("hirsel-core-net", "hirsel-core-rt", Kind::Production).is_err());
    for (from, to) in [
        ("hirsel-core-net", "hirsel-resolver"),
        ("hirsel-launch", "hirsel-resolver"),
        ("hirsel-resolver", "hirsel-core-ids"),
        ("hirsel-cli", "hirsel-tls"),
        ("hirsel-http", "hirsel-tls"),
        ("hirsel-rt-host", "hirsel-tls"),
        ("hirsel-native-link", "hirsel-guard"),
        ("hirsel-cli-args", "hirsel-guard"),
    ] {
        assert!(check_edge(from, to, Kind::Production).is_ok());
        assert!(check_edge(from, to, Kind::Build).is_err());
    }
    for (from, to) in [
        ("hirsel-core-driver", "hirsel-resolver"),
        ("hirsel-core-driver", "hirsel-tls"),
        ("hirsel-resolver", "hirsel-core-net"),
        ("hirsel-tls", "hirsel-core-ids"),
        ("hirsel-prof", "hirsel-launch"),
    ] {
        assert!(check_edge(from, to, Kind::Production).is_err());
    }
    assert!(check_edge("hirsel-guard", "hirsel-core-ids", Kind::Production).is_err());
    assert!(
        check_edge(
            "hirsel-core-driver",
            "hirsel-core-contract-eval",
            Kind::Production
        )
        .is_err()
    );
    assert!(check_edge("hirsel-new", "hirsel-core-ir", Kind::Production).is_err());
}
