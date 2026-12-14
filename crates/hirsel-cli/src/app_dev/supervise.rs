//! Session custody for a live dev session: the listeners it reserved, the program members and
//! tools it started, and the private ready channel its tools announce on (APP-6).
//!
//! [`Processes`] is the session's [`Local`]: it holds each reserved listener until its owner
//! starts, starts programs through the ordinary process path (the built image's launch
//! services, then the invocation's reserved Env names) in their own process groups, and stops
//! every group it started when the session ends. [`turn`] is one supervision step: answer
//! ready announcements, reap ended children and start the next generation of a tool that
//! ended.
use super::plan::Predicate;
use super::ready::{self, ReadyGate};
use super::session::{DevSession, Error, Local, ProgramLaunch};
use super::wire::Catalog;
use hirsel_core_driver::app::{CheckedPlan, Protocol};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A built program: argument zero and the build's own arguments, its launch environment,
/// and the image whose launch services (Exec approvals, resolver) the start applies.
pub struct Built {
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub image: PathBuf,
}

/// The process start for `launch`: the build's argument zero and arguments, then the
/// session's arguments, the build's environment, and the invocation's reserved Env names
/// set or cleared last. `built.argv` is not empty.
pub fn command(built: &Built, launch: &ProgramLaunch) -> Command {
    let mut command = Command::new(&built.argv[0]);
    command
        .args(&built.argv[1..])
        .args(&launch.argv)
        .envs(built.env.iter().map(|(n, v)| (n, v)));
    for (name, value) in launch.reserved.entries() {
        use std::os::unix::ffi::OsStrExt as _;
        match value {
            Some(value) => command.env(name, std::ffi::OsStr::from_bytes(value)),
            None => command.env_remove(name),
        };
    }
    command
}

/// Build a program member or tool by its member key, as `hirsel run` builds an entry.
pub trait Build {
    fn program(&mut self, key: &str) -> io::Result<Built>;
}

enum Held {
    Stream(TcpListener),
    Datagram(UdpSocket),
}

/// What the Catalog and the process path share about one session.
#[derive(Default)]
pub struct Shared {
    /// `(member, export)` to its reserved address.
    pub addresses: BTreeMap<(String, String), String>,
    held: BTreeMap<(String, String), Held>,
    /// Places the Catalog reported serving their selected release (Started and Healthy).
    pub serving: BTreeSet<String>,
}

pub type Reservations = Arc<Mutex<Shared>>;

impl Shared {
    /// Hand `key`'s reserved stream listener for `address` to its owner.
    pub fn take_listener(&mut self, key: &str, address: &str) -> Option<TcpListener> {
        let at = self
            .addresses
            .iter()
            .find(|((k, _), a)| k == key && *a == address)
            .map(|(k, _)| k.clone())?;
        match self.held.remove(&at)? {
            Held::Stream(listener) => Some(listener),
            Held::Datagram(socket) => {
                self.held.insert(at, Held::Datagram(socket));
                None
            }
        }
    }
}

/// One started program, keyed by its member key, or by its input for a tool.
struct Running {
    key: String,
    child: Child,
}

/// The session's process custody.
pub struct Processes<B> {
    build: B,
    shared: Reservations,
    running: BTreeMap<String, Running>,
    /// How long [`Processes::stop_all`] waits for a group before killing it.
    grace: Duration,
}

/// The reserved Env value a tool starts with for its declared input.
fn tool_input(launch: &ProgramLaunch) -> Option<String> {
    launch
        .reserved
        .entries()
        .find(|(name, _)| *name == ready::ENV_INPUT)
        .and_then(|(_, value)| value)
        .map(|value| String::from_utf8_lossy(value).into_owned())
}

impl<B: Build> Processes<B> {
    pub fn new(build: B, shared: Reservations) -> Self {
        Self {
            build,
            shared,
            running: BTreeMap::new(),
            grace: Duration::from_secs(5),
        }
    }

    /// The process id of the running child started for `id` (a member key, or a tool's
    /// input).
    pub fn pid(&self, id: &str) -> Option<u32> {
        self.running.get(id).map(|r| r.child.id())
    }

    /// Children that ended since the last call: `(id, member key, status)`.
    pub fn reap(&mut self) -> io::Result<Vec<(String, String, ExitStatus)>> {
        let mut ended = Vec::new();
        for (id, r) in &mut self.running {
            if let Some(status) = r.child.try_wait()? {
                ended.push((id.clone(), r.key.clone(), status));
            }
        }
        for (id, ..) in &ended {
            self.running.remove(id);
        }
        Ok(ended)
    }

    /// Stop every group this session started: a terminate, then a kill after the grace.
    pub fn stop_all(&mut self) {
        for r in self.running.values() {
            signal_group(&r.child, libc::SIGTERM);
        }
        let deadline = Instant::now() + self.grace;
        for r in self.running.values_mut() {
            while matches!(r.child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if matches!(r.child.try_wait(), Ok(None)) {
                signal_group(&r.child, libc::SIGKILL);
            }
            let _ = r.child.wait();
        }
        self.running.clear();
    }
}

/// Signal the process group a session child leads. Only groups this session created are
/// signalled: each child is its own group leader by `process_group(0)`.
fn signal_group(child: &Child, signal: libc::c_int) {
    let Ok(pid) = libc::pid_t::try_from(child.id()) else {
        return;
    };
    // SAFETY: a plain signal to the group the session's own child leads.
    unsafe {
        libc::kill(-pid, signal);
    }
}

impl<B> Drop for Processes<B> {
    fn drop(&mut self) {
        for r in self.running.values_mut() {
            signal_group(&r.child, libc::SIGKILL);
            let _ = r.child.wait();
        }
    }
}

impl<B: Build> Local for Processes<B> {
    fn reserve(
        &mut self,
        key: &str,
        export: &str,
        protocol: Protocol,
        fixed: &str,
    ) -> io::Result<String> {
        let at = if fixed.is_empty() {
            "127.0.0.1:0"
        } else {
            fixed
        };
        let (held, address) = if protocol == Protocol::Datagram {
            let socket = UdpSocket::bind(at)?;
            let address = socket.local_addr()?;
            (Held::Datagram(socket), address)
        } else {
            let listener = TcpListener::bind(at)?;
            let address = listener.local_addr()?;
            (Held::Stream(listener), address)
        };
        let mut shared = self.shared.lock().unwrap();
        let slot = (key.to_owned(), export.to_owned());
        shared.addresses.insert(slot.clone(), address.to_string());
        shared.held.insert(slot, held);
        Ok(address.to_string())
    }

    fn spawn(&mut self, launch: &ProgramLaunch) -> io::Result<()> {
        let id = tool_input(launch).unwrap_or_else(|| launch.key.clone());
        if self.running.contains_key(&id) {
            return Err(io::Error::other(format!("{id} is already running")));
        }
        let built = self.build.program(&launch.key)?;
        if built.argv.is_empty() {
            return Err(io::Error::other(format!("{} built no program", launch.key)));
        }
        let mut command = command(&built, launch);
        hirsel_launch::services(&built.image)?.direct(&mut command)?;
        command.process_group(0);
        // The program binds its own exports: release the reservations it now owns.
        self.shared
            .lock()
            .unwrap()
            .held
            .retain(|(k, _), _| k != &launch.key);
        let child = command
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("start {}: {e}", launch.key)))?;
        self.running.insert(
            id,
            Running {
                key: launch.key.clone(),
                child,
            },
        );
        Ok(())
    }

    /// Started: the program is running, or the Catalog launched the Place. Healthy: the
    /// Place opened its Store and serves its selected release. A plain program reports no
    /// health, and a listening socket alone never proves it.
    fn wait(&mut self, key: &str, predicate: Predicate) -> io::Result<()> {
        if self.shared.lock().unwrap().serving.contains(key) {
            return Ok(());
        }
        let running = self
            .running
            .values_mut()
            .find(|r| r.key == key)
            .map(|r| r.child.try_wait())
            .transpose()?;
        match (predicate, running) {
            (Predicate::Started, Some(None)) => Ok(()),
            (Predicate::Started, Some(Some(status))) => Err(io::Error::other(format!(
                "{key} ended before its peers started: {}",
                hirsel_launch::outcome_text(status)
            ))),
            (Predicate::Healthy, Some(_)) => Err(io::Error::other(format!(
                "{key} is a plain program, which reports no health; wait for it Started"
            ))),
            (_, None) => Err(io::Error::other(format!("{key} has not started"))),
        }
    }
}

/// The session's private ready channel: a loopback listener its tools announce on.
pub struct ReadyChannel {
    listener: TcpListener,
}

impl ReadyChannel {
    pub fn bind() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        Ok(Self { listener })
    }

    pub fn address(&self) -> io::Result<std::net::SocketAddr> {
        self.listener.local_addr()
    }

    /// Answer every pending announcement against `gate`.
    pub fn answer_pending(&self, gate: &mut ReadyGate) -> io::Result<Vec<Result<(), String>>> {
        let mut verdicts = Vec::new();
        loop {
            let stream: TcpStream = match self.listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(verdicts),
                Err(e) => return Err(e),
            };
            stream.set_nonblocking(false)?;
            // A tool that connects and never writes cannot hold the session.
            stream.set_read_timeout(Some(Duration::from_secs(2)))?;
            match ready::answer(stream, gate) {
                Ok(verdict) => verdicts.push(verdict),
                Err(e) => verdicts.push(Err(format!("unreadable announcement: {e}"))),
            }
        }
    }
}

/// What one supervision step observed.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// A tool's current generation for `input` announced `endpoint`.
    Ready { input: String, endpoint: String },
    /// An announcement the gate refused, with its reason.
    Refused(String),
    /// A program member ended. Programs are never rerun silently.
    Ended { key: String, status: String },
    /// A tool ended and its next generation started.
    Restarted { input: String, status: String },
}

/// How many times a tool may end before its input is ready again.
pub const TOOL_STARTS: u32 = 3;

/// Tool generations that ended before announcing, by input.
#[derive(Default)]
pub struct Restarts(BTreeMap<String, u32>);

/// One supervision step. A tool that ends gets its next generation, whose upstream is out
/// of service until it announces; one that ends [`TOOL_STARTS`] times without becoming
/// ready stops the session with its last status as the cause.
pub fn turn<C: Catalog, B: Build>(
    session: &mut DevSession<C>,
    checked: &CheckedPlan,
    processes: &mut Processes<B>,
    channel: &ReadyChannel,
    restarts: &mut Restarts,
) -> Result<Vec<Event>, Error> {
    let mut events = Vec::new();
    let before: BTreeMap<String, Option<String>> = session
        .plan
        .tools
        .iter()
        .map(|t| {
            (
                t.input.clone(),
                session.gate.upstream(&t.input).map(Into::into),
            )
        })
        .collect();
    for verdict in channel.answer_pending(&mut session.gate)? {
        if let Err(why) = verdict {
            events.push(Event::Refused(why));
        }
    }
    for (input, was) in before {
        if let Some(endpoint) = session.gate.upstream(&input)
            && was.as_deref() != Some(endpoint)
        {
            restarts.0.remove(&input);
            events.push(Event::Ready {
                input: input.clone(),
                endpoint: endpoint.into(),
            });
        }
    }
    for (id, key, status) in processes.reap()? {
        let status = hirsel_launch::outcome_text(status);
        if session.plan.tools.iter().any(|t| t.input == id) {
            let ended = restarts.0.entry(id.clone()).or_default();
            *ended += 1;
            if *ended >= TOOL_STARTS {
                return Err(Error::Io(io::Error::other(format!(
                    "tool {key} for {id} ended {ended} times before it was ready; last {status}"
                ))));
            }
            let launch = session.restart_tool(checked, &id)?;
            processes.spawn(&launch)?;
            events.push(Event::Restarted { input: id, status });
        } else {
            events.push(Event::Ended { key, status });
        }
    }
    Ok(events)
}
