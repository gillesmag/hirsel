use super::*;
use crate::launcher::spawn::layout::Dev;
use hirsel_launch::places::Harness;
use ingress::{Ingress, Notice, WAKE_WAITERS};
use session::{HostCommand, PlaceReady, write_frame};
use std::io::Seek;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::launch_settings::DevTiming;
use crate::request::launch::dev::telemetry as dev_telemetry;

use super::store_open::StoreId;

#[path = "dev_desk.rs"]
mod desk;
use desk::PackedDesk;
#[path = "dev_images.rs"]
mod images;
pub(crate) use desk::{DeskEndpoint, DevEndpoint};
use images::DevImages;

pub(crate) enum Open {
    /// A child of its own, or none for a Place dev's pack host serves.
    Ready(Option<DevChild>, Option<PlaceReady>),
    Refused(HostReply),
    Unproved(String),
    FrontRefused(AttachFailure),
}

#[derive(Debug)]
pub(crate) enum AttachFailure {
    Capacity { requested: u64, available: u64 },
    Unavailable(&'static str),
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
            ingress: Ingress::new(program, cwd, None, Vec::new(), None, WAKE_WAITERS),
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

    pub(crate) fn desk_endpoint(&self) -> DeskEndpoint {
        DeskEndpoint::Dedicated(Arc::clone(&self.endpoint))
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
    // The session's own toolchain names (a launcher's descriptors, scratch, tape, asset
    // tree and activation) belong to whatever started this session, never to this child:
    // drop them all, then set this child's.
    let inherited: Vec<_> = command
        .get_envs()
        .filter_map(|(name, value)| value.and(name.to_str()))
        .filter(|name| hirsel_core_net::toolchain_name(name) && !crate::child_env::runtime(name))
        .map(str::to_owned)
        .collect();
    for name in inherited {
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
            oom_kills: None,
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
    let mut command = session(executable);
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
    let mut command = session(executable);
    command.args(arguments);
    command
}

/// `hirsel dev` runs the program in the developer's own session, as `hirsel run` does, so
/// it is given that session's environment (less the toolchain's own names, which
/// `spawn_child` drops): `spawn::start` passes only the names set here.
fn session(executable: &Path) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "hirsel dev runs the program in the developer's session, as hirsel run does; spawn_child drops the toolchain's names"
    )]
    let mut command = Command::new(executable);
    command.envs(std::env::vars_os());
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
                    Ok(Open::Ready(Some(child), Some(ready)))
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

impl Image {
    /// Whether the image's run takes the `places` stream, which only a host answers.
    pub(crate) fn needs_places(&self) -> bool {
        self.services.needs_places()
    }
}

/// How a packed open or stage ended.
pub(crate) enum Packing {
    /// The Place opened, or staged and published the candidate: its report and Describe.
    Ready(PlaceReady),
    Staged(u64, Vec<u8>),
    Refused(HostReply),
    Unproved(String),
}

/// Dev's packed serving (docs/spec/launch.md "Serving executor"): an in-process launcher
/// whose pack host serves the member's Place with one resident Runner, and whose ingress
/// holds its Front on the member's listener. An edit stages the candidate in that Runner
/// and publishes it, with no process start, link or describe child.
pub(crate) struct Packed {
    launcher: Launcher<DevImages>,
    images: DevImages,
    group: Group,
    /// The serving child, once a start of it opened.
    child: Option<Child>,
    generation: u64,
    desk: Option<PackedDesk>,
    timing: DevTiming,
    _staged: Option<tempfile::TempDir>,
}

impl Packed {
    /// A launcher in `state` that serves on `listener` through the platform host at
    /// `program`, or the one embedded in this executable, as its ingress.
    pub(crate) fn start(
        state: &Path,
        listener: &TcpListener,
        key: Option<&str>,
        store_fd: RawFd,
        workdir: &Path,
        program: Option<&Path>,
        timing: DevTiming,
    ) -> io::Result<Self> {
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
        let state = private_dir(state.to_path_buf())?;
        // The host image opens its one Dir grant, `catalog`, before it reads its mode. An
        // ingress never creates a store in it.
        let ingress = state.join("ingress");
        std::fs::create_dir_all(ingress.join("catalog"))?;
        let images = DevImages::default();
        let opened = images.clone();
        let mut launcher = Launcher::new_with(
            &state,
            None,
            Lifecycle::Leader,
            || Ok(opened),
            cgroup::delegated,
        )?;
        launcher.supervise_ingress(program, ingress, None, Vec::new(), WAKE_WAITERS)?;
        let pack_host = crate::operator_cli::installed("pack_host")
            .map_err(|error| io::Error::other(error.to_string()))?;
        launcher.supervisor.supervise_dev_pack_host(
            pack_host,
            state,
            above_launch_slots(store_fd)?,
            crate::host::spawn::open_cwd(workdir)?,
        );
        let group = Group {
            name: "dev".into(),
            incarnation: 1,
        };
        launcher.bind_listener(group.clone(), listener.try_clone()?, key);
        match launcher.take_events().as_slice() {
            [Event::Bound(_, _)] => {}
            events => return Err(io::Error::other(format!("dev bind: {events:?}"))),
        }
        Ok(Self {
            launcher,
            images,
            group,
            child: None,
            generation: 0,
            desk: None,
            timing,
            _staged: staged,
        })
    }

    pub(crate) fn desk_endpoint(&self) -> Option<DeskEndpoint> {
        self.desk.as_ref().map(PackedDesk::endpoint)
    }

    /// The launcher owns the packed control stream. Route desk replies even
    /// when a stage or publication is waiting for its own answer.
    fn events(&mut self) -> Vec<Event> {
        self.launcher
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Placed(child, HostReply::Desk(ask, pin, reply, _)) => {
                    if self.child.as_ref() == Some(&child)
                        && let Some(desk) = self.desk.as_mut()
                    {
                        desk.answer(ask, pin, reply);
                    }
                    None
                }
                event => Some(event),
            })
            .collect()
    }

    /// Turn the launcher once without waiting. Returns whether the serving child ended.
    pub(crate) fn turn(&mut self) -> io::Result<Option<Status>> {
        if let (Some(child), Some(desk)) = (&self.child, &mut self.desk) {
            desk.forward(|command| self.launcher.supervisor.send_command(child, command));
        }
        self.launcher.turn(Duration::ZERO)?;
        let mut ended = None;
        for event in self.events() {
            if let Event::Ended(child, end) = event
                && self.child.as_ref() == Some(&child)
            {
                self.child = None;
                self.desk = None;
                ended = Some(end.status);
            }
        }
        Ok(ended)
    }

    /// The Place's serving child's next answer, or why it gave none.
    /// A child `cold` replaced ends before its replacement answers.
    fn answer(
        &mut self,
        child: &Child,
        cold: bool,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Result<HostReply, String>> {
        let deadline = Instant::now() + self.timing.ready;
        while !stopped() && Instant::now() < deadline {
            for event in self.events() {
                match event {
                    Event::Placed(c, reply)
                        if &c == child
                            && !matches!(
                                reply,
                                HostReply::WriteAck(_) | HostReply::WakeReport(_)
                            ) =>
                    {
                        return Ok(Ok(reply));
                    }
                    Event::Refused(c, why) if &c == child => {
                        self.child = None;
                        return Ok(Err(format!("start refused: {why:?}")));
                    }
                    Event::Ended(c, end) if &c == child && !cold => {
                        self.child = None;
                        return Ok(Err(format!("place ended: {:?}", end.status)));
                    }
                    _ => {}
                }
            }
            let wait = self
                .timing
                .poll
                .min(deadline.saturating_duration_since(Instant::now()));
            self.launcher.wait_turn(Some(wait))?;
        }
        Ok(Err("the place did not answer".into()))
    }

    /// Start `image` serving over the Store at `activation` (0 for a new one), and select
    /// it once `validate` accepts its open report.
    pub(crate) fn open(
        &mut self,
        image: Image,
        arguments: &[String],
        (store, activation): (Option<StoreId>, u64),
        validate: impl FnOnce(&PlaceReady) -> Result<(), Box<dyn std::error::Error>>,
        stopped: impl Fn() -> bool,
    ) -> io::Result<Packing> {
        self.stop(&stopped)?;
        let digest = image.digest;
        self.images.insert(image);
        self.generation += 1;
        let generation = self.generation;
        let launch = Launch {
            group: self.group.clone(),
            assembly: digest.to_vec(),
            args: arguments.to_vec(),
            mode: session::Mode::Serving(
                generation,
                session::Serve {
                    activation,
                    idle: 0,
                    candidate: None,
                    store_id: store,
                    witness: None,
                    move_envelope: Vec::new(),
                    // Dev's Packed only serves packed images: no process fallback.
                    packed_only: true,
                    horizon: Vec::new(),
                    recipe: None,
                    classes: Vec::new(),
                },
            ),
            recording: None,
            assets: None,
            place: None,
            seat: None,
            memory: None,
        };
        let child = launch.child();
        self.launcher.handle(Request::Start(launch));
        self.child = Some(child.clone());
        let answer = self.answer(&child, false, &stopped)?;
        let ready = match answer {
            Ok(HostReply::Opened(ready)) => ready,
            Ok(
                reply @ (HostReply::Current(..)
                | HostReply::Refused(_)
                | HostReply::StoreMismatch(..)
                | HostReply::Deposed(..)),
            ) => {
                self.stop(&stopped)?;
                return Ok(Packing::Refused(reply));
            }
            Ok(reply) => {
                self.stop(&stopped)?;
                return Ok(Packing::Unproved(format!(
                    "unexpected open reply: {reply:?}"
                )));
            }
            Err(why) => {
                self.stop(&stopped)?;
                return Ok(Packing::Unproved(why));
            }
        };
        if let Err(why) = validate(&ready) {
            self.stop(&stopped)?;
            return Ok(Packing::Unproved(why.to_string()));
        }
        self.launcher
            .handle(Request::SelectServing(child.clone(), generation));
        self.accept_store(child);
        self.images.retain(digest);
        Ok(Packing::Ready(ready))
    }

    fn accept_store(&mut self, child: Child) {
        self.launcher
            .handle(Request::Command(child.clone(), HostCommand::StoreAccepted));
        if self.timing.desk_timeline_bytes > 0 {
            self.launcher.supervisor.send_command(
                &child,
                &HostCommand::DeskTimeline(self.timing.desk_timeline_bytes),
            );
        }
        self.desk = Some(PackedDesk::new());
    }

    /// Stage `image` over the serving Place's `activation`, whose Store holds
    /// `predecessor`. The caller records the verdict before it orders publication.
    pub(crate) fn stage(
        &mut self,
        image: Image,
        (revision, target): (Vec<u8>, String),
        (store, activation, predecessor): (StoreId, u64, [u8; 32]),
        stopped: impl Fn() -> bool,
    ) -> io::Result<Packing> {
        let child = self
            .child
            .clone()
            .ok_or_else(|| io::Error::other("no packed place serves"))?;
        let digest = image.digest;
        self.images.insert(image);
        self.launcher.handle(Request::Command(
            child.clone(),
            HostCommand::Stage {
                revision,
                digest: digest.to_vec(),
                target,
                store,
                activation,
                predecessor: predecessor.to_vec(),
                max_pause_ms: self.timing.ready.as_millis() as u64,
            },
        ));
        let mut cold = false;
        loop {
            match self.answer(&child, cold, &stopped)? {
                Ok(HostReply::Staged(version, describe)) if !cold => {
                    return Ok(Packing::Staged(version, describe));
                }
                // Other grants: the launcher stops the head and starts the candidate in
                // its place, under the same child.
                Ok(HostReply::Refused(why)) if !cold && why.ends_with("replaced cold") => {
                    cold = true;
                }
                Ok(HostReply::Opened(ready)) if cold => {
                    let generation = self.generation;
                    self.launcher
                        .handle(Request::SelectServing(child.clone(), generation));
                    self.accept_store(child);
                    self.images.retain(digest);
                    return Ok(Packing::Ready(ready));
                }
                Ok(reply @ HostReply::InstallRefused(_)) if !cold => {
                    return Ok(Packing::Refused(reply));
                }
                Ok(HostReply::Refused(why))
                    if !cold && matches!(why.as_str(), "StageBusy" | "StageExpired") =>
                {
                    return Ok(Packing::Refused(HostReply::Refused(why)));
                }
                Ok(reply) => return Ok(Packing::Unproved(format!("{reply:?}"))),
                Err(why) => return Ok(Packing::Unproved(why)),
            }
        }
    }

    /// Stop the serving child, if one serves, and wait for its end.
    pub(crate) fn stop(&mut self, stopped: &impl Fn() -> bool) -> io::Result<()> {
        self.desk = None;
        let Some(child) = self.child.clone() else {
            return Ok(());
        };
        self.launcher.handle(Request::Stop(child.clone()));
        let deadline = Instant::now() + self.timing.stop_grace;
        while self.child.is_some() && Instant::now() < deadline && !stopped() {
            if self.turn()?.is_some() {
                return Ok(());
            }
            self.launcher.wait_turn(Some(self.timing.poll))?;
        }
        if let Some(child) = self.child.take() {
            self.launcher.handle(Request::Kill(child.clone()));
            let deadline = Instant::now() + self.timing.stop_grace;
            while Instant::now() < deadline {
                self.launcher.wait_turn(Some(self.timing.poll))?;
                if self
                    .launcher
                    .take_events()
                    .iter()
                    .any(|e| matches!(e, Event::Ended(c, _) if c == &child))
                {
                    break;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn publish(
        &mut self,
        digest: [u8; 32],
        stopped: impl Fn() -> bool,
    ) -> io::Result<()> {
        let child = self
            .child
            .clone()
            .ok_or_else(|| io::Error::other("no packed place serves"))?;
        self.launcher
            .handle(Request::Command(child.clone(), HostCommand::Published));
        let deadline = Instant::now() + self.timing.ready;
        loop {
            for event in self.events() {
                match event {
                    Event::Placed(c, HostReply::Published) if c == child => {
                        self.images.retain(digest);
                        return Ok(());
                    }
                    Event::Placed(c, HostReply::Refused(why)) if c == child => {
                        return Err(io::Error::other(why));
                    }
                    Event::Ended(c, end) if c == child => {
                        self.child = None;
                        return Err(io::Error::other(format!("place ended: {:?}", end.status)));
                    }
                    _ => {}
                }
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if stopped() || left.is_zero() {
                return Err(io::Error::other(
                    "the Place did not acknowledge publication",
                ));
            }
            self.launcher.wait_turn(Some(self.timing.poll.min(left)))?;
        }
    }

    /// The process that serves the Place: the pack host.
    pub(crate) fn pid(&self) -> libc::pid_t {
        self.launcher.pack_host_pid().unwrap_or(0)
    }
}
