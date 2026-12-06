//! The environment of every child the launcher starts (docs/spec/launch.md "Child
//! environments"): built from nothing plus the names its kind reads, never the launcher's
//! environment with some names taken out. A name the launcher sets for one child (its
//! descriptors, scratch, image, rights) is set by the code that starts that child.
use hirsel_core_net::EnvPatterns;
use std::ffi::OsStr;
use std::path::Path;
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
    /// An admitted application image binding its grants (install, prepare, serving), with
    /// the patterns of its `Env` grant if it has one, in its absolute working directory
    /// `workdir`.
    Application {
        env: Option<&'a EnvPatterns>,
        workdir: &'a Path,
    },
    /// An application image that binds no live grant: describe and preview bind none, and
    /// a recording's replay binds the grants its tape holds.
    Inspection,
    /// The operator CLI's `fleet bucket` re-run as one maintenance phase, which reads the
    /// operator's S3 coordinates and, at preflight, the credential it seals.
    FleetPhase,
}

/// Names every Hirsel runtime child reads from the launcher's environment.
const RUNTIME: &[(&str, &str)] = &[(
    "HIRSEL_NETWORK_SETTINGS",
    "the reactor's open-time settings (net.md)",
)];

/// Names every child that runs work on the host (helpers, applications binding their
/// grants) reads from the launcher's environment. Inspection reads none of them.
const WORKER: &[(&str, &str)] = &[(
    "TMPDIR",
    "the launcher's temporary directory: a staged join points it at its private scratch",
)];

/// Names the Fleet Bucket maintenance phase reads from the operator's environment.
const FLEET_PHASE: &[(&str, &str)] = &[
    ("AWS_REGION", "the Bucket's region"),
    (
        "AWS_DEFAULT_REGION",
        "the Bucket's region, when AWS_REGION is unset",
    ),
    ("AWS_ENDPOINT_URL_S3", "the Bucket's S3 endpoint"),
    (
        "AWS_ENDPOINT_URL",
        "the Bucket's endpoint, when AWS_ENDPOINT_URL_S3 is unset",
    ),
    (
        "AWS_ACCESS_KEY_ID",
        "the access key preflight seals as the Fleet worker credential",
    ),
    ("AWS_SECRET_ACCESS_KEY", "its secret"),
    ("AWS_SESSION_TOKEN", "its session token"),
    (
        "AWS_CREDENTIAL_EXPIRATION",
        "when a session credential expires",
    ),
    (
        "HIRSEL_FLEET_RECOVERY_RECIPIENT",
        "the recovery recipient of a host whose vault preflight initializes",
    ),
];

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

/// Each XDG base an application's `xdg-*` directory grants resolve under, and its
/// directory below the application's `.xdg` (launch.md "Launcher-resolved directories").
/// The launcher's own bases are its credentials and caches, never the application's.
pub(crate) const XDG_BASES: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_CACHE_HOME", "cache"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
];

/// Makes an application's XDG bases under `workdir`'s `.xdg`, opening each component
/// without following a link: a `.xdg` or base that is a link, or not a directory, refuses
/// the start, so an `xdg-*` grant never resolves outside the working directory.
pub(crate) fn make_xdg_bases(workdir: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let open = |parent: &std::os::fd::OwnedFd, name: &str, shown: &str| {
        match mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(std::io::Error::from(error)),
        }
        openat(parent, name, flags, Mode::empty()).map_err(|error| {
            std::io::Error::other(format!(
                "{}/{shown} is a link or not a directory: {error}",
                workdir.display()
            ))
        })
    };
    let workdir_fd = openat(
        CWD,
        workdir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let root = open(&workdir_fd, ".xdg", ".xdg")?;
    for (_, base) in XDG_BASES {
        open(&root, base, &format!(".xdg/{base}"))?;
    }
    Ok(())
}

/// Whether `name` is one every Hirsel runtime child reads from its starter's environment.
pub(crate) fn runtime(name: &str) -> bool {
    RUNTIME.iter().any(|(listed, _)| *listed == name)
}

impl Kind<'_> {
    fn inherits(self, name: &OsStr) -> bool {
        let Some(name) = name.to_str() else {
            return false;
        };
        let listed = |list: &[(&str, &str)]| list.iter().any(|(listed, _)| *listed == name);
        match self {
            Kind::Inspection => listed(RUNTIME),
            Kind::Helper => listed(RUNTIME) || listed(WORKER),
            Kind::FleetPhase => listed(RUNTIME) || listed(WORKER) || listed(FLEET_PHASE),
            Kind::Compiler => listed(COMPILER),
            Kind::Application { env, .. } => {
                listed(RUNTIME) || listed(WORKER) || env.is_some_and(|env| env.covers(name))
            }
        }
    }
}

/// `program` with an environment of exactly the names `kind` inherits from this process,
/// and an application's own XDG bases.
pub(crate) fn command(program: impl AsRef<OsStr>, kind: Kind) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "the one constructor of a child's command, which clears the environment next"
    )]
    let mut command = Command::new(program);
    command.env_clear();
    for (name, value) in std::env::vars_os() {
        if kind.inherits(&name) {
            command.env(name, value);
        }
    }
    if let Kind::Application { workdir, .. } = kind {
        let root = workdir.join(".xdg");
        for (name, dir) in XDG_BASES {
            command.env(name, root.join(dir));
        }
    }
    command
}
