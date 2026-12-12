use super::*;
use crate::launcher::spawn::layout::Dev;
use hirsel_launch::places::Harness;
use ingress::{Ingress, Notice, WAKE_WAITERS};
use session::{HostCommand, PlaceReady, write_frame};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::dev_telemetry;
use crate::launch_settings::DevTiming;

use super::store_open::StoreId;

#[path = "dev_catalog.rs"]
mod catalog;
#[path = "dev_desk.rs"]
mod desk;
pub(super) use catalog::CatalogLink;
use desk::PackedDesk;
#[path = "dev_images.rs"]
mod images;
pub use desk::{DeskEndpoint, DevEndpoint};
use images::DevImages;

pub enum Open {
    /// A child of its own, or none for a Place dev's pack host serves.
    Ready(Option<DevChild>, Option<PlaceReady>),
    Refused(HostReply),
    Unproved(String),
    FrontRefused(AttachFailure),
}

#[derive(Debug)]
pub enum AttachFailure {
    Capacity { requested: u64, available: u64 },
    Unavailable(&'static str),
}

pub struct DevChild {
    timing: DevTiming,
    child: RunningChild,
    endpoint: Arc<Mutex<Option<DevEndpoint>>>,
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
}

/// Dev's ingress Execution (docs/spec/launch.md "Ingress rights"). It holds the Front of
/// the member's serving Place and accepts on a duplicate of the member's listener.
pub struct DevIngress {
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
    pub fn start(program: Option<&Path>, cwd: &Path, key: Option<&str>) -> io::Result<Self> {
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
            ingress: Ingress::new(program, cwd, None, Vec::new(), None, WAKE_WAITERS, true),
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
    pub fn lost(&mut self) -> io::Result<bool> {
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
                        super::ingress::Route::Holder(self.key.as_deref()),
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
    pub fn pid(&self) -> libc::pid_t {
        self.child.process.pid()
    }

    pub fn desk_endpoint(&self) -> DeskEndpoint {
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

    pub fn exited(&mut self) -> io::Result<Option<Status>> {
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
    pub fn stop(&self) {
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
    }
}

fn spawn_child(
    mut command: Command,
    workdir: &Path,
    role: Role,
    stdout: RawFd,
    timing: DevTiming,
    places: Option<&Harness>,
) -> io::Result<DevChild> {
    prepare_environment(&mut command);
    command.env("HIRSEL_HOST_PID", std::process::id().to_string());
    let null = File::open("/dev/null")?;
    let mut slots = vec![
        (above_launch_slots(null.as_raw_fd())?, Dev::Stdin),
        (above_launch_slots(stdout)?, Dev::Stdout),
    ];
    let mut front = None;
    let services = hirsel_launch::services(Path::new(command.get_program()))?;
    services.require_unhosted_places()?;
    services.designate(&mut command)?;
    let ceiling = services.resolver;
    // A dev child inherits no directory slots, so the first inherited descriptor is free.
    if let (Some(grants), Some(places)) = (&services.places, places) {
        let target = hirsel_core_ids::launch::FIRST_INHERITED_FD;
        slots.push((
            above_launch_slots(places.stream(grants.seed)?.as_raw_fd())?,
            Dev::Places,
        ));
        command.env(hirsel_core_ids::launch::PLACES_ENV, target.to_string());
    }
    match role {
        Role::Plain(listener) => {
            slots.push((above_launch_slots(listener.as_raw_fd())?, Dev::Listener));
            command.env("LISTEN_FDS", "1");
        }
        Role::Serving(_, store, _) => {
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
        dev_telemetry::Reader::attach(session, &mut command, Dev::Telemetry as RawFd)
            .map(|(reader, fd)| {
                slots.push((fd, Dev::Telemetry));
                reader
            })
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
    })
}

/// A Place child's command: it serves at `generation`, or installs over `predecessor`.
pub fn command(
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

pub fn plain(executable: &Path, arguments: &[String]) -> Command {
    let mut command = session(executable);
    command.args(arguments);
    command
}

/// `hirsel dev` runs the program in the developer's own session, as `hirsel run` does, so
/// it is given that session's environment (less the toolchain's own names, which
/// `spawn_child` drops): `spawn::start` passes only the names set here.
pub(super) fn session(executable: &Path) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "hirsel dev runs the program in the developer's session, as hirsel run does; spawn_child drops the toolchain's names"
    )]
    let mut command = Command::new(executable);
    command.envs(std::env::vars_os());
    command
}

pub(super) fn prepare_environment(command: &mut Command) {
    strip_launch_environment(command);
    crate::child_env::apply_default_worker_cap(
        command,
        crate::child_env::HELPER_DEFAULT_MAX_WORKERS,
    );
}

pub(super) fn strip_launch_environment(command: &mut Command) {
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
}

pub fn start_plain(
    command: Command,
    workdir: &Path,
    listener: &TcpListener,
    timing: DevTiming,
    places: Option<&Harness>,
) -> io::Result<DevChild> {
    spawn_child(
        command,
        workdir,
        Role::Plain(listener),
        libc::STDERR_FILENO,
        timing,
        places,
    )
}

/// Start a Place child and, once its Store is accepted, attach `listener` and the child's
/// Front to `ingress` at `generation`, the one `command` names.
pub fn open(
    command: Command,
    workdir: &Path,
    (ingress, listener, generation): (&mut DevIngress, &TcpListener, u64),
    scratch: &Path,
    store_fd: RawFd,
    validate: impl FnOnce(&PlaceReady) -> Result<(), Box<dyn std::error::Error>>,
    timing: DevTiming,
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

impl Image {
    /// Whether the image's run takes the `places` stream, which only a host answers.
    pub fn needs_places(&self) -> bool {
        self.services.needs_places()
    }
}

/// How the Catalog's serving open ended.
pub enum Packing {
    Ready(PlaceReady),
    Refused(HostReply),
    Unproved(String),
}

/// The verdict on a candidate before publication.
pub enum PackedStage {
    Staged(u64, Vec<u8>),
    Cold,
    Refused(HostReply),
    Unproved(String),
}

/// Dev's packed serving (docs/spec/launch.md "Serving executor"): an in-process launcher
/// whose pack host serves the member's Place with one resident Runner, and whose ingress
/// holds its Front on the member's listener. An edit stages the candidate in that Runner
/// and publishes it, with no process start, link or describe child.
pub struct Packed {
    launcher: Launcher<DevImages>,
    images: DevImages,
    /// The serving child, once a start of it opened.
    child: Option<Child>,
    desk: Option<PackedDesk>,
    timing: DevTiming,
    _staged: Option<tempfile::TempDir>,
}

impl Packed {
    /// A launcher in `state` that serves on `listener` through the platform host at
    /// `program`, or the one embedded in this executable, as its ingress.
    #[expect(clippy::too_many_arguments, reason = "package dev launch context")]
    pub fn start(
        compiler: hirsel_core_ids::CompilerIdentity,
        state: &Path,
        app_dir: &Path,
        listener: &TcpListener,
        key: Option<&str>,
        workdir: &Path,
        program: Option<&Path>,
        timing: DevTiming,
        retired_code_bytes: u64,
        telemetry: dev_telemetry::Session,
        stopped: impl Fn() -> bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let (staged, program) = match program {
            Some(program) => (None, std::path::absolute(program)?),
            None => match embedded_host::stage()? {
                Some((directory, program)) => (Some(directory), program),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "the executable has no embedded platform host",
                    )
                    .into());
                }
            },
        };
        let state = private_dir(state.to_path_buf())?;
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
        let front = Ingress::new(
            program.clone(),
            ingress,
            None,
            Vec::new(),
            launcher.sinks(),
            WAKE_WAITERS,
            true,
        );
        launcher.supervisor.supervise_ingress(front);
        let pack_host = crate::operator_cli::installed("pack_host")
            .map_err(|error| io::Error::other(error.to_string()))?;
        launcher.supervisor.retired_code_bytes = retired_code_bytes;
        launcher
            .supervisor
            .supervise_dev_pack_host(pack_host, state.clone(), workdir, app_dir)?;
        launcher.supervisor.dev_trace = Some(telemetry);
        launcher.start_package_catalog(compiler, &state, program, listener, key)?;
        let address = listener.local_addr()?.to_string();
        launcher.ask_package_catalog(
            |id| Event::DevRegister(id, address.clone()),
            timing,
            &stopped,
        )?;
        Ok(Self {
            launcher,
            images,
            child: None,
            desk: None,
            timing,
            _staged: staged,
        })
    }

    pub fn desk_endpoint(&self) -> Option<DeskEndpoint> {
        self.desk.as_ref().map(PackedDesk::endpoint)
    }

    /// The launcher owns the packed control stream. Route desk replies even
    /// when a stage or publication is waiting for its own answer.
    fn events(&mut self) -> Vec<Event> {
        self.launcher
            .dev
            .as_mut()
            .expect("package dev Catalog")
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
    pub fn turn(&mut self) -> io::Result<Option<Status>> {
        if let (Some(child), Some(desk)) = (&self.child, &mut self.desk) {
            desk.forward(|command| self.launcher.supervisor.send_command(child, command));
        }
        self.launcher.turn(Duration::ZERO)?;
        self.launcher.supervisor.drain_dev_trace();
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
    fn answer(
        &mut self,
        child: &Child,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Result<HostReply, String>> {
        let deadline = Instant::now() + self.timing.ready;
        while !stopped() && Instant::now() < deadline {
            let mut answer = None;
            for event in self.events() {
                match event {
                    Event::Placed(c, reply)
                        if &c == child
                            && !matches!(
                                reply,
                                HostReply::WriteAck(_)
                                    | HostReply::WakeReport(_)
                                    | HostReply::Owed(_)
                                    | HostReply::Awake(_)
                                    | HostReply::HorizonTimeAsk(_)
                            ) =>
                    {
                        answer.get_or_insert(Ok(reply));
                    }
                    Event::Refused(c, why) if &c == child => {
                        self.child = None;
                        answer.get_or_insert_with(|| Err(format!("start refused: {why:?}")));
                    }
                    Event::Ended(c, end) if &c == child => {
                        self.child = None;
                        answer.get_or_insert_with(|| Err(format!("place ended: {:?}", end.status)));
                    }
                    _ => {}
                }
            }
            if let Some(answer) = answer {
                return Ok(answer);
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
    pub fn open(
        &mut self,
        image: Image,
        arguments: &[String],
        (store, activation): (Option<StoreId>, u64),
        validate: impl FnOnce(&PlaceReady) -> Result<(), Box<dyn std::error::Error>>,
        stopped: impl Fn() -> bool,
    ) -> io::Result<Packing> {
        self.stop()?;
        let digest = image.digest;
        let packed = image.place().is_some();
        self.images.insert(image);
        let mode = session::Mode::Serving(
            0,
            session::Serve {
                activation,
                idle: 0,
                candidate: None,
                store_id: store,
                witness: None,
                move_envelope: Vec::new(),
                room: session::ServingRoom::Required(if packed {
                    session::ResolvedRoom::Pool(session::PoolId::Static("dev".into()))
                } else {
                    session::ResolvedRoom::Process
                }),
                horizon: Vec::new(),
                recipe: None,
                hub_bindings: Vec::new(),
                classes: Vec::new(),
            },
        );
        let child = self.launch(digest, arguments, mode, &stopped)?;
        let session::Role::Serving(_) = child.role else {
            return Err(io::Error::other("the Catalog approved another launch role"));
        };
        self.child = Some(child.clone());
        let answer = self.answer(&child, &stopped)?;
        let ready = match answer {
            Ok(HostReply::Opened(ready)) => ready,
            Ok(
                reply @ (HostReply::Current(..)
                | HostReply::Refused(_)
                | HostReply::StoreMismatch(..)
                | HostReply::Deposed(..)),
            ) => {
                self.stop()?;
                return Ok(Packing::Refused(reply));
            }
            Ok(reply) => {
                self.stop()?;
                return Ok(Packing::Unproved(format!(
                    "unexpected open reply: {reply:?}"
                )));
            }
            Err(why) => {
                self.stop()?;
                return Ok(Packing::Unproved(why));
            }
        };
        if let Err(why) = validate(&ready) {
            self.stop()?;
            return Ok(Packing::Unproved(why.to_string()));
        }
        self.accept_store(&child, &ready, &stopped)?;
        self.images.retain(digest);
        Ok(Packing::Ready(ready))
    }

    /// Run a predecessor install on a dedicated child with a Catalog journal grant.
    pub fn install(
        &mut self,
        image: Image,
        arguments: &[String],
        (store, activation, predecessor): (StoreId, u64, [u8; 32]),
        stopped: impl Fn() -> bool,
    ) -> io::Result<Option<HostReply>> {
        self.stop()?;
        let digest = image.digest;
        self.images.insert(image);
        let mode = session::Mode::Install(
            0,
            session::InstallKind::Class {
                activation,
                store,
                binding: predecessor.to_vec(),
                candidate: Vec::new(),
                horizon: Vec::new(),
                recipe: None,
            },
            Vec::new(),
        );
        let child = self.launch(digest, arguments, mode, &stopped)?;
        self.child = Some(child.clone());
        let result = self.answer(&child, &stopped)?;
        self.stop()?;
        match result {
            Ok(reply) => Ok(Some(reply)),
            Err(_) if stopped() => Ok(None),
            Err(why) => Err(io::Error::other(why)),
        }
    }

    fn launch(
        &mut self,
        digest: [u8; 32],
        arguments: &[String],
        mode: session::Mode,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<Child> {
        self.launcher
            .ask_package_catalog(
                |id| Event::DevLaunch(id, digest.to_vec(), arguments.to_vec(), mode.clone()),
                self.timing,
                stopped,
            )?
            .ok_or_else(|| io::Error::other("the dev Catalog approved no launch"))
    }

    fn accept_store(
        &mut self,
        child: &Child,
        ready: &PlaceReady,
        stopped: &impl Fn() -> bool,
    ) -> io::Result<()> {
        self.launcher.ask_package_catalog(
            |id| Event::DevAccept(id, child.clone(), ready.clone()),
            self.timing,
            stopped,
        )?;
        if self.timing.desk_timeline_bytes > 0 {
            self.launcher.supervisor.send_command(
                child,
                &HostCommand::DeskTimeline(self.timing.desk_timeline_bytes),
            );
        }
        self.desk = Some(PackedDesk::new());
        Ok(())
    }

    /// Stage `image` over the serving Place's `activation`, whose Store holds
    /// `predecessor`. The caller records the verdict before it orders publication.
    pub fn stage(
        &mut self,
        image: Image,
        (revision, target): (Vec<u8>, String),
        (store, activation, predecessor): (StoreId, u64, [u8; 32]),
        stopped: impl Fn() -> bool,
    ) -> io::Result<PackedStage> {
        let child = self
            .child
            .clone()
            .ok_or_else(|| io::Error::other("no packed place serves"))?;
        let digest = image.digest;
        self.images.insert(image);
        let command = HostCommand::Stage {
            generation: [0; 32],
            revision,
            digest: digest.to_vec(),
            target,
            store,
            activation,
            predecessor: predecessor.to_vec(),
            max_pause_ms: self.timing.ready.as_millis() as u64,
        };
        self.launcher.ask_package_catalog(
            |id| Event::DevEdit(id, child.clone(), command.clone()),
            self.timing,
            &stopped,
        )?;
        let result = match self.answer(&child, &stopped)? {
            Ok(_) if self.child.is_none() => {
                PackedStage::Unproved("the Place ended during stage".into())
            }
            Ok(HostReply::Staged(version, describe)) => PackedStage::Staged(version, describe),
            Ok(HostReply::Refused(why))
                if why == "the replacement names other grants than its head" =>
            {
                PackedStage::Cold
            }
            Ok(HostReply::Refused(why))
                if why == "the child has no live endpoint"
                    || why.starts_with("the pack host was lost") =>
            {
                PackedStage::Unproved(why)
            }
            Ok(reply @ (HostReply::InstallRefused(_) | HostReply::Refused(_))) => {
                PackedStage::Refused(reply)
            }
            Ok(reply) => PackedStage::Unproved(format!("{reply:?}")),
            Err(why) => PackedStage::Unproved(why),
        };
        if matches!(result, PackedStage::Refused(_) | PackedStage::Cold) {
            self.images.remove(digest);
        }
        Ok(result)
    }

    /// Stop the serving child, if one serves, and wait for its end.
    pub fn stop(&mut self) -> io::Result<()> {
        self.desk = None;
        let Some(child) = self.child.clone() else {
            return Ok(());
        };
        self.launcher.handle(Request::Stop(child.clone()));
        let deadline = Instant::now() + self.timing.stop_grace;
        while self.child.is_some() && Instant::now() < deadline {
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
                    .events()
                    .iter()
                    .any(|e| matches!(e, Event::Ended(c, _) if c == &child))
                {
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn publish(&mut self, digest: [u8; 32], stopped: impl Fn() -> bool) -> io::Result<()> {
        let child = self
            .child
            .clone()
            .ok_or_else(|| io::Error::other("no packed place serves"))?;
        self.launcher.ask_package_catalog(
            |id| Event::DevEdit(id, child.clone(), HostCommand::Published),
            self.timing,
            &stopped,
        )?;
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

    /// The dedicated child or pack host that serves the Place.
    pub fn pid(&self) -> libc::pid_t {
        self.child
            .as_ref()
            .and_then(|child| self.launcher.supervisor.dedicated_pid(child))
            .or_else(|| self.launcher.pack_host_pid())
            .unwrap_or(0)
    }
}
