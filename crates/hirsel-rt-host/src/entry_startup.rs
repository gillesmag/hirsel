//! Startup refusals: what stops a run before main, and their `not started: ` lines.
use super::{Grant, OsConfig, OsProvider, Provider, Requirement, View, bytes, io};
use crate::os::directory_grant::{self, Directory};
use hirsel_core_ids::{
    host_op::DIR_READ_ONLY,
    launch::{
        FIRST_INHERITED_FD, GRANT_NAMES, GrantKind, INHERITED_SLOT, INSTALLED_DIR_MARKER,
        READ_ONLY_DIR_PREFIX, SIM_DIR_SLOT, XDG_FORMS, path_grant_refusal, xdg_slot,
    },
};
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) fn prepare_host() -> io::Result<()> {
    // Arm the parent-death notification before acquiring store authority.
    if let Some(parent) = std::env::var_os("HIRSEL_HOST_PID") {
        let expected = parent
            .to_str()
            .and_then(|pid| pid.parse::<libc::pid_t>().ok())
            // A contained serving child has the container init as parent.
            .filter(|pid| *pid > 0)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
        hirsel_rt_kernel::host::sys::exit_with_parent(expected)?;
    }
    hirsel_rt_kernel::host::sys::raise_fd_limit();
    Ok(())
}

/// # Safety
/// The launcher pins the requirements and operation table until startup returns.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(super) unsafe fn requirements(input: &OsConfig, describe: bool) -> io::Result<&[Requirement]> {
    if input.parameters_len == 0 {
        return Ok(&[]);
    }
    // SAFETY: the input has the launcher-owned tables promised by the caller.
    let (requirements, cred_ops) = unsafe {
        (
            std::slice::from_raw_parts(input.parameters, input.parameters_len),
            input.cred_ops.as_ref(),
        )
    };
    if !describe
        && let Some(ops) = cred_ops
        && requirements
            .iter()
            .any(|requirement| requirement.is(GrantKind::Cred))
    {
        (ops.check_settings)()?;
    }
    Ok(requirements)
}

pub enum StartupError {
    Io(io::Error),
    /// A path from a grant that could not be opened.
    PathGrant(String, io::Error),
    /// Every grant main's parameters need and the run cannot give, in
    /// parameter order: the run names them all at once.
    Missing(Vec<Missing>),
    NetRules,
    UnixProbe(io::Error),
    EnvPatterns,
    EnvSecretOverlap(String),
    /// A Dir grant, by its designation, whose root is a Secret's source file
    /// or one of its ancestors, and that source file (TLS-5).
    DirSecretOverlap(String, String),
    UnsupportedHostOpenat2(io::Error),
    Exec(String),
    /// A process argument that is not UTF-8, by its index in the process
    /// argv: the program name is 0 and private options are counted.
    NonUtf8Arg(usize),
    /// A launcher-resolved directory with no base or an invalid name: its line.
    Xdg(String),
    /// A launcher service that is present but malformed, and what is wrong.
    Malformed(LauncherService, &'static str),
}

/// A service only a Hirsel launcher hands a built executable, for its grants.
/// The executable never starts one itself.
#[derive(Clone, Copy)]
pub(crate) enum LauncherService {
    /// The resolver channel: a Net grant with a `Resolve` rule, or a `Cred`
    /// whose STS endpoint is a DNS name.
    Resolver,
    /// The compiler worker designation: a `Compiler` grant.
    Compiler,
    /// The platform host's `places` stream: a `Places` or `places.Seed` grant.
    Places,
}

impl LauncherService {
    fn noun(self) -> &'static str {
        match self {
            Self::Resolver => "resolver",
            Self::Compiler => "compiler worker",
            Self::Places => "places service",
        }
    }

    /// How the refusal tells the invoker to give the run this service.
    fn remedy(self) -> &'static str {
        match self {
            Self::Places => "; run it under a platform host, hirsel dev or hirsel test\n",
            Self::Resolver | Self::Compiler => START_UNDER_LAUNCHER,
        }
    }
}

const START_UNDER_LAUNCHER: &str = "; start it with `hirsel launcher run IMAGE`\n";

/// One parameter of main that the run cannot grant, by its index.
pub(crate) enum Missing {
    /// The run's configuration has no grant for it.
    Grant { index: usize, kind: u8 },
    /// Its Secret grant's source is missing, unreadable or empty: the
    /// refusal names that environment variable or file.
    Secret(usize, Box<str>),
    /// Its grant needs a launcher service the run was not given.
    Launcher(usize, LauncherService),
}

/// The launcher services a run was given, and which grants need them (LAUNCH).
pub(crate) struct Services {
    /// The launcher sent the resolver channel.
    pub resolver: bool,
    /// The run's Net rules resolve names.
    pub resolves: bool,
    /// A Cred grant may resolve its STS host (not an install or prepare run).
    pub cred: bool,
    /// The compiler worker was designated, or the build has no Compiler grant.
    pub compiler: bool,
    /// The launcher passed the platform host's `places` stream.
    pub places: bool,
}

impl Services {
    /// The launcher service grant `i` of `kind` needs and was not given.
    /// `cred` is a Cred grant's operations and source.
    fn missing(
        &self,
        i: usize,
        kind: u8,
        cred: Option<(&crate::cred::GrantOperations, &[u8])>,
    ) -> Option<Missing> {
        let needs_resolver = match GrantKind::from_tag(kind) {
            Some(GrantKind::Net) => self.resolves,
            Some(GrantKind::Cred) => {
                self.cred && cred.is_some_and(|(ops, source)| (ops.needs_resolver)(source))
            }
            Some(GrantKind::Compiler) if !self.compiler => {
                return Some(Missing::Launcher(i, LauncherService::Compiler));
            }
            Some(GrantKind::Places | GrantKind::Seed | GrantKind::Hub | GrantKind::ChildCall)
                if !self.places =>
            {
                return Some(Missing::Launcher(i, LauncherService::Places));
            }
            _ => false,
        };
        (needs_resolver && !self.resolver)
            .then_some(Missing::Launcher(i, LauncherService::Resolver))
    }

    /// Binds main's Secret and Cred grants and lists, in parameter order, each
    /// grant the run cannot give.
    ///
    /// # Safety
    /// `requirements` are `input`'s, and its grant records are the linked ones.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(super) unsafe fn bind(
        &self,
        input: &OsConfig,
        requirements: &[Requirement],
        secrets: &mut Bindings<crate::secret::Granted>,
        creds: &mut Bindings<crate::cred::Granted>,
        mut scope: GrantScope<'_>,
    ) -> Vec<Missing> {
        let mut unread = Vec::new();
        for (i, requirement) in requirements.iter().enumerate() {
            if requirement.is(GrantKind::Hub) && !requirement.bound_hub()
                || requirement.is(GrantKind::ChildCall) && !requirement.bound_child_call()
            {
                unread.push(Missing::Grant {
                    index: i,
                    kind: requirement.kind,
                });
                continue;
            }
            let cred =
                if requirement.is(GrantKind::Cred) && requirement.index < input.cred_grants_len {
                    // SAFETY: the linked Cred operations, and a record bounds-checked
                    // against the linked Cred records.
                    let record = unsafe { &*input.cred_grants.add(requirement.index) };
                    unsafe { input.cred_ops.as_ref() }.map(|ops| (ops, unsafe { bytes(record[1]) }))
                } else {
                    None
                };
            if let Some(missing) = self.missing(i, requirement.kind, cred) {
                unread.push(missing);
                continue;
            }
            // SAFETY: bind_record bounds-checks each linked record.
            let binding = unsafe {
                match requirement.grant() {
                    Some(GrantKind::Secret) => bind_record(
                        input.secret_ops.as_ref().map(|ops| ops.bind),
                        input.secret_grants,
                        input.secret_grants_len,
                        requirement.index,
                        secrets,
                        (scope.0.as_deref_mut(), scope.1),
                    ),
                    Some(GrantKind::Cred) => bind_record(
                        input.cred_ops.as_ref().map(|ops| ops.bind),
                        input.cred_grants,
                        input.cred_grants_len,
                        requirement.index,
                        creds,
                        (scope.0.as_deref_mut(), scope.1),
                    ),
                    _ => continue,
                }
            };
            if let Err(detail) = binding {
                unread.push(Missing::unbound(i, requirement.kind, detail));
            }
        }
        unread
    }
}

impl Missing {
    /// A grant the binding refused, with its Secret source's refusal if any.
    fn unbound(index: usize, kind: u8, detail: Option<Box<str>>) -> Self {
        match detail {
            Some(detail) => Self::Secret(index, detail),
            None => Self::Grant { index, kind },
        }
    }

    fn index(&self) -> usize {
        match self {
            Self::Grant { index, .. } | Self::Secret(index, _) | Self::Launcher(index, _) => *index,
        }
    }
}
impl From<io::Error> for StartupError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl StartupError {
    pub(crate) fn path_grant(grant: &str, path: &Path, error: io::Error) -> Self {
        Self::PathGrant(
            path_grant_refusal(grant, path, Path::new(""), &error),
            error,
        )
    }

    /// The kind of the error `into_io` gives.
    pub(super) fn kind(&self) -> io::ErrorKind {
        match self {
            Self::Io(error)
            | Self::PathGrant(_, error)
            | Self::UnsupportedHostOpenat2(error)
            | Self::UnixProbe(error) => error.kind(),
            Self::Exec(_) | Self::Xdg(_) | Self::Malformed(..) => io::ErrorKind::Other,
            Self::NonUtf8Arg(_) => io::ErrorKind::InvalidData,
            Self::Missing(_)
            | Self::NetRules
            | Self::EnvPatterns
            | Self::EnvSecretOverlap(_)
            | Self::DirSecretOverlap(..) => io::ErrorKind::PermissionDenied,
        }
    }

    pub(super) fn into_io(self) -> io::Error {
        match self {
            Self::Io(error)
            | Self::PathGrant(_, error)
            | Self::UnsupportedHostOpenat2(error)
            | Self::UnixProbe(error) => error,
            Self::Exec(reason) | Self::Xdg(reason) => io::Error::other(reason),
            Self::Malformed(_, detail) => io::Error::other(detail),
            Self::NonUtf8Arg(_) => io::Error::from_raw_os_error(libc::EILSEQ),
            Self::Missing(_)
            | Self::NetRules
            | Self::EnvPatterns
            | Self::EnvSecretOverlap(_)
            | Self::DirSecretOverlap(..) => io::Error::from_raw_os_error(libc::EACCES),
        }
    }
}

/// # Safety
/// `names` points to one valid UTF-8 name `View` per main parameter, covering every index `error`
/// reports missing.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn report_startup(error: StartupError, stderr: i32, names: *const View) {
    use std::io::Write;
    let mut line = b"not started: ".to_vec();
    match error {
        StartupError::UnixProbe(error) => {
            let _ = writeln!(line, "{error}");
        }
        StartupError::NetRules => {
            line.extend_from_slice(b"Net requires --grant ");
            line.extend_from_slice(hirsel_core_net::RULE_SYNTAX.as_bytes());
            line.push(b'\n');
        }
        StartupError::EnvPatterns => {
            line.extend_from_slice(hirsel_core_net::EnvPatterns::SYNTAX.as_bytes());
            line.push(b'\n');
        }
        StartupError::EnvSecretOverlap(name) => {
            let _ = writeln!(line, "Env grant covers Secret source variable {name:?}");
        }
        StartupError::DirSecretOverlap(dir, source) => {
            let _ = writeln!(
                line,
                "Dir grant {dir:?} exposes Secret source file {source:?}"
            );
        }
        StartupError::Missing(missing) => {
            // One line per missing grant, each with the `not started: ` prefix.
            line.clear();
            for missing in missing {
                line.extend_from_slice(b"not started: grant ");
                // SAFETY: emitter supplies one valid UTF-8 name per main parameter.
                let name = unsafe { bytes(*names.add(missing.index())) };
                if let Missing::Grant { kind, .. } = missing
                    && let Some(capability) = GRANT_NAMES.get(usize::from(kind))
                {
                    line.push(b'`');
                    line.extend_from_slice(capability.as_bytes());
                    line.extend_from_slice(b"` for parameter ");
                }
                line.push(b'`');
                line.extend_from_slice(name);
                line.push(b'`');
                match missing {
                    Missing::Grant { kind, .. } => {
                        line.extend_from_slice(b" is not in the run's configuration");
                        let kind = GrantKind::from_tag(kind);
                        match kind {
                            Some(GrantKind::Dir) => line.extend_from_slice(b"; pass --dir PATH"),
                            Some(GrantKind::Cores) => {
                                line.extend_from_slice(b"; pass --grant Cores=N")
                            }
                            Some(GrantKind::Net) => line.extend_from_slice(
                                b"; for example, pass --grant 'Net=Connect 127.0.0.1/32 8080-8080'",
                            ),
                            Some(GrantKind::Secret) => {
                                line.extend_from_slice(b"; for example, pass --grant 'Secret:");
                                line.extend_from_slice(name);
                                line.extend_from_slice(b"=env:APP_KEY verify'");
                            }
                            Some(GrantKind::Env) => {
                                line.extend_from_slice(b"; for example, pass --grant 'Env=APP_*'")
                            }
                            Some(
                                kind @ (GrantKind::Clock
                                | GrantKind::Random
                                | GrantKind::Stdout
                                | GrantKind::Stderr
                                | GrantKind::Stdin
                                | GrantKind::Process
                                | GrantKind::Tasks
                                | GrantKind::Telemetry
                                | GrantKind::Handover
                                | GrantKind::Compiler),
                            ) => {
                                if let Some(capability) = GRANT_NAMES.get(usize::from(kind as u8)) {
                                    line.extend_from_slice(b"; pass --grant ");
                                    line.extend_from_slice(capability.as_bytes());
                                }
                            }
                            _ => {}
                        }
                    }
                    Missing::Secret(_, detail) => {
                        line.push(b' ');
                        line.extend_from_slice(detail.as_bytes());
                    }
                    Missing::Launcher(_, service) => {
                        line.extend_from_slice(b" needs the launcher's ");
                        line.extend_from_slice(service.noun().as_bytes());
                        line.extend_from_slice(service.remedy().as_bytes());
                        continue;
                    }
                }
                line.push(b'\n');
            }
        }
        StartupError::Malformed(service, detail) => {
            let _ = write!(
                line,
                "the launcher's {} is malformed: {detail}{}",
                service.noun(),
                service.remedy()
            );
        }
        StartupError::UnsupportedHostOpenat2(_) => {
            line.extend_from_slice(
                b"Dir requires openat2 (Linux 5.6 or later, permitted by the sandbox)\n",
            );
        }
        StartupError::Exec(reason)
        | StartupError::Xdg(reason)
        | StartupError::PathGrant(reason, _) => {
            line.extend_from_slice(reason.as_bytes());
            line.push(b'\n');
        }
        StartupError::NonUtf8Arg(n) => {
            let _ = writeln!(line, "argument {n} is not valid UTF-8");
        }
        StartupError::Io(error) => {
            let _ = writeln!(line, "host grants could not be configured: {error}");
        }
    }
    let message = String::from_utf8_lossy(&line)
        .trim_end_matches('\n')
        .to_owned();
    hirsel_rt_kernel::outcome::write_record(
        &hirsel_rt_kernel::outcome::OutcomeRecord::NotStarted { message },
    );
    // SAFETY: the configured diagnostic fd and line live through this write.
    unsafe { crate::os::diagnostic(stderr, line.as_ptr(), line.len()) };
}
/// Own the descriptor a launch passed for an inherited slot, and keep it from
/// the run's children. A slot the launch did not pass is EBADF.
/// Receives the launcher's `places` stream. The driver links these operations
/// only into a build whose launch plan takes the stream: a grant that uses it, or
/// a closure that accepts same-host links (`LaunchPlan::uses_places_stream`).
pub struct PlacesOperations {
    pub(crate) receive: fn() -> Result<Option<OwnedFd>, StartupError>,
    /// Starts the client over the received stream.
    pub(crate) start: fn(
        OwnedFd,
        Option<OwnedFd>,
        &[Requirement],
        &hirsel_core_ids::launch::Metadata,
    ) -> Result<crate::places::Started, &'static str>,
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_places_ops: PlacesOperations = PlacesOperations {
    receive: receive_places,
    start: crate::places::start,
};

/// A build that does not take the `places` stream refuses its carrier.
pub(crate) fn refuse_unused_places() -> Result<(), StartupError> {
    match std::env::var_os(hirsel_core_ids::launch::PLACES_ENV) {
        Some(_) => Err(unused_places()),
        None => Ok(()),
    }
}

fn unused_places() -> StartupError {
    StartupError::Malformed(
        LauncherService::Places,
        "HIRSEL_PLACES is set, but this program does not take the places stream",
    )
}

/// The launcher's `places` stream (`HIRSEL_PLACES`), received only by a build
/// linked with these operations. A present but malformed carrier refuses startup.
fn receive_places() -> Result<Option<OwnedFd>, StartupError> {
    let Some(value) = std::env::var_os(hirsel_core_ids::launch::PLACES_ENV) else {
        return Ok(None);
    };
    let malformed = |detail| StartupError::Malformed(LauncherService::Places, detail);
    let fd = value
        .to_str()
        .filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|text| text.parse::<i32>().ok())
        .ok_or_else(|| malformed("HIRSEL_PLACES is not a descriptor number"))?;
    // SAFETY: F_GETFD only reads the descriptor's flags.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(malformed("the places descriptor is not open"));
    }
    let stream = std::os::unix::net::UnixStream::from(take_inherited(fd)?);
    if !crate::host::resolver::stream_socket(&stream) {
        return Err(malformed(
            "the places descriptor is not a Unix stream socket",
        ));
    }
    Ok(Some(stream.into()))
}

/// The staged asset tree the launcher passed (`HIRSEL_ASSETS`). The launcher hands a tree
/// only to a start that binds grants, so a describing, previewing or preparing run takes
/// none.
pub(crate) fn receive_assets() -> Result<Option<OwnedFd>, StartupError> {
    receive_directory(hirsel_core_ids::launch::ASSETS_ENV)
}

/// The Store directory the launcher passed (`HIRSEL_STORE`) to a deployed Place's serving
/// or install start.
pub(crate) fn receive_store() -> Result<Option<OwnedFd>, StartupError> {
    receive_directory(hirsel_core_ids::launch::STORE_ENV)
}

pub(crate) fn receive_retention<const RETAIN: bool>(
    opening: bool,
) -> Result<Vec<u8>, StartupError> {
    use hirsel_core_ids::launch::{MAX_RETENTION_DELIVERY, RETENTION_ENV, RETENTION_FD};
    receive_file::<RETAIN>(opening, RETENTION_ENV, RETENTION_FD, MAX_RETENTION_DELIVERY)
}

pub(crate) fn receive_hub_bindings<const RETAIN: bool>(
    serving: bool,
) -> Result<Vec<u8>, StartupError> {
    use hirsel_core_ids::launch::{HUB_BINDINGS_ENV, HUB_BINDINGS_FD, MAX_HUB_BINDINGS};
    receive_file::<RETAIN>(serving, HUB_BINDINGS_ENV, HUB_BINDINGS_FD, MAX_HUB_BINDINGS)
}

fn receive_file<const RETAIN: bool>(
    opening: bool,
    name: &str,
    fd: i32,
    maximum: u64,
) -> Result<Vec<u8>, StartupError> {
    use std::io::Read;
    let Some(value) = std::env::var_os(name) else {
        return Ok(Vec::new());
    };
    if !opening || value != std::ffi::OsStr::new(&fd.to_string()) {
        return Err(StartupError::Exec(format!("invalid {name} descriptor")));
    }
    let file = std::fs::File::from(take_inherited(fd)?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > maximum {
        return Err(StartupError::Exec(format!("invalid {name} delivery size")));
    }
    let mut raw = Vec::new();
    let mut limited = file.take(maximum + 1);
    let received = if RETAIN {
        limited.read_to_end(&mut raw)? as u64
    } else {
        io::copy(&mut limited, &mut io::sink())?
    };
    if received != meta.len() {
        return Err(StartupError::Exec(format!("changed {name} delivery")));
    }
    Ok(raw)
}

/// An inherited directory whose descriptor number `name` carries. A present but malformed
/// carrier, or a descriptor that is not a directory, refuses startup.
fn receive_directory(name: &str) -> Result<Option<OwnedFd>, StartupError> {
    let Some(value) = std::env::var_os(name) else {
        return Ok(None);
    };
    let malformed = |what: &str| StartupError::Exec(format!("{name} {what}"));
    let fd = value
        .to_str()
        .filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|text| text.parse::<i32>().ok())
        .ok_or_else(|| malformed("is not a descriptor number"))?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::zeroed();
    // SAFETY: fstat only writes `stat`, which holds one `struct stat`.
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } < 0 {
        return Err(malformed("names no open descriptor"));
    }
    // SAFETY: fstat succeeded and initialized `stat`.
    if unsafe { stat.assume_init() }.st_mode & libc::S_IFMT != libc::S_IFDIR {
        return Err(malformed("names no directory"));
    }
    Ok(Some(take_inherited(fd)?))
}

pub fn take_inherited(fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: fcntl only marks the descriptor; ownership is taken once it is known open.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the launch transferred this slot's descriptor to the run.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}
#[derive(Default)]
pub(crate) struct DirectorySlots {
    pub(super) handles: Vec<u64>,
    pub(super) finish: Option<Box<dyn FnOnce(&mut super::OsProcess) -> Result<(), StartupError>>>,
}

/// Whether the launcher runs this start for a group: it handed the start a Store, an
/// isolated store, a work directory, a staged asset tree, the application's XDG home
/// (`handed`) or a launch image. Such a start lies in its content store or work directory,
/// which is no installation (launch.md "Installed directories").
pub(crate) fn launcher_managed(handed: [bool; 5]) -> bool {
    handed.contains(&true) || std::env::var_os(hirsel_core_ids::launch::LAUNCH_IMAGE_ENV).is_some()
}

/// Open the launcher's directory slots, preserving deferred creation until
/// all grant requirements and the first open directory probe have succeeded.
/// A relative designation resolves in `workdir`; without one it resolves in
/// the process's working directory.
/// # Safety
/// The launcher pins the configuration and all regular slot views through startup.
pub(crate) unsafe fn open_slots(
    os: &mut OsProvider,
    input: &super::OsConfig,
    mut inherited_store: Option<OwnedFd>,
    isolated: Option<&std::path::Path>,
    workdir: Option<BorrowedFd<'_>>,
    assets: Option<BorrowedFd<'_>>,
    xdg_home: Option<&Path>,
) -> Result<DirectorySlots, StartupError> {
    use crate::os::launcher_paths::GrantBoundary;

    let mut slots = DirectorySlots::default();
    let managed = launcher_managed([
        inherited_store.is_some(),
        isolated.is_some(),
        workdir.is_some(),
        assets.is_some(),
        xdg_home.is_some(),
    ]);
    let boundary = if input.directories_len > 0 && isolated.is_none() {
        GrantBoundary::for_application(workdir, assets)?
    } else {
        None
    };
    let isolated_handle = isolated
        .map(|path| os.grant(path).map_err(|error| directory_error(path, error)))
        .transpose()?;
    let secret_sources = (0..input.secret_grants_len)
        .filter_map(|i| {
            // SAFETY: the launcher pins every Secret grant record through startup.
            let source = std::str::from_utf8(unsafe { bytes((*input.secret_grants.add(i))[1]) });
            match hirsel_core_net::SecretSource::parse(source.ok()?)? {
                hirsel_core_net::SecretSource::File(path)
                | hirsel_core_net::SecretSource::Dotenv { path, .. } => {
                    directory_grant::secret_source_chain_in(workdir, Path::new(&path))
                        .map(|chain| (path, chain))
                }
                hirsel_core_net::SecretSource::Env(_)
                | hirsel_core_net::SecretSource::Sealed(_) => None,
            }
        })
        .collect::<Vec<_>>();
    let (secret_paths, secret_sources): (Vec<_>, Vec<_>) = secret_sources.into_iter().unzip();
    // A Dir root that is a Secret's source file or above it would hand the
    // program the Secret's bytes.
    let exposes = |boundary: Option<&GrantBoundary>, fd: &OwnedFd, path: &Path| {
        use std::os::fd::AsRawFd;
        if let Some(boundary) = boundary {
            boundary.directory(fd, false)?;
        }
        match directory_grant::exposed_secret(fd.as_raw_fd(), &secret_sources) {
            Ok(None) => Ok(()),
            Ok(Some(secret)) => Err(StartupError::DirSecretOverlap(
                path.display().to_string(),
                secret_paths[secret].clone(),
            )),
            Err(error) => Err(directory_error(path, error)),
        }
    };
    let mut pending = Vec::new();
    for index in 0..input.directories_len {
        // SAFETY: this index names one pinned directory view.
        let slot = unsafe { bytes(*input.directories.add(index)) };
        let (slot, rights) = match slot.strip_prefix(READ_ONLY_DIR_PREFIX.as_bytes()) {
            Some(path) => (path, DIR_READ_ONLY),
            None => (slot, 0),
        };
        let handle = if let Some(handle) = isolated_handle {
            handle
        } else if index == 0
            && let Some(dir) = inherited_store.take()
        {
            let path = Path::new("<store>");
            exposes(boundary.as_ref(), &dir, path)?;
            os.adopt(dir)
                .map_err(|error| directory_error(path, error))?
        } else if slot == INHERITED_SLOT.as_bytes() {
            let fd = FIRST_INHERITED_FD + index as i32;
            let path = PathBuf::from(format!("/dev/fd/{fd}"));
            let dir = take_inherited(fd).map_err(|error| directory_error(&path, error))?;
            exposes(boundary.as_ref(), &dir, &path)?;
            os.adopt(dir)
                .map_err(|error| directory_error(&path, error))?
        } else if slot == SIM_DIR_SLOT.as_bytes() {
            // A SimDir root is made fresh in the run's working directory, so the test
            // starts from an empty tree; one already there is refused.
            let path = PathBuf::from(format!(".hirsel-sim-dir.{}.{index}", std::process::id()));
            let Directory::Missing { parent, names } = Directory::prepare_in(workdir, &path)
                .map_err(|error| directory_error(&path, error))?
            else {
                let exists = io::Error::from_raw_os_error(libc::EEXIST);
                return Err(directory_error(&path, exists));
            };
            let handle = os
                .adopt(parent)
                .map_err(|error| directory_error(&path, error))?;
            os.mark_sim(handle);
            pending.push((handle, path, names));
            handle
        } else if let Some(path) = slot
            .strip_prefix(INSTALLED_DIR_MARKER.as_bytes())
            .filter(|_| rights != 0)
        {
            let path = std::str::from_utf8(path).map_err(|_| invalid_installed())?;
            if managed {
                return Err(StartupError::Xdg(format!(
                    "installed directory grant `{path}`: a start the launcher runs for a group has no installation"
                )));
            }
            let fd = open_installed_slot(path)?;
            exposes(boundary.as_ref(), &fd, Path::new(path))?;
            os.adopt(fd)
                .map_err(|error| directory_error(Path::new(path), error))?
        } else if rights != 0 {
            let path = Path::new(std::ffi::OsStr::from_bytes(slot));
            let fd = directory_grant::open_read_only(workdir, assets, path)
                .map_err(|error| read_only_error(assets, path, error))?;
            exposes(boundary.as_ref(), &fd, path)?;
            os.adopt(fd).map_err(|error| directory_error(path, error))?
        } else {
            let scoped_boundary;
            let (path, opened, boundary) =
                if let (Some(home), Some(form)) = (xdg_home, xdg_slot(slot)) {
                    let xdg = form.map_err(|()| invalid_xdg())?;
                    let base = XDG_FORMS[xdg.form].0.trim_start_matches("xdg-");
                    let relative = Path::new(".xdg").join(base).join(xdg.app);
                    let path = home.join(&relative);
                    if !home.is_absolute() {
                        return Err(directory_error(home, io::ErrorKind::InvalidInput.into()));
                    }
                    let root = directory_grant::open_directory_at(
                        None,
                        home,
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
                    )
                    .map_err(|error| directory_error(home, error))?;
                    scoped_boundary = GrantBoundary::for_application(Some(root.as_fd()), None)?;
                    let opened = Directory::prepare_beneath(root.as_fd(), &relative);
                    (path, opened, scoped_boundary.as_ref())
                } else {
                    let path = resolve_directory(slot)?;
                    let opened = Directory::prepare_in(workdir, &path);
                    (path, opened, boundary.as_ref())
                };
            match opened.map_err(|error| directory_error(&path, error))? {
                Directory::Open(fd) => {
                    exposes(boundary, &fd, &path)?;
                    os.adopt(fd)
                        .map_err(|error| directory_error(&path, error))?
                }
                Directory::Missing { parent, names } => {
                    if let Some(boundary) = boundary {
                        boundary.directory(&parent, true)?;
                    }
                    let handle = os
                        .adopt(parent)
                        .map_err(|error| directory_error(&path, error))?;
                    pending.push((handle, path, names));
                    handle
                }
            }
        };
        slots.handles.push(handle | rights);
    }
    if !pending.is_empty() {
        slots.finish = Some(Box::new(move |process| {
            #[expect(
                clippy::unwrap_used,
                reason = "startup runs finish on the process it built with Some(os)"
            )]
            let os = process.os.as_mut().unwrap();
            for (handle, path, names) in pending {
                os.create_directory(handle, names)
                    .map_err(|error| directory_error(&path, error))?;
            }
            Ok(())
        }));
    }
    Ok(slots)
}

pub(crate) fn host_scratch(os: &mut OsProvider, path: &Path) -> io::Result<u64> {
    if !path.is_absolute() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    os.grant(path)
}

fn directory_error(path: &Path, error: io::Error) -> StartupError {
    StartupError::path_grant("directory grant", path, error)
}

fn read_only_error(assets: Option<BorrowedFd<'_>>, path: &Path, error: io::Error) -> StartupError {
    if let Some(owner) = directory_grant::staged_owner(assets, path) {
        let reason = path_grant_refusal("directory grant", path, Path::new(""), owner);
        StartupError::PathGrant(reason, error)
    } else if error.kind() == io::ErrorKind::NotFound {
        let reason = path_grant_refusal(
            "directory grant",
            path,
            Path::new(""),
            "directory does not exist. Create it before starting the program.",
        );
        StartupError::PathGrant(reason, error)
    } else {
        directory_error(path, error)
    }
}

fn invalid_installed() -> StartupError {
    StartupError::Xdg("an installed directory grant names no valid path".into())
}

/// `InstalledDir(path)` opened beneath the installation root (launch.md "Installed
/// directories"). Each refusal names the grant and the directory the launch tried.
fn open_installed_slot(path: &str) -> Result<OwnedFd, StartupError> {
    let refuse = |root: &Path, error: io::Error, reason: &str| {
        let reason = path_grant_refusal("installed directory grant", Path::new(path), root, reason);
        StartupError::PathGrant(reason, error)
    };
    if let Some(why) = hirsel_core_ids::launch::installed_path_problem(path) {
        let error = io::Error::from_raw_os_error(libc::EINVAL);
        return Err(refuse(Path::new("/"), error, why));
    }
    let (root, fd) = directory_grant::installation_root().map_err(|error| {
        let reason = format!("the installation root is unavailable: {error}");
        refuse(Path::new("/"), error, &reason)
    })?;
    directory_grant::open_installed(fd.as_fd(), path).map_err(|error| {
        let reason = match error.raw_os_error() {
            Some(libc::ENOENT) => "directory does not exist beneath the installation root",
            Some(libc::ELOOP | libc::EXDEV) => "leaves the installation through a symbolic link",
            Some(libc::ENOTDIR) => "is not a directory beneath the installation as installed",
            _ => return directory_error(&root.join(path), error),
        };
        refuse(&root, error, reason)
    })
}

fn invalid_xdg() -> StartupError {
    StartupError::Xdg("a launcher-resolved directory grant names no known form".into())
}

fn resolve_directory(slot: &[u8]) -> Result<PathBuf, StartupError> {
    let Some(xdg) = xdg_slot(slot) else {
        return Ok(Path::new(std::ffi::OsStr::from_bytes(slot)).to_owned());
    };
    let xdg = xdg.map_err(|()| invalid_xdg())?;
    let (_, variable, default) = XDG_FORMS[xdg.form];
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = absolute(variable)
        .or_else(|| absolute("HOME").map(|home| home.join(default)))
        .ok_or_else(|| {
            StartupError::Xdg(format!(
                "directory grant `{xdg}` needs ${variable} or $HOME set to an absolute path"
            ))
        })?;
    Ok(base.join(xdg.app))
}

impl super::OsProcess {
    /// Bind parameters and report every missing grant in declaration order.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    pub(super) fn bind_parameters<const OUTPUT_ONLY: bool>(
        &mut self,
        requirements: &[super::Requirement],
        unread: Vec<Missing>,
        describe_mode: bool,
    ) -> Result<(), StartupError> {
        let mut unread = unread.into_iter().peekable();
        let mut missing = Vec::new();
        for (n, requirement) in requirements.iter().enumerate() {
            if !OUTPUT_ONLY && let Some(refusal) = unread.next_if(|refusal| refusal.index() == n) {
                missing.push(refusal);
                continue;
            }
            // A describe child has no pool. A metadata index is not a Loader handle.
            if !OUTPUT_ONLY && describe_mode && requirement.is(GrantKind::Loader) {
                self.grants.push(0);
                continue;
            }
            // SAFETY: the process owns the live capability table in its config.
            match unsafe {
                super::hirsel_core_entry_grant(
                    &self.config,
                    requirement.kind,
                    requirement.ordinal(),
                )
            } {
                // A previous unread record can shift a later Cred or Secret's ordinal.
                0 if !OUTPUT_ONLY
                    && !describe_mode
                    && matches!(
                        requirement.grant(),
                        Some(GrantKind::Secret | GrantKind::Cred)
                    ) => {}
                0 => missing.push(Missing::Grant {
                    index: n,
                    kind: requirement.kind,
                }),
                handle => self.grants.push(handle),
            }
        }
        if !missing.is_empty() {
            return Err(StartupError::Missing(missing));
        }
        Ok(())
    }
}

/// The launcher pins the records, including the extent of every view, until
/// startup returns. The selected grant may supply a specific refusal.
pub(super) unsafe fn bind_record<T>(
    bind: Option<BindRecord<T>>,
    records: *const [View; 3],
    len: usize,
    index: usize,
    bindings: &mut Bindings<T>,
    scope: GrantScope<'_>,
) -> Result<(), Option<Box<str>>> {
    let Some(bind) = bind.filter(|_| index < len) else {
        return Err(None);
    };
    // SAFETY: the matching bounds check covers this pinned linker record.
    let parts = unsafe { (*records.add(index)).map(|view| bytes(view)) };
    bind(bindings, parts, index as u64, scope)
}

/// The loader owns the binding's storage. Handles are published after all
/// bindings have been read, so their addresses stay valid until run close.
pub(crate) struct Bindings<T>(Option<hirsel_rt_kernel::installed::Installed<Vec<T>>>);

impl<T> Bindings<T> {
    pub(crate) fn add(&mut self, value: Option<T>) -> bool {
        let Some(value) = value else {
            return false;
        };
        self.0
            .get_or_insert_with(|| hirsel_rt_kernel::installed::Installed::new(Vec::new()))
            .push(value);
        true
    }

    pub(super) fn publish(&self, metadata: &mut Vec<Grant>, kind: u8, provider: *const Provider) {
        let Some(values) = &self.0 else {
            return;
        };
        metadata.reserve(values.len());
        for grant in values.iter() {
            metadata.push(Grant {
                kind,
                provider,
                handle: std::ptr::from_ref(grant) as u64,
                terminal: false,
            });
        }
    }
}

pub(crate) type GrantScope<'a> = (
    Option<&'a mut crate::secret::rights::EntryRights>,
    Option<BorrowedFd<'a>>,
);

pub(crate) type BindRecord<T> =
    fn(&mut Bindings<T>, [&[u8]; 3], u64, GrantScope<'_>) -> Result<(), Option<Box<str>>>;

impl<T> Default for Bindings<T> {
    fn default() -> Self {
        Self(None)
    }
}

pub fn duplicate(fd: i32) -> io::Result<OwnedFd> {
    // SAFETY: fcntl checks the external descriptor and transfers a fresh duplicate.
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if raw < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedFd::from_raw_fd(raw) })
    }
}
/// A missing inherited standard stream is a closed stream. An invalid
/// descriptor supplied in its place is a startup error.
pub fn duplicate_stream(fd: i32, inherited_fd: i32) -> io::Result<Option<OwnedFd>> {
    match duplicate(fd) {
        Ok(owned) => Ok(Some(owned)),
        Err(error) if fd == inherited_fd && error.raw_os_error() == Some(libc::EBADF) => Ok(None),
        Err(error) => Err(error),
    }
}
