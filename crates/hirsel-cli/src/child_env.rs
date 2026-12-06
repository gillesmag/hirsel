//! The environment of every child the launcher starts (docs/spec/launch.md "Child
//! environments"): built from nothing plus the names its kind reads, never the launcher's
//! environment with some names taken out. A name the launcher sets for one child (its
//! descriptors, scratch, image, rights) is set by the code that starts that child.
use hirsel_core_net::EnvPatterns;
use std::ffi::OsStr;
use std::process::Command;

/// What a child is, which decides the names it inherits.
#[derive(Clone, Copy)]
pub(crate) enum Kind<'a> {
    /// A helper (Store helpers, Store control, pack hosts, platform hosts, telemetry
    /// images): every other setting arrives as an argument, a descriptor or a name the
    /// starter sets.
    Helper,
    /// The launcher's own `hirsel` building submitted source.
    Compiler,
    /// An admitted application image, with the patterns of its `Env` grant if it has one.
    Application(Option<&'a EnvPatterns>),
}

/// Names every Hirsel runtime child reads from the launcher's environment.
const RUNTIME: &[(&str, &str)] = &[(
    "HIRSEL_NETWORK_SETTINGS",
    "the reactor's open-time settings (net.md)",
)];

/// Names the compiler reads from the launcher's environment.
const COMPILER: &[(&str, &str)] = &[
    (
        "HOME",
        "the base of the shared package cache and registry state",
    ),
    ("XDG_CACHE_HOME", "the shared package cache (cli.md)"),
    (
        "XDG_CONFIG_HOME",
        "the operator's registry and toolchain configuration",
    ),
    ("XDG_STATE_HOME", "registry trust state and the hpack key"),
    (
        "XDG_RUNTIME_DIR",
        "the compiler's private runtime directory",
    ),
    (
        "HIRSEL_CACHE_DIR",
        "an absolute override of the package cache (cli.md)",
    ),
    ("HIRSEL_HOME", "the toolchain home (cli.md)"),
    ("HIRSEL_OFFLINE", "forbids all transport (cli.md)"),
    ("HIRSEL_JOBS", "caps the compile and link width (cli.md)"),
    ("PATH", "finds the system linker"),
    ("TMPDIR", "where the build puts its scratch"),
];

/// Names an application image reads beyond `RUNTIME`.
const APPLICATION: &[(&str, &str)] = &[
    (
        "HOME",
        "the base of an `xdg-*` directory grant when its variable is unset",
    ),
    (
        "XDG_CONFIG_HOME",
        "the base of an `xdg-config` directory grant",
    ),
    (
        "XDG_CACHE_HOME",
        "the base of an `xdg-cache` directory grant",
    ),
    ("XDG_DATA_HOME", "the base of an `xdg-data` directory grant"),
    (
        "XDG_STATE_HOME",
        "the base of an `xdg-state` directory grant",
    ),
];

/// Prefixes no `Env` grant carries in: `HIRSEL_` names are the toolchain's own (child
/// protocol, operator credentials) and `LISTEN_` names are the launcher's activation.
const RESERVED: [&str; 2] = ["HIRSEL_", "LISTEN_"];

impl Kind<'_> {
    fn inherits(self, name: &OsStr) -> bool {
        let Some(name) = name.to_str() else {
            return false;
        };
        let listed = |list: &[(&str, &str)]| list.iter().any(|(listed, _)| *listed == name);
        match self {
            Kind::Helper => listed(RUNTIME),
            Kind::Compiler => listed(COMPILER),
            Kind::Application(env) => {
                listed(RUNTIME)
                    || listed(APPLICATION)
                    || env.is_some_and(|env| {
                        env.covers(name) && !RESERVED.iter().any(|p| name.starts_with(p))
                    })
            }
        }
    }
}

/// `program` with an environment of exactly the names `kind` inherits from this process.
pub(crate) fn command(program: impl AsRef<OsStr>, kind: Kind) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    for (name, value) in std::env::vars_os() {
        if kind.inherits(&name) {
            command.env(name, value);
        }
    }
    command
}
