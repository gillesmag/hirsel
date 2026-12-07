#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Class {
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

pub(super) const CRATES: &[(&str, Class)] = &[
    ("hirsel-guard", Class::LeafUtility),
    ("hirsel-stack", Class::LeafUtility),
    // The one HTTPS client: rustls over native roots.
    ("hirsel-http", Class::LeafUtility),
    ("hirsel-client", Class::LeafUtility),
    // Zstandard frames, read only under a caller's byte cap.
    ("hirsel-zstd", Class::LeafUtility),
    ("hirsel-dirs", Class::LeafUtility),
    ("hirsel-durable-publish", Class::LeafUtility),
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
    ("hirsel-pkg-registry", Class::Implementation),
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
    ("hirsel-cli-launcher", Class::Wiring),
    ("hirsel-cli-operator", Class::Implementation),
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
