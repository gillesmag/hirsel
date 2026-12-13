//! The environment of every child the launcher starts (docs/spec/launch.md "Child
//! environments"): built from nothing plus the names its kind reads, never the launcher's
//! environment with some names taken out. A name the launcher sets for one child (its
//! descriptors, scratch, image, rights) is set by the code that starts that child.
use hirsel_core_net::{EnvPatterns, ReservedEnv};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// What a child is, which decides the names it inherits.
#[derive(Clone, Copy)]
pub enum Kind<'a> {
    /// A helper (Store helpers, Store control, pack hosts, platform hosts, telemetry
    /// images): every other setting arrives as an argument, a descriptor or a name the
    /// starter sets.
    Helper,
    /// The launcher's own `hirsel` building submitted source.
    Compiler,
    /// An admitted application image binding its grants (install, prepare, serving), with
    /// the patterns of its `Env` grant if it has one, the invocation's reserved `Env`
    /// binding (APP-4), and its own XDG directories.
    Application {
        env: Option<&'a EnvPatterns>,
        reserved: &'a ReservedEnv,
        xdg_home: &'a Path,
        scratch_xdg: bool,
    },
    /// An application image that binds no live grant: describe and preview bind none, and
    /// a recording's replay binds the grants its tape holds.
    Inspection,
}

/// Names every Hirsel runtime child reads from the launcher's environment.
const RUNTIME: &[(&str, &str)] = &[
    (
        "HIRSEL_NETWORK_SETTINGS",
        "the reactor's open-time settings (net.md)",
    ),
    (
        hirsel_rt_kernel::units::UNTIED_WORKERS_ENV,
        "explicit untied worker count override (tasks.md)",
    ),
];

/// Default upper bound on untied worker threads for dev-mode processes and
/// single-purpose platform/fleet helper services when `HIRSEL_UNTIED` is unset.
pub const HELPER_DEFAULT_MAX_WORKERS: usize = hirsel_rt_kernel::units::HELPER_DEFAULT_MAX_WORKERS;

/// Read a positive `HIRSEL_UNTIED` worker count currently configured on `command`.
pub(crate) fn untied_workers(command: &Command) -> Option<usize> {
    command
        .get_envs()
        .find(|(name, _)| *name == hirsel_rt_kernel::units::UNTIED_WORKERS_ENV)
        .and_then(|(_, value)| hirsel_rt_kernel::units::parse_untied_workers(value))
}

/// Apply a default upper bound on untied worker threads for `command` unless a
/// positive `HIRSEL_UNTIED` override is already set on `command` (inherited from
/// the environment or configured explicitly by the caller).
pub fn apply_default_worker_cap(command: &mut Command, max_workers: usize) {
    apply_default_worker_cap_with(
        command,
        max_workers,
        hirsel_rt_kernel::host::sys::allowed_cpu_count(),
    );
}

pub(crate) fn apply_default_worker_cap_with(
    command: &mut Command,
    max_workers: usize,
    allowed_cpus: usize,
) {
    if untied_workers(command).is_some() {
        return;
    }
    let capped = hirsel_rt_kernel::units::capped_default_workers(max_workers, allowed_cpus);
    command.env(
        hirsel_rt_kernel::units::UNTIED_WORKERS_ENV,
        capped.to_string(),
    );
}

/// Names every child that runs work on the host (helpers, applications binding their
/// grants) reads from the launcher's environment. Inspection reads none of them.
const WORKER: &[(&str, &str)] = &[(
    "TMPDIR",
    "the launcher's temporary directory: a staged join points it at its private scratch",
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

/// Each XDG base an application's `xdg-*` directory grants resolve under, and its
/// directory below the application's `.xdg` (launch.md "Launcher-resolved directories").
/// The launcher's own bases are its credentials and caches, never the application's.
pub(crate) const XDG_BASES: [(&str, &str); 4] = [
    ("XDG_CONFIG_HOME", "config"),
    ("XDG_CACHE_HOME", "cache"),
    ("XDG_DATA_HOME", "data"),
    ("XDG_STATE_HOME", "state"),
];

/// Makes an application's XDG bases under the open home's `.xdg`, opening each component
/// without following a link: a `.xdg` or base that is a link, or not a directory, refuses
/// the start. `shown` is the home's path, for the refusal.
pub(crate) fn make_xdg_bases(
    workdir: std::os::fd::BorrowedFd<'_>,
    shown: &Path,
) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    use std::os::fd::{AsFd, BorrowedFd};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let open = |parent: BorrowedFd<'_>, name: &str, below: &str| {
        match mkdirat(parent, name, Mode::RWXU) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(std::io::Error::from(error)),
        }
        openat(parent, name, flags, Mode::empty()).map_err(|error| {
            std::io::Error::other(format!(
                "{}/{below} is a link or not a directory: {error}",
                shown.display()
            ))
        })
    };
    let root = open(workdir, ".xdg", ".xdg")?;
    for (_, base) in XDG_BASES {
        open(root.as_fd(), base, &format!(".xdg/{base}"))?;
    }
    Ok(())
}

pub(crate) fn make_scratch_xdg(scratch: &Path) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags, open};
    use std::os::fd::AsFd;

    std::fs::create_dir_all(scratch)?;
    let dir = open(
        scratch,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    make_xdg_bases(dir.as_fd(), scratch)
}

/// Refuses, before any start, a reserved name the `Env` grant does not cover (a binding
/// never widens it) or one the launcher sets or passes on itself.
pub(crate) fn check_reserved(
    env: Option<&EnvPatterns>,
    reserved: &ReservedEnv,
) -> std::io::Result<()> {
    for (name, _) in reserved.entries() {
        let owned = [RUNTIME, WORKER]
            .iter()
            .any(|list| list.iter().any(|(listed, _)| *listed == name))
            || XDG_BASES.iter().any(|(listed, _)| *listed == name);
        if owned || !env.is_some_and(|env| env.covers(name)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("reserved Env {name} is outside the program's Env grant"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn application<'a>(
    env: Option<&'a EnvPatterns>,
    reserved: &'a ReservedEnv,
    workdir: std::os::fd::BorrowedFd<'_>,
    shown: &'a Path,
    scratch: Option<&'a Path>,
) -> std::io::Result<Kind<'a>> {
    check_reserved(env, reserved)?;
    if let Some(home) = scratch {
        make_scratch_xdg(home)?;
    } else {
        make_xdg_bases(workdir, shown)?;
    }
    Ok(Kind::Application {
        env,
        reserved,
        xdg_home: scratch.unwrap_or(shown),
        scratch_xdg: scratch.is_some(),
    })
}

/// Whether `name` is one every Hirsel runtime child reads from its starter's environment.
pub fn runtime(name: &str) -> bool {
    RUNTIME.iter().any(|(listed, _)| *listed == name)
}

/// Resolve an environment Secret in the application's launch environment before
/// the launcher sends it to a shared helper. Only the designated value crosses.
pub(crate) fn packed_secret(name: &str, xdg_home: &Path, dev: bool) -> Option<std::ffi::OsString> {
    if dev {
        return (!hirsel_core_net::toolchain_name(name) || runtime(name))
            .then(|| std::env::var_os(name))
            .flatten();
    }
    if let Some((_, dir)) = XDG_BASES.iter().find(|(key, _)| *key == name) {
        return Some(xdg_home.join(".xdg").join(dir).into_os_string());
    }
    Kind::Helper
        .inherits(OsStr::new(name))
        .then(|| std::env::var_os(name))
        .flatten()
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
            Kind::Compiler => listed(COMPILER),
            Kind::Application { env, .. } => {
                listed(RUNTIME) || listed(WORKER) || env.is_some_and(|env| env.covers(name))
            }
        }
    }
}

/// Build a compiler command with only the compiler's allowed environment.
pub fn compiler_command(program: impl AsRef<OsStr>) -> Command {
    command(program, Kind::Compiler)
}

/// Build a single-purpose helper command with a helper's environment and a
/// bounded default untied worker count unless `HIRSEL_UNTIED` is explicitly set.
pub fn helper_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = command(program, Kind::Helper);
    apply_default_worker_cap(&mut command, HELPER_DEFAULT_MAX_WORKERS);
    command
}

/// Production ingress and catalog use the host's default workers. Dev uses the helper cap.
pub(crate) fn platform_command(program: &Path, development: bool) -> Command {
    if development {
        helper_command(program)
    } else {
        command(program, Kind::Helper)
    }
}

/// `program` with an environment of exactly the names `kind` inherits from this process,
/// and an application's own XDG bases.
pub fn command(program: impl AsRef<OsStr>, kind: Kind) -> Command {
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
    if let Kind::Application {
        reserved,
        xdg_home,
        scratch_xdg,
        ..
    } = kind
    {
        use std::os::unix::ffi::OsStrExt;
        for (name, value) in reserved.entries() {
            match value {
                Some(value) => command.env(name, OsStr::from_bytes(value)),
                None => command.env_remove(name),
            };
        }
        if scratch_xdg {
            command.env(hirsel_rt_host::entry::APPLICATION_XDG_HOME, xdg_home);
        }
        let root = xdg_home.join(".xdg");
        for (name, dir) in XDG_BASES {
            command.env(name, root.join(dir));
        }
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_rt_kernel::units::UNTIED_WORKERS_ENV;

    #[test]
    fn runtime_allowlist_propagates_hirsel_untied() {
        assert!(runtime(UNTIED_WORKERS_ENV));
    }

    #[test]
    fn default_worker_cap_bounds_wide_hosts_and_preserves_explicit_override() {
        let mut uncapped = command("/bin/true", Kind::Helper);
        uncapped.env_remove(UNTIED_WORKERS_ENV);
        apply_default_worker_cap_with(&mut uncapped, HELPER_DEFAULT_MAX_WORKERS, 32);
        assert_eq!(untied_workers(&uncapped), Some(4));

        let mut small_host = command("/bin/true", Kind::Helper);
        small_host.env_remove(UNTIED_WORKERS_ENV);
        apply_default_worker_cap_with(&mut small_host, HELPER_DEFAULT_MAX_WORKERS, 2);
        assert_eq!(untied_workers(&small_host), Some(2));

        // Explicit positive HIRSEL_UNTIED (larger or smaller than cap) is always honored.
        for explicit in [1usize, 16, 32] {
            let mut overridden = command("/bin/true", Kind::Helper);
            overridden.env(UNTIED_WORKERS_ENV, explicit.to_string());
            apply_default_worker_cap_with(&mut overridden, HELPER_DEFAULT_MAX_WORKERS, 32);
            assert_eq!(untied_workers(&overridden), Some(explicit));
        }

        // Zero or non-numeric values do not block applying the default cap.
        for invalid in ["0", "bad"] {
            let mut malformed = command("/bin/true", Kind::Helper);
            malformed.env(UNTIED_WORKERS_ENV, invalid);
            apply_default_worker_cap_with(&mut malformed, HELPER_DEFAULT_MAX_WORKERS, 32);
            assert_eq!(untied_workers(&malformed), Some(4));
        }
    }
}
