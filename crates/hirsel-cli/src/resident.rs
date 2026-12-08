//! The resident compiler (`hirsel serve`): one long-lived process per user
//! and toolchain that serves `check`, `build`, `run` and `test` requests from
//! every directory by default, so the state a request derives from unchanged
//! inputs stays in memory between edits and is shared by working copies of one
//! source.
//!
//! A request runs in the server exactly as it runs one-shot: for the request
//! the server takes the client's standard descriptors, working directory,
//! environment and umask, calls the same [`crate::request`] path with the
//! client's arguments, and answers with the request's [`Outcome`]; then it
//! restores its own. Only the variables a process reads once, when it starts
//! ([`STARTUP_VARIABLES`] and the dynamic loader's), cannot be taken per request: a client whose
//! digest of them differs from the server's receives `Answer::StartupMismatch`
//! and runs in its own process while the server keeps serving.
//!
//! The server listens on `<toolchain>.sock` in the user's runtime directory
//! (see [`hirsel_host_tools::runtime_directory`]), named by the content
//! identity of its compiler executable and its physical product path, and holds `<toolchain>.lock` there
//! while it runs. It re-reads its executable's identity on each request and
//! exits once that changed. A request that panics fails alone: its client is
//! answered 101, and the server forgets every working set, since what the
//! request was deriving may be half made. The server keeps a share of its
//! memory limit ([`memo::Budget`]): before and after each request it evicts
//! least recently used working sets until it fits the retained share
//! (`host.compiler.resident.budget`), and during a request whenever it passes the pressure
//! share, never the request's own set, so an edit loop on a working set
//! larger than the share still finds its previous request's derivations and
//! link. The server returns its free pages to the system after a second
//! without requests and exits after the idle exit interval without any.
//!
//! A `run` request's program runs in the client, under the client's
//! terminal and signals; the server keeps the program's scratch directory
//! until that client hangs up. A `test` request is a session on its
//! connection: the server answers with the session's plan, the client steps
//! each unit and runs every launch the server hands back (under the client's
//! directory and environment), and the server
//! folds coverage when the client finishes. Hanging up drops
//! the session.
//!
//! Concurrent clients queue in FIFO order behind the running request and are
//! never silently fallen back to one-shot. [`budget`] prunes disconnected
//! waiters, recycles the server in place if an unanswered non-test client
//! disconnects or passes an explicit `HIRSEL_RESIDENT_CPU_SECONDS` cap, and
//! answers `serve --stop` at once. Set `HIRSEL_NO_RESIDENT=1` to opt out.
use crate::request::Outcome;
use hirsel_core_ids::ContentHash;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io::{self, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod budget;
mod route;
mod session;
pub(crate) use hirsel_cli_launcher::fd_message as wire;
use hirsel_core_driver::working_sets as memo;
pub(crate) use route::NO_RESIDENT_VARIABLE;
#[cfg(test)]
use route::parse_mode;
use route::{Mode, Route, mode, route};
use wire::{read_message, write_message};

const PROTOCOL: u32 = 6;
/// The variables a compiler reads once, when it starts, so that a server
/// keeps its own: the memory limit and the guard's oracle switch (read at the
/// first allocation), and the LLVM engine's facts switch, partition bound and
/// expected build id (read at their first use). The dynamic loader's own
/// variables ([`loader_variable`]) are startup variables too. Every other
/// variable a request reads is its client's.
const STARTUP_VARIABLES: [&str; 3] = [
    "HIRSEL_MEMORY_LIMIT",
    "HIRSEL_GUARD_ORACLE",
    "HIRSEL_LLVM_EXPERIMENT_BUILD_ID",
];

thread_local! {
    /// The connection of the request being served, until it is answered.
    static CLIENT: std::cell::RefCell<Option<UnixStream>> = const { std::cell::RefCell::new(None) };
}

/// The toolchain a process runs, by content: its compiler executable's link
/// identity ([`hirsel_native_link::link_identity::read`]), read once at load. A
/// server answers only clients of the same file, so a rebuilt compiler never
/// talks to its predecessor's server even when both share a compiler identity.
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy, Debug)]
struct Toolchain(ContentHash);
impl Toolchain {
    fn at(executable: &Path, image: &Path) -> io::Result<ContentHash> {
        let identity = hirsel_native_link::link_identity::read(&mut std::fs::File::open(image)?)?;
        Ok(ContentHash::of_parts(
            "hirsel.resident.product.v1",
            [identity.0.as_slice(), executable.as_os_str().as_bytes()],
        ))
    }

    fn loaded() -> io::Result<Self> {
        static LOADED: std::sync::LazyLock<io::Result<ContentHash>> =
            std::sync::LazyLock::new(|| {
                hirsel_core_ids::cost_scope!("non-check", "compiler executable identity");
                let executable = hirsel_host_tools::compiler_executable()?;
                hirsel_host_tools::require_named_compiler(&executable)?;
                // The linker has already identified this executable. Read that
                // immutable note, rather than hashing the whole compiler.
                Toolchain::at(&executable, &hirsel_host_tools::current_image()?)
            });
        LOADED
            .as_ref()
            .copied()
            .map(Self)
            .map_err(|e| io::Error::other(e.to_string()))
    }
    /// The toolchain the executable's file holds now: a rebuilt or replaced
    /// one has another, and a deleted one none.
    fn on_disk() -> io::Result<Self> {
        let path = hirsel_host_tools::compiler_executable()?;
        Self::at(&path, &path).map(Self)
    }
    /// The name of its server's `suffix` file: 128 bits of the identity.
    fn file(self, suffix: &str) -> String {
        format!("{}.{suffix}", &self.0.to_string()[..32])
    }
}

/// The path a law's stand-in server binds for this toolchain, under the
/// runtime directory `runtime` (what `XDG_RUNTIME_DIR` names).
#[cfg(test)]
pub(crate) fn socket_under(runtime: &std::path::Path) -> PathBuf {
    runtime
        .join("hirsel")
        .join(Toolchain::loaded().unwrap().file("sock"))
}

/// Read a client request and release the descriptors it lends the stand-in server.
#[cfg(test)]
pub(crate) fn read_test_request(stream: &mut UnixStream) -> serde_json::Value {
    let (request, _fds) = read_message(stream).unwrap();
    serde_json::from_slice(&request).unwrap()
}

/// The process's whole environment, as a request carries it.
fn environment() -> Vec<(Vec<u8>, Vec<u8>)> {
    std::env::vars_os()
        .map(|(name, value)| (name.into_vec(), value.into_vec()))
        .collect()
}

/// Whether the platform's dynamic loader reads `name` once, before `main`:
/// every `LD_*` variable of glibc's ld.so (search path, preloads, audit,
/// `LD_DEBUG` tracing), every `DYLD_*` variable of dyld, and `GLIBC_TUNABLES`.
/// A server started without them never sees a client's.
fn loader_variable(name: &[u8]) -> bool {
    name.starts_with(b"LD_") || name.starts_with(b"DYLD_") || name == b"GLIBC_TUNABLES"
}

/// The digest of `env`'s [`STARTUP_VARIABLES`], set or unset, and of every
/// loader variable it sets ([`loader_variable`]).
fn startup_digest(env: &[(Vec<u8>, Vec<u8>)]) -> ContentHash {
    use hirsel_core_ids::dev_diag::DevDiag;
    let mut parts: Vec<&[u8]> = Vec::new();
    let diagnostic_keys = [
        DevDiag::LlvmNoFacts,
        DevDiag::LlvmPartitionInstructions,
        DevDiag::ForceIce,
    ]
    .into_iter()
    .filter_map(DevDiag::key);
    for name in STARTUP_VARIABLES.into_iter().chain(diagnostic_keys) {
        parts.push(name.as_bytes());
        match env.iter().find(|(n, _)| n == name.as_bytes()) {
            Some((_, value)) => parts.extend([&[1u8][..], value]),
            None => parts.push(&[0]),
        }
    }
    let mut loader: Vec<_> = env.iter().filter(|(n, _)| loader_variable(n)).collect();
    loader.sort();
    for (name, value) in loader {
        parts.extend([&name[..], &[2u8][..], value]);
    }
    ContentHash::of_parts("hirsel.resident-startup.v1", parts)
}

#[derive(Serialize, Deserialize)]
struct Request {
    protocol: u32,
    toolchain: Toolchain,
    env: Vec<(Vec<u8>, Vec<u8>)>,
    cwd: Vec<u8>,
    umask: u32,
    args: Vec<String>,
    /// Stop the server instead (`hirsel serve --stop`).
    stop: bool,
}
#[derive(Serialize, Deserialize)]
enum Answer {
    Exit(i32),
    Launch {
        image: Vec<u8>,
        #[serde(default)]
        mode: crate::tape_cli::outputs::Mode,
        argv: Vec<Vec<u8>>,
        env: Vec<(Vec<u8>, Vec<u8>)>,
    },
    /// The client's startup variables differ from the running server's: the
    /// client compiles in its own process while the server keeps serving.
    StartupMismatch(String),
    /// The server is restarting in place on the same socket and lock.
    Recycling,
    /// The server's executable on disk changed and this server is exiting.
    Replaced,
    Refused(String),
    /// The request passed its explicit CPU budget: why, for the client to report.
    Exceeded(String),
    /// A `test` request's session: how its units' launches may overlap.
    Session(hirsel_test_runner::test_run::Plan),
    /// `unit`'s next launch, or None once it ended. Units step at once, so
    /// their answers come in the order they are ready.
    Test {
        unit: usize,
        launch: Option<hirsel_test_runner::test_run::LaunchSpec>,
    },
}

/// A session's client messages after its request.
#[derive(Serialize, Deserialize)]
enum Step {
    /// Step `unit` with the run of its last launch (None to start it).
    Unit {
        unit: usize,
        ran: Option<Result<hirsel_test_runner::test_run::Ran, String>>,
    },
    /// Every unit ended: fold and answer the exit status.
    Finish,
}

/// Submit a `check`, `build`, `run` or `test` request to the resident compiler
/// of its toolchain, starting one when none runs (unless opted out via
/// `HIRSEL_NO_RESIDENT=1` or auto-start is suppressed in a Buck2/CI/sandbox
/// environment). Returns the exit status when answered, or None to run locally.
pub fn submit(args: &[String]) -> Option<i32> {
    let route = route(args)?;
    let mode = match mode() {
        Ok(Mode::Disabled) => return None,
        Ok(mode) => mode,
        Err(error) => {
            eprintln!("hirsel: {error}");
            return Some(2);
        }
    };
    let budget = std::env::var_os(budget::CPU_VARIABLE);
    if let Err(error) = budget::cpu_seconds(budget.as_ref().map(|v| v.as_bytes())) {
        eprintln!("hirsel: {error}");
        return Some(2);
    }
    match try_submit(&route, mode, args) {
        Ok(answer) => answer,
        Err(error) => {
            eprintln!("hirsel: resident compiler: {error}");
            Some(2)
        }
    }
}

fn connect(toolchain: Toolchain) -> io::Result<UnixStream> {
    let directory = std::fs::File::open(hirsel_host_tools::runtime_directory("hirsel")?)?;
    crate::host::with_socket_path(&directory, Path::new(&toolchain.file("sock")), |p| {
        UnixStream::connect(p)
    })
}

fn try_submit(route: &Route, mode: Mode, args: &[String]) -> io::Result<Option<i32>> {
    let auto_start = mode == Mode::AutoStart;
    let retryable = route.retryable;
    let toolchain = Toolchain::loaded()?;
    let mut stream = match connect(toolchain) {
        Ok(stream) => stream,
        Err(_) if auto_start => start(toolchain)?,
        Err(_) => return Ok(None),
    };
    let request = Request {
        protocol: PROTOCOL,
        toolchain,
        env: environment(),
        cwd: std::env::current_dir()?.into_os_string().into_vec(),
        umask: hirsel_host_tools::umask()?,
        args: args.to_vec(),
        stop: false,
    };
    let request = serde_json::to_vec(&request)?;
    let mut retried = false;
    // A killed attempt can have printed a complete JSON result before it
    // sent its reply. Only forward stdout from the attempt that answered.
    let mut output = retryable.then(tempfile::tempfile).transpose()?;
    loop {
        let stdout = if let Some(output) = &mut output {
            output.set_len(0)?;
            output.rewind()?;
            output.as_raw_fd()
        } else {
            1
        };
        let (answer, _) = match write_message(&mut stream, &request, &[0, stdout, 2])
            .and_then(|()| read_message(&mut stream))
        {
            Ok(answer) => answer,
            Err(error) if connection_lost(&error) && retryable && !retried => {
                drop(stream);
                stream = match connect(toolchain) {
                    Ok(stream) => stream,
                    Err(_) if auto_start => start(toolchain)?,
                    Err(connect_error) => {
                        return Err(io::Error::other(format!(
                            "the server ended without an answer: {connect_error}"
                        )));
                    }
                };
                retried = true;
                continue;
            }
            Err(error) => {
                return Err(io::Error::other(format!(
                    "the server ended without an answer: {error}"
                )));
            }
        };
        let answer = serde_json::from_slice::<Answer>(&answer)?;
        if !matches!(
            answer,
            Answer::StartupMismatch(_)
                | Answer::Recycling
                | Answer::Replaced
                | Answer::Refused(_)
                | Answer::Exceeded(_)
        ) && let Some(output) = &mut output
        {
            output.rewind()?;
            let mut stdout = hirsel_guard::output::stdout().lock();
            io::copy(output, &mut stdout)?;
            stdout.flush()?;
        }
        return match answer {
            Answer::Exit(code) => Ok(Some(code)),
            Answer::Launch {
                argv,
                env,
                mode,
                image,
            } => {
                let argv: Vec<OsString> = argv.into_iter().map(OsString::from_vec).collect();
                let env: Vec<(OsString, OsString)> = env
                    .into_iter()
                    .map(|(n, v)| (OsString::from_vec(n), OsString::from_vec(v)))
                    .collect();
                let code = crate::request::Launch::execute_mode(
                    &argv,
                    &env,
                    &mode,
                    std::path::Path::new(std::ffi::OsStr::from_bytes(&image)),
                )
                .map_err(|error| io::Error::other(error.to_string()));
                drop(stream);
                code.map(Some)
            }
            // Startup variables are process-wide; this client compiles in its
            // own process while the server keeps serving.
            Answer::StartupMismatch(_) => Ok(None),
            // `Recycling` and `Replaced` are only sent before a request starts
            // executing, so reconnecting once is side-effect-free for every verb.
            Answer::Recycling if !retried => {
                drop(stream);
                stream = match connect(toolchain) {
                    Ok(stream) => stream,
                    Err(_) if auto_start => start(toolchain)?,
                    Err(error) => {
                        return Err(io::Error::other(format!(
                            "the server restarted and could not be reached: {error}"
                        )));
                    }
                };
                retried = true;
                continue;
            }
            Answer::Replaced if !retried => {
                drop(stream);
                wait_gone(toolchain);
                stream = if auto_start {
                    start(toolchain)?
                } else {
                    connect(toolchain)?
                };
                retried = true;
                continue;
            }
            Answer::Recycling | Answer::Replaced => {
                Err(io::Error::other("the server restarted before answering"))
            }
            Answer::Refused(reason) => Err(io::Error::other(reason)),
            Answer::Exceeded(why) => Ok(Some(exceeded(&why))),
            // A test request is not retryable, so its output is not held.
            Answer::Session(plan) => session::drive(&mut stream, &plan).map(Some),
            Answer::Test { .. } => Err(io::Error::other("the server answered out of turn")),
        };
    }
}

/// Report a request that passed its CPU budget: its exit status.
fn exceeded(why: &str) -> i32 {
    eprintln!("hirsel: resident compiler: {why}");
    hirsel_guard::EXIT_STATUS
}

fn connection_lost(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe
    )
}

/// Wait until no server of `toolchain` holds its lock.
fn wait_gone(toolchain: Toolchain) {
    for _ in 0..5000 {
        match lock(toolchain) {
            Ok(Some(_)) => return,
            Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => return,
        }
    }
}

/// Start a server of `toolchain` and return the connection the request will
/// use. The server runs in `/`, so that it holds no client's directory.
fn start(toolchain: Toolchain) -> io::Result<UnixStream> {
    use std::os::unix::process::CommandExt;
    #[expect(
        clippy::disallowed_methods,
        reason = "re-runs this CLI in the caller's own session"
    )]
    let mut command = std::process::Command::new(std::env::current_exe()?);
    command
        .arg("serve")
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    start_with(
        &mut command,
        10_000,
        || connect(toolchain),
        || lock(toolchain),
    )
}

struct StartingChild(Option<std::process::Child>);

impl StartingChild {
    fn new(child: std::process::Child) -> Self {
        Self(Some(child))
    }

    fn try_wait(&mut self) -> io::Result<Option<std::process::ExitStatus>> {
        let Some(child) = self.0.as_mut() else {
            return Ok(None);
        };
        match child.try_wait()? {
            Some(status) => {
                self.0 = None;
                Ok(Some(status))
            }
            None => Ok(None),
        }
    }

    fn replace(&mut self, child: std::process::Child) {
        self.0 = Some(child);
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for StartingChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn start_with<T>(
    command: &mut std::process::Command,
    attempts: usize,
    mut connect: impl FnMut() -> io::Result<T>,
    mut lock: impl FnMut() -> io::Result<Option<std::fs::File>>,
) -> io::Result<T> {
    let mut child = StartingChild::new(command.spawn()?);
    for _ in 0..attempts {
        if let Ok(stream) = connect() {
            child.disarm();
            return Ok(stream);
        }
        if let Some(status) = child.try_wait()? {
            // Another client's server may have taken the lock first.
            if let Ok(stream) = connect() {
                return Ok(stream);
            }
            if status.success() {
                // An exiting server can relinquish the lock before its
                // successor binds, or while our child is exiting.
                if lock()?.is_some() {
                    child.replace(command.spawn()?);
                }
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            return Err(io::Error::other(format!(
                "the resident compiler exited at start: {status}"
            )));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Err(io::Error::other("the resident compiler did not start"))
}

/// The server lock of `toolchain` when no other process holds it.
fn lock(toolchain: Toolchain) -> io::Result<Option<std::fs::File>> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(hirsel_host_tools::runtime_directory("hirsel")?.join(toolchain.file("lock")))?;
    // SAFETY: flock takes the descriptor `file` owns.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::WouldBlock {
            Ok(None)
        } else {
            Err(error)
        };
    }
    Ok(Some(file))
}

/// Answer the request being served, once: flush its output to the client's
/// descriptors, then send the outcome. Called by the request itself before
/// its frames unwind (`request::conclude`), so the client goes on while the
/// server releases the request's state.
pub(crate) fn answer(outcome: &Outcome) {
    let _ = hirsel_guard::output::stdout().flush();
    let _ = hirsel_guard::output::stderr().flush();
    hirsel_meter::trace::finish();
    let Some(mut stream) = CLIENT.with_borrow_mut(Option::take) else {
        return;
    };
    let answer = match outcome {
        Outcome::Exit(code) => Answer::Exit(*code),
        Outcome::Test(_) => unreachable!("a session answers as its client steps it"),
        Outcome::TestList(_) => unreachable!("a resident prints its own listing"),
        Outcome::Launch(launch) => Answer::Launch {
            image: launch.image.as_os_str().as_bytes().to_vec(),
            mode: launch.mode.clone(),
            argv: launch.argv.iter().map(|a| a.as_bytes().to_vec()).collect(),
            env: launch
                .env
                .iter()
                .map(|(n, v)| (n.as_bytes().to_vec(), v.as_bytes().to_vec()))
                .collect(),
        },
    };
    let bytes = serde_json::to_vec(&answer).expect("an answer encodes");
    let _ = budget::send(&mut stream, &bytes, true);
}

mod settings;
pub(crate) use settings::Serve;

/// `hirsel serve`: serve this toolchain's requests until stopped, idle, or
/// its executable replaced. The exit status of the command.
pub(crate) fn run(
    compiler: hirsel_core_ids::CompilerIdentity,
    serve: Serve,
) -> Result<i32, Box<dyn std::error::Error>> {
    let toolchain = Toolchain::loaded()?;
    let Some(budget) = serve.0 else {
        let Ok(mut stream) = connect(toolchain) else {
            return Ok(0);
        };
        let request = Request {
            protocol: PROTOCOL,
            toolchain,
            env: vec![],
            cwd: vec![],
            umask: 0,
            args: vec![],
            stop: true,
        };
        write_message(&mut stream, &serde_json::to_vec(&request)?, &[])?;
        let _ = read_message(&mut stream);
        wait_gone(toolchain);
        return Ok(0);
    };
    let directory = std::fs::File::open(hirsel_host_tools::runtime_directory("hirsel")?)?;
    let leaf = toolchain.file("sock");
    let socket = hirsel_host_tools::fd_path(&directory)?.join(&leaf);
    let (lock, listener, launched) = if let Some(inherited) = budget::inherited() {
        // This image succeeds one that stopped a request over its budget.
        if inherited.toolchain != toolchain {
            let _ = std::fs::remove_file(&socket);
            return Ok(0);
        }
        (inherited.lock, inherited.listener, inherited.launched)
    } else {
        let Some(lock) = lock(toolchain)? else {
            // Another server serves the toolchain.
            return Ok(0);
        };
        match std::fs::remove_file(&socket) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let listener =
            crate::host::with_socket_path(&directory, Path::new(&leaf), |p| UnixListener::bind(p))?;
        (lock, listener, Vec::new())
    };
    let served =
        memo::serve(|| serve_requests(compiler, &listener, &lock, launched, toolchain, budget));
    let _ = std::fs::remove_file(&socket);
    served
}

/// What a request takes from its client for its duration: the standard
/// descriptors, working directory, environment and umask. Holds the server's
/// own, which [`Own::restore`] puts back.
struct Own {
    fds: [OwnedFd; 3],
    directory: PathBuf,
    env: Vec<(Vec<u8>, Vec<u8>)>,
    umask: u32,
}
impl Own {
    fn save() -> io::Result<Self> {
        Ok(Self {
            fds: [0, 1, 2].map(|fd| {
                // SAFETY: dup of a standard descriptor this process holds.
                unsafe { OwnedFd::from_raw_fd(libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10)) }
            }),
            directory: std::env::current_dir()?,
            env: environment(),
            umask: hirsel_host_tools::umask()?,
        })
    }

    /// Take the client's: the directory is the caller's, since it can be gone.
    fn take(fds: &[OwnedFd], env: &[(Vec<u8>, Vec<u8>)], mask: u32) {
        for (fd, from) in fds.iter().enumerate() {
            // SAFETY: dup2 onto this process's standard descriptors.
            unsafe { libc::dup2(from.as_raw_fd(), fd as RawFd) };
        }
        set_environment(env);
        // SAFETY: umask only sets the process's mask.
        unsafe { libc::umask(mask as libc::mode_t) };
    }

    fn restore(&self) {
        let _ = hirsel_guard::output::stdout().flush();
        let _ = hirsel_guard::output::stderr().flush();
        for (fd, from) in self.fds.iter().enumerate() {
            // SAFETY: as above, restoring the server's own descriptors.
            unsafe { libc::dup2(from.as_raw_fd(), fd as RawFd) };
        }
        let _ = std::env::set_current_dir(&self.directory);
        set_environment(&self.env);
        // SAFETY: as above.
        unsafe { libc::umask(self.umask as libc::mode_t) };
    }
}

/// Make `env` the process's whole environment.
fn set_environment(env: &[(Vec<u8>, Vec<u8>)]) {
    // SAFETY: only the serving thread reads or writes the environment between
    // requests and during one: a request's own threads end with it, and the
    // collector's sweep thread reads no variable.
    unsafe {
        for (name, _) in std::env::vars_os() {
            std::env::remove_var(name);
        }
        for (name, value) in env {
            if !name.is_empty()
                && !name.contains(&b'=')
                && !name.contains(&0)
                && !value.contains(&0)
            {
                std::env::set_var(
                    OsString::from_vec(name.clone()),
                    OsString::from_vec(value.clone()),
                );
            }
        }
    }
}

fn serve_requests(
    compiler: hirsel_core_ids::CompilerIdentity,
    listener: &UnixListener,
    lock: &std::fs::File,
    mut launched: Vec<(UnixStream, Option<hirsel_store::Scratch>)>,
    toolchain: Toolchain,
    budget: memo::Budget,
) -> Result<i32, Box<dyn std::error::Error>> {
    let startup = startup_digest(&environment());
    // A client that closes its streams mid-request fails that request, not
    // the server.
    hirsel_guard::output::refuse_closed_streams();
    let own = Own::save()?;
    // `launched`: programs' scratch directories, until their clients hang up.
    // `held`: connections that arrived during the previous request.
    let mut held = std::collections::VecDeque::new();
    memo::serve_under(budget.pressure);
    loop {
        let (mut stream, bytes, fds) = match held.pop_front() {
            Some(budget::Held {
                stream, bytes, fds, ..
            }) => {
                if budget::is_peer_closed(&stream) {
                    continue;
                }
                (stream, bytes, fds)
            }
            None => {
                let Some(mut stream) = accept(listener, &mut launched, budget)? else {
                    break;
                };
                let _ = hirsel_host_tools::socket_option(
                    stream.set_read_timeout(Some(budget::IO_PATIENCE)),
                );
                let Ok((bytes, fds)) = read_message(&mut stream) else {
                    continue;
                };
                let _ = hirsel_host_tools::socket_option(stream.set_read_timeout(None));
                (stream, bytes, fds)
            }
        };
        let Ok(request) = serde_json::from_slice::<Request>(&bytes) else {
            let _ = refuse(&mut stream, "the request does not decode");
            continue;
        };
        if request.stop {
            let _ = refuse(&mut stream, "stopped");
            for mut waiting in held {
                let _ = refuse(&mut waiting.stream, "stopped");
            }
            return Ok(0);
        }
        let replaced = Toolchain::on_disk().ok() != Some(toolchain);
        if replaced {
            let _ = send_answer(&mut stream, &Answer::Replaced);
            for mut waiting in held {
                let _ = send_answer(&mut waiting.stream, &Answer::Replaced);
            }
            return Ok(0);
        }
        if request.protocol != PROTOCOL || request.toolchain != toolchain {
            let _ = refuse(&mut stream, "the client runs another toolchain");
            continue;
        }
        if startup_digest(&request.env) != startup {
            let _ = send_answer(
                &mut stream,
                &Answer::StartupMismatch(
                    "the client's startup variables differ from the server's".into(),
                ),
            );
            continue;
        }
        let Some(route) = (fds.len() == 3).then(|| route(&request.args)).flatten() else {
            let _ = refuse(
                &mut stream,
                "the request is not one a resident compiler serves",
            );
            continue;
        };
        let seconds = budget::request_cpu_seconds(&request.env);
        let recycle = budget::Recycle::prepare(
            &own,
            toolchain,
            listener.as_raw_fd(),
            lock.as_raw_fd(),
            &launched,
            seconds,
        )?;
        let watch = budget::Watch::start(
            listener.as_raw_fd(),
            std::mem::take(&mut held),
            stream.try_clone().ok(),
            seconds,
            !route.is_test,
            recycle,
        )?;
        Own::take(&fds, &request.env, request.umask);
        drop(fds);
        let cwd = PathBuf::from(OsString::from_vec(request.cwd));
        CLIENT.with_borrow_mut(|client| *client = stream.try_clone().ok());
        if hirsel_meter::trace::enabled() {
            hirsel_meter::trace::begin();
        }
        let outcome = if std::env::set_current_dir(&cwd).is_ok() {
            {
                let mut sets = memo::sets();
                sets.begin(route.input.absolute(&cwd));
                // The set served before this request is spared no longer.
                sets.fit(budget.retain);
            }
            hirsel_meter::trace::mark("working set ready");
            let args = request.args;
            std::panic::catch_unwind(move || {
                #[cfg(test)]
                if std::env::var_os("HIRSEL_RESIDENT_LAW_PANIC").is_some() {
                    panic!("the law's request panics");
                }
                #[cfg(test)]
                if let Some(ms) = std::env::var_os("HIRSEL_RESIDENT_LAW_DELAY_MS") {
                    let ms = ms.to_str().unwrap().parse().unwrap();
                    std::thread::sleep(Duration::from_millis(ms));
                }
                #[cfg(test)]
                if let Some(seconds) = std::env::var_os("HIRSEL_RESIDENT_LAW_SPIN") {
                    // A request that computes for this long before it builds.
                    let seconds = seconds.to_str().unwrap().parse().unwrap();
                    let until = Instant::now() + Duration::from_secs(seconds);
                    while Instant::now() < until {
                        std::hint::black_box(0u64);
                    }
                }
                crate::request::serve(compiler, args)
            })
        } else {
            eprintln!("hirsel: the working directory {} is gone", cwd.display());
            Ok(Outcome::Exit(2))
        };
        let (outcome, panicked) = match outcome {
            Ok(Outcome::Test(session)) => (None, !session::serve(*session)),
            Ok(outcome) => (Some(outcome), false),
            Err(_) => (Some(Outcome::Exit(101)), true),
        };
        if let Some(outcome) = &outcome {
            answer(outcome);
        }
        own.restore();
        if let Some(Outcome::Launch(launch)) = outcome {
            launched.push((stream, launch.keep));
        }
        let mut sets = memo::sets();
        if panicked {
            // The request fails alone; what it was deriving is dropped.
            sets.forget();
        } else {
            sets.settle();
            memo::trim_links(budget.remembered_links);
        }
        sets.fit(budget.retain);
        drop(sets);
        let watched = watch.end();
        held = watched.held;
        if watched.stopped {
            for mut waiting in held {
                let _ = refuse(&mut waiting.stream, "stopped");
            }
            return Ok(0);
        }
    }
    Ok(0)
}

fn send_answer(stream: &mut UnixStream, answer: &Answer) -> io::Result<()> {
    write_message(stream, &serde_json::to_vec(answer)?, &[])
}

fn refuse(stream: &mut UnixStream, reason: &str) -> io::Result<()> {
    send_answer(stream, &Answer::Refused(reason.to_owned()))
}

fn recycling(stream: &mut UnixStream) -> io::Result<()> {
    send_answer(stream, &Answer::Recycling)
}

/// The next connection, releasing each launched program's scratch once its
/// client has hung up. None once the server retires: the idle exit interval without a
/// request, with no launched client left. A second without a request returns
/// the allocator's free pages.
fn accept(
    listener: &UnixListener,
    launched: &mut Vec<(UnixStream, Option<hirsel_store::Scratch>)>,
    budget: memo::Budget,
) -> io::Result<Option<UnixStream>> {
    let quiet = Instant::now();
    let mut collected = false;
    loop {
        let elapsed = quiet.elapsed();
        if elapsed >= budget.idle_exit && launched.is_empty() {
            return Ok(None);
        }
        if !collected && elapsed >= budget.collect_after {
            memo::release_unused_pages();
            collected = true;
        }
        let collect = (!collected).then(|| budget.collect_after.saturating_sub(elapsed));
        let exit = launched
            .is_empty()
            .then(|| budget.idle_exit.saturating_sub(elapsed));
        let timeout = collect.into_iter().chain(exit).min().map_or(-1, |wait| {
            i32::try_from(wait.as_nanos().div_ceil(1_000_000)).unwrap_or(i32::MAX)
        });
        let mut polls: Vec<libc::pollfd> = std::iter::once(listener.as_raw_fd())
            .chain(launched.iter().map(|(stream, _)| stream.as_raw_fd()))
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: poll reads and writes the array it is given.
        let ready = unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as _, timeout) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            continue;
        }
        let mut index = 0;
        launched.retain(|_| {
            index += 1;
            polls[index].revents == 0
        });
        if polls[0].revents != 0 {
            return listener.accept().map(|(stream, _)| Some(stream));
        }
    }
}

#[cfg(test)]
mod start_tests;
