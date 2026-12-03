use super::*;
use crate::launcher::spawn::layout::Dev;
use hirsel_core_ids::launch::LAUNCH_IMAGE_ENV;
use hirsel_launch::places::Harness;
use ingress::{Ingress, Notice};
use session::{DeskAsker, DeskTarget, HostCommand, PlaceReady, write_frame};
use std::io::Seek;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::launch_settings::DevTiming;
use crate::request::launch::dev::telemetry as dev_telemetry;

use super::store_open::StoreId;

pub(crate) enum Open {
    Ready(DevChild, Option<PlaceReady>),
    Refused(HostReply),
    Unproved(String),
    FrontRefused(AttachFailure),
}

#[derive(Debug)]
pub(crate) enum AttachFailure {
    Capacity { requested: u64, available: u64 },
    Unavailable(&'static str),
}

pub(crate) struct DevEndpoint {
    stream: UnixStream,
    input: Vec<u8>,
    closed: bool,
}

impl DevEndpoint {
    pub(crate) fn new(stream: UnixStream) -> io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            input: Vec::new(),
            closed: false,
        })
    }

    fn fill(&mut self) {
        let mut buffer = [0; 1 << 16];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => return self.closed = true,
                Ok(n) => self.input.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return self.closed = true,
            }
        }
    }

    fn frame(&mut self) -> Option<Vec<u8>> {
        let size = u32::from_le_bytes(self.input.get(..4)?.try_into().unwrap()) as usize;
        if size > session::MAX_FRAME {
            self.closed = true;
            return None;
        }
        let body = self.input.get(4..4 + size)?.to_vec();
        self.input.drain(..4 + size);
        Some(body)
    }
}

pub(crate) struct DevChild {
    timing: DevTiming,
    child: RunningChild,
    endpoint: Arc<Mutex<Option<DevEndpoint>>>,
    tape: Option<PathBuf>,
    telemetry: Option<dev_telemetry::Reader>,
    /// The Front end of a Place child's stream, held until the ingress has it.
    front: Option<UnixStream>,
}

/// What a dev child is started for.
enum Role<'a> {
    /// A program that is not a Place inherits the listener as FD 3 with `LISTEN_FDS`.
    Plain(&'a TcpListener),
    /// A Place that serves its Front session over the Store at this descriptor.
    Serving(&'a Path, RawFd, Option<dev_telemetry::Session>),
    /// A predecessor install over the Store at this descriptor.
    Install(RawFd),
}

/// Dev's ingress Execution (docs/spec/launch.md "Ingress rights"). It holds the Front of
/// the member's serving Place and accepts on a duplicate of the member's listener.
pub(crate) struct DevIngress {
    poll: Readiness,
    ingress: Ingress,
    _staged: Option<tempfile::TempDir>,
    /// The attached child's transfer, until the ingress reports that it stopped accepting.
    held: Option<u64>,
    key: Option<String>,
}

impl DevIngress {
    /// Start the platform host at `program`, or the one embedded in this executable, as
    /// the ingress.
    pub(crate) fn start(program: Option<&Path>, cwd: &Path, key: Option<&str>) -> io::Result<Self> {
        let (staged, program) = match program {
            Some(program) => (None, std::path::absolute(program)?),
            None => match embedded_host::stage()? {
                Some((directory, program)) => (Some(directory), program),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "the executable has no embedded platform host",
                    ));
                }
            },
        };
        // The host image opens its one Dir grant, `catalog`, before it reads its mode. An
        // ingress never creates a store in it.
        let cwd = cwd.join("ingress");
        std::fs::create_dir_all(cwd.join("catalog"))?;
        Ok(Self {
            poll: Readiness::new()?,
            ingress: Ingress::new(program, cwd, None, Vec::new(), None),
            _staged: staged,
            held: None,
            key: key.map(str::to_owned),
        })
    }

    /// One turn of the ingress. Returns whether it was lost and what it reported.
    fn turn(&mut self, wait: Duration) -> io::Result<(bool, Vec<Notice>)> {
        let mut events = [ReadyEvent::EMPTY; 8];
        let wait = self.ingress.timeout().map_or(wait, |due| due.min(wait));
        let count = self.poll.wait(Some(wait), &mut events)?;
        let mut notices = Vec::new();
        let lost = self
            .ingress
            .turn(&self.poll, &events[..count], &mut notices)?;
        let held = self.held.take().filter(|held| {
            !lost
                && !notices.iter().any(|notice| {
                    matches!(notice, Notice::Withdrawn(t) | Notice::Refused(t) | Notice::FrontCapacity(t, ..) | Notice::Ended(t) if t == held)
                })
        });
        self.held = held;
        Ok((lost, notices))
    }

    /// Whether the attached child lost its Front since the last turn: the ingress ended,
    /// and the child's stream ended with it.
    pub(crate) fn lost(&mut self) -> io::Result<bool> {
        let attached = self.held.is_some();
        Ok(self.turn(Duration::ZERO)?.0 && attached)
    }

    /// Attach `listener` and a child's `front` at `generation`, after the last child's
    /// group has stopped accepting. `front` stays open here until the ingress answers, so
    /// an ingress lost on the way is replaced without the Place seeing its stream end.
    fn attach(
        &mut self,
        listener: &TcpListener,
        front: UnixStream,
        generation: u64,
        sockets_max: u64,
        deadline: Instant,
        poll: Duration,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Result<(), AttachFailure>> {
        let (mut sent, mut withdrawing) = (None, false);
        while !stopped() && Instant::now() < deadline {
            let (lost, notices) =
                self.turn(poll.min(deadline.saturating_duration_since(Instant::now())))?;
            if lost {
                (sent, withdrawing) = (None, false);
            }
            for notice in notices {
                match notice {
                    Notice::Attached(transfer) if sent == Some(transfer) => {
                        self.held = sent;
                        return Ok(Ok(()));
                    }
                    Notice::FrontCapacity(transfer, requested, available)
                        if sent == Some(transfer) =>
                    {
                        return Ok(Err(AttachFailure::Capacity {
                            requested,
                            available,
                        }));
                    }
                    Notice::Refused(transfer) | Notice::Ended(transfer)
                        if sent == Some(transfer) =>
                    {
                        return Ok(Err(AttachFailure::Unavailable(
                            "the ingress refused the place's Front",
                        )));
                    }
                    _ => {}
                }
            }
            if sent.is_some() || !self.ingress.ready() {
                continue;
            }
            match self.held {
                Some(_) if withdrawing => {}
                Some(last) => {
                    self.ingress.withdraw(last);
                    withdrawing = true;
                }
                None => {
                    sent = Some(self.ingress.attach(
                        Some(listener),
                        &front,
                        generation,
                        sockets_max,
                        self.key.as_deref(),
                    )?);
                }
            }
        }
        Ok(Err(AttachFailure::Unavailable(
            "the ingress did not attach the place's Front",
        )))
    }
}

impl DevChild {
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.child.process.pid()
    }

    pub(crate) fn endpoint(&self) -> Arc<Mutex<Option<DevEndpoint>>> {
        Arc::clone(&self.endpoint)
    }

    fn drain_telemetry(&mut self) {
        let ended = self.child.status.is_some();
        let result = if ended {
            self.telemetry.take().map(|mut reader| reader.drain(true))
        } else {
            self.telemetry.as_mut().map(|reader| reader.drain(false))
        };
        if let Some(Err(error)) = result {
            self.telemetry = None;
            eprintln!("hirsel dev: telemetry reader stopped: {error}");
        }
    }

    pub(crate) fn exited(&mut self) -> io::Result<Option<Status>> {
        if let Ok(mut guard) = self.endpoint.try_lock()
            && let Some(endpoint) = guard.as_mut()
        {
            endpoint.fill();
            while endpoint.frame().is_some() {}
        }
        if self.child.status.is_none() && self.child.process.exited() {
            self.child.reap_leader()?;
        }
        self.drain_telemetry();
        Ok(self.child.status)
    }

    /// Ask the child to stop. Its exit is reported by `exited`.
    pub(crate) fn stop(&self) {
        let _ = self.child.signal(libc::SIGTERM);
    }
}

/// Sends one `HostCommand::DeskAt` frame over the live dev child's HostControl socketpair
/// and waits for its matching `HostReply::Desk`.
pub(crate) fn desk_exchange(
    endpoint: &Arc<Mutex<Option<DevEndpoint>>>,
    ask: u64,
    pin: u64,
    target: DeskTarget,
    frame: Vec<u8>,
    timeout: Duration,
) -> Result<(u64, Vec<u8>), String> {
    let mut guard = endpoint
        .lock()
        .map_err(|_| "Conflict: dev desk endpoint poisoned".to_owned())?;
    let Some(conn) = guard.as_mut() else {
        return Err("Conflict: no serving Place in dev session".to_owned());
    };
    if conn.closed {
        return Err("Conflict: dev Place stopped".to_owned());
    }
    let deadline = Instant::now() + timeout;
    let send = (|| -> io::Result<()> {
        conn.stream.set_nonblocking(false)?;
        hirsel_host_tools::socket_option(conn.stream.set_write_timeout(Some(timeout)))?;
        write_frame(
            &mut conn.stream,
            &HostCommand::DeskAt(ask, DeskAsker::Operator, pin, target, frame),
        )?;
        conn.stream.set_nonblocking(true)?;
        Ok(())
    })();
    if let Err(error) = send {
        let _ = conn.stream.set_nonblocking(true);
        return Err(format!("Conflict: dev desk send failed: {error}"));
    }
    while Instant::now() < deadline {
        conn.fill();
        while let Some(raw) = conn.frame() {
            match HostReply::decode(&raw) {
                Ok(HostReply::Desk(got_ask, answered, reply, _)) if got_ask == ask => {
                    return Ok((answered, reply));
                }
                Ok(_) => {}
                Err(error) => {
                    return Err(format!("Conflict: malformed dev desk reply: {error}"));
                }
            }
        }
        if conn.closed {
            return Err("Conflict: dev Place stopped".to_owned());
        }
        std::thread::sleep(
            Duration::from_millis(5).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Err("Busy: dev Place desk reply timed out".to_owned())
}

impl Drop for DevChild {
    fn drop(&mut self) {
        let _ = self.child.signal(libc::SIGTERM);
        let deadline = Instant::now() + self.timing.stop_grace;
        while matches!(self.exited(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(
                self.timing
                    .poll
                    .min(deadline.saturating_duration_since(Instant::now())),
            );
        }
        let _ = self.child.signal(libc::SIGKILL);
        let _ = self.child.reap_leader();
        self.drain_telemetry();
        if let Some(tape) = &self.tape {
            eprintln!("hirsel dev: tape {}", tape.display());
        }
    }
}

/// The tape a recorded serving start writes: `tapes/<start time>.tape` in the dev
/// state directory. The name is the start's Unix time in fixed-width nanoseconds,
/// so a byte-order sort of the directory is start order and the last name is the
/// newest start.
pub(crate) fn next_tape(tapes: &Path) -> io::Result<PathBuf> {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    Ok(tapes.join(format!("{started:020}.tape")))
}

/// The newest tape `hirsel dev --record` wrote under the dev state directory
/// `state` (`DIR/.hirsel-dev`), or `None` when it wrote none. `hirsel debug --last`
/// opens this tape.
#[expect(
    dead_code,
    reason = "hirsel debug --last calls this; that command is not built yet"
)]
pub(crate) fn newest_tape(state: &Path) -> io::Result<Option<PathBuf>> {
    let entries = match std::fs::read_dir(state.join("tapes")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut newest = None;
    for entry in entries {
        let name = entry?.file_name();
        if Path::new(&name)
            .extension()
            .is_some_and(|ext| ext == "tape")
            && newest.as_ref().is_none_or(|best| name > *best)
        {
            newest = Some(name);
        }
    }
    Ok(newest.map(|name| state.join("tapes").join(name)))
}

fn spawn_child(
    mut command: Command,
    workdir: &Path,
    role: Role,
    stdout: RawFd,
    timing: DevTiming,
    tape: Option<&Path>,
    places: Option<&Harness>,
) -> io::Result<DevChild> {
    for name in [
        LAUNCH_IMAGE_ENV,
        hirsel_core_ids::launch::TELEMETRY_SINK_ENV,
        hirsel_core_net::resolver::INSTANCE_ENV,
        hirsel_core_ids::launch::PLACES_ENV,
        "HIRSEL_CONTROL_FD",
        "HIRSEL_SCRATCH",
        "HIRSEL_HOST_PID",
        "HIRSEL_RECORD",
        "HIRSEL_RECORD_ID",
        "LISTEN_FDS",
        "LISTEN_PID",
        "LISTEN_FDNAMES",
    ] {
        command.env_remove(name);
    }
    if let Some(tape) = tape {
        command.env("HIRSEL_RECORD", tape);
    }
    command.env("HIRSEL_HOST_PID", std::process::id().to_string());
    let null = File::open("/dev/null")?;
    let mut slots = vec![
        (above_launch_slots(null.as_raw_fd())?, Dev::Stdin),
        (above_launch_slots(stdout)?, Dev::Stdout),
    ];
    let mut front = None;
    let services = hirsel_launch::services(Path::new(command.get_program()))?;
    services.designate(&mut command)?;
    let ceiling = services.resolver;
    // A dev child inherits no directory slots, so the first inherited descriptor is free.
    if let (true, Some(places)) = (services.places.is_some(), places) {
        let target = hirsel_core_ids::launch::FIRST_INHERITED_FD;
        slots.push((
            above_launch_slots(places.stream()?.as_raw_fd())?,
            Dev::Places,
        ));
        command.env(hirsel_core_ids::launch::PLACES_ENV, target.to_string());
    }
    match role {
        Role::Plain(listener) => {
            slots.push((above_launch_slots(listener.as_raw_fd())?, Dev::Listener));
            command.env("LISTEN_FDS", "1");
        }
        Role::Serving(_, store, _) | Role::Install(store) => {
            slots.push((above_launch_slots(store)?, Dev::Store));
        }
    }
    let endpoint = if let Role::Serving(scratch, _, _) = &role {
        let (ours, theirs) = UnixStream::pair()?;
        let control = if ceiling.needed() {
            ceiling.start(&mut command, Some(&theirs))?
        } else {
            theirs
        };
        slots.push((above_launch_slots(control.as_raw_fd())?, Dev::Control));
        command
            .env("HIRSEL_CONTROL_FD", "4")
            .env("HIRSEL_SCRATCH", scratch);
        front = Some(spawn::front_session_pair(&mut slots, Dev::Front)?);
        Some(DevEndpoint::new(ours)?)
    } else {
        if ceiling.needed() {
            let control = ceiling.start(&mut command, None)?;
            slots.push((above_launch_slots(control.as_raw_fd())?, Dev::Control));
        }
        None
    };
    let listening = matches!(role, Role::Plain(_));
    let telemetry = if let Role::Serving(_, _, Some(session)) = role {
        dev_telemetry::Reader::attach(session, &mut command, &mut slots)
            .inspect_err(|error| eprintln!("hirsel dev: cannot attach telemetry: {error}"))
            .ok()
    } else {
        None
    };
    let process = spawn::start(&command, workdir, slots, None, listening)?;
    Ok(DevChild {
        timing,
        child: RunningChild {
            process,
            group: None,
            status: None,
        },
        endpoint: Arc::new(Mutex::new(endpoint)),
        front,
        telemetry,
        tape: tape.map(Path::to_owned),
    })
}

/// A Place child's command: it serves at `generation`, or installs over `predecessor`.
pub(crate) fn command(
    executable: &Path,
    n_place: u64,
    store: Option<StoreId>,
    generation: Option<u64>,
    predecessor: Option<[u8; 32]>,
    arguments: &[String],
) -> Command {
    let mut command = Command::new(executable);
    command.arg(format!("--hirsel-n-place={n_place}"));
    if let Some(generation) = generation {
        command.arg(format!("--hirsel-generation={generation}"));
    }
    if let Some((hi, lo)) = store {
        command.arg(format!("--hirsel-store-id={hi:016x}{lo:016x}"));
    }
    if let Some(predecessor) = predecessor {
        command.arg(format!(
            "--hirsel-install-predecessor={}",
            hirsel_core_ids::hex::encode(&predecessor)
        ));
    }
    spawn::launch_arguments(&mut command, "--hirsel-dev-store", arguments);
    command
}

pub(crate) fn plain(executable: &Path, arguments: &[String]) -> Command {
    let mut command = Command::new(executable);
    command.args(arguments);
    command
}

pub(crate) fn start_plain(
    command: Command,
    workdir: &Path,
    listener: &TcpListener,
    timing: DevTiming,
    tape: Option<&Path>,
    places: Option<&Harness>,
) -> io::Result<DevChild> {
    spawn_child(
        command,
        workdir,
        Role::Plain(listener),
        libc::STDERR_FILENO,
        timing,
        tape,
        places,
    )
}

/// Start a Place child and, once its Store is accepted, attach `listener` and the child's
/// Front to `ingress` at `generation`, the one `command` names.
pub(crate) fn open(
    command: Command,
    workdir: &Path,
    (ingress, listener, generation): (&mut DevIngress, &TcpListener, u64),
    scratch: &Path,
    store_fd: RawFd,
    validate: impl FnOnce(&PlaceReady) -> Result<(), Box<dyn std::error::Error>>,
    timing: DevTiming,
    tape: Option<&Path>,
    places: Option<&Harness>,
    telemetry: Option<dev_telemetry::Session>,
    stopped: impl Fn() -> bool,
) -> io::Result<Open> {
    let mut child = spawn_child(
        command,
        workdir,
        Role::Serving(scratch, store_fd, telemetry),
        libc::STDERR_FILENO,
        timing,
        tape,
        places,
    )?;
    let deadline = Instant::now() + timing.ready;
    while !stopped() && Instant::now() < deadline {
        let (frame, closed) = {
            let mut guard = child.endpoint.lock().unwrap();
            let endpoint = guard.as_mut().expect("serving endpoint");
            endpoint.fill();
            (endpoint.frame(), endpoint.closed)
        };
        if let Some(frame) = frame {
            return match HostReply::decode(&frame)? {
                HostReply::Opened(ready) => {
                    let accepted = match ready.accept_with(validate) {
                        Ok(accepted) => accepted,
                        Err(why) => return Ok(Open::Unproved(why.to_string())),
                    };
                    {
                        let mut guard = child.endpoint.lock().unwrap();
                        let endpoint = guard.as_mut().expect("serving endpoint");
                        endpoint.stream.set_nonblocking(false)?;
                        hirsel_host_tools::socket_option(
                            endpoint.stream.set_write_timeout(Some(
                                timing
                                    .poll
                                    .min(deadline.saturating_duration_since(Instant::now())),
                            )),
                        )?;
                        write_frame(&mut endpoint.stream, &accepted)?;
                        if timing.desk_timeline_bytes > 0 {
                            write_frame(
                                &mut endpoint.stream,
                                &HostCommand::DeskTimeline(timing.desk_timeline_bytes),
                            )?;
                        }
                        endpoint.stream.set_nonblocking(true)?;
                    }
                    let front = child.front.take().expect("serving Front");
                    let poll = timing.poll;
                    if let Err(why) = ingress.attach(
                        listener,
                        front,
                        generation,
                        ready.ingress_sockets,
                        deadline,
                        poll,
                        &stopped,
                    )? {
                        return Ok(Open::FrontRefused(why));
                    }
                    if child.exited()?.is_some() {
                        return Ok(Open::Unproved("place exited after its open reply".into()));
                    }
                    Ok(Open::Ready(child, Some(ready)))
                }
                reply @ (HostReply::Current(..)
                | HostReply::Refused(_)
                | HostReply::StoreMismatch(..)
                | HostReply::Deposed(..)) => Ok(Open::Refused(reply)),
                reply => Ok(Open::Unproved(format!("unexpected open reply: {reply:?}"))),
            };
        }
        if closed {
            return Ok(Open::Unproved("place exited without an open reply".into()));
        }
        std::thread::sleep(
            timing
                .poll
                .min(deadline.saturating_duration_since(Instant::now())),
        );
    }
    Ok(Open::Unproved("place did not send an open reply".into()))
}

pub(crate) fn install(
    command: Command,
    workdir: &Path,
    scratch: &Path,
    store_fd: RawFd,
    timing: DevTiming,
    places: Option<&Harness>,
    stopped: impl Fn() -> bool,
) -> io::Result<Option<HostReply>> {
    // HostReply::PlaceInstallRefused(InstallPredecessor) holds a 32-byte digest.
    const PROOF_BYTES: u64 = 44;
    let mut proof = tempfile::tempfile_in(scratch)?;
    let mut child = spawn_child(
        command,
        workdir,
        Role::Install(store_fd),
        proof.as_raw_fd(),
        timing,
        None,
        places,
    )?;
    while !stopped() {
        if let Some(status) = child.exited()? {
            proof.rewind()?;
            let mut bytes = Vec::new();
            proof.take(PROOF_BYTES + 1).read_to_end(&mut bytes)?;
            return Ok(places::install_reply(&bytes, status, None));
        }
        std::thread::sleep(timing.poll);
    }
    Ok(None)
}
