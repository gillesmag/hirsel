//! Packed serving children (docs/spec/launch.md "Serving executor"). A packed
//! child has the identity, lifecycle stream and Front stream of a dedicated one,
//! and no process of its own: the launcher orders its start, stop and kill from
//! the pack host, which reports its end. Losing the pack host ends every child it
//! served without a clean report. A replacement is registered and published by
//! the pack host; the launcher relays the host session's Stage and Published
//! commands to the Place's head only after the pack host has taken each step.
//! A candidate the head refuses is abandoned at once. A replacement whose grants
//! differ from its head's is replaced cold: the head is stopped, and the new
//! release starts under the child's identity once the head has ended.
use super::super::pack_host::{Notice, Order, Start, Unstaged, WorkspaceSettings};
use super::super::ready::{READ, WRITE};
use super::super::secret_rights::SecretDelivery;
use super::super::store_open::ServingOpen;
use super::super::telemetry::{self, Kind, Lease, Sinks};
use super::super::{above_launch_slots, wait_pid};
use super::{
    Child, ChildNotice, ChildSupervisor, Conn, HostCommand, HostReply, Image, Launch, Mode,
    PlacesStream, PreparedChild, Readiness, ReadyEvent, Refusal, Status, Watch, WatchTarget, spawn,
};
use crate::fd_message::write_part;
use crate::launcher::session::{Wire, Writer};
use crate::launcher::spawn::layout::Pack;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Running {
    process: spawn::Spawned,
    exit: Watch,
    orders: Conn,
    pending: VecDeque<OrderFrame>,
    _telemetry: Option<Lease>,
}

/// A queued order owns its rights until the peer has received the first byte.
struct OrderFrame {
    bytes: Vec<u8>,
    sent: usize,
    rights: Vec<OwnedFd>,
}

impl OrderFrame {
    fn new(order: &Order, rights: Vec<OwnedFd>) -> Self {
        let mut frame = Writer::default();
        frame.u32(0);
        order.put(&mut frame);
        let Writer(mut bytes) = frame;
        let size = u32::try_from(bytes.len() - 4).expect("pack order fits u32");
        bytes[..4].copy_from_slice(&size.to_le_bytes());
        Self {
            bytes,
            sent: 0,
            rights,
        }
    }
}

impl Running {
    fn order(&mut self, order: &Order, rights: Vec<OwnedFd>) -> io::Result<()> {
        if self.orders.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let was_empty = self.pending.is_empty();
        self.pending.push_back(OrderFrame::new(order, rights));
        if !was_empty {
            return Ok(());
        }
        if let Err(error) = Self::flush_orders(&mut self.orders, &mut self.pending) {
            self.orders.closed = true;
            return Err(error);
        }
        Ok(())
    }

    fn flush_orders(orders: &mut Conn, pending: &mut VecDeque<OrderFrame>) -> io::Result<()> {
        while let Some(frame) = pending.front_mut() {
            let rights: Vec<_> = frame.rights.iter().map(AsRawFd::as_raw_fd).collect();
            match write_part(&mut orders.stream, &frame.bytes[frame.sent..], &rights) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(sent) => {
                    frame.sent += sent;
                    frame.rights.clear();
                    if frame.sent == frame.bytes.len() {
                        pending.pop_front();
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(error),
            }
        }
        orders.watch.set(if pending.is_empty() {
            READ
        } else {
            READ | WRITE
        })
    }
}

/// The serving pack host, started with the first packed child.
pub(super) struct PackConfig {
    program: PathBuf,
    /// `host.places.workspace`, passed to the pack host as its arguments.
    workspace: WorkspaceSettings,
    retired_code_bytes: u64,
    /// The pack host's [`memory_limit`].
    memory_limit: u64,
    cwd: PathBuf,
    protected: hirsel_rt_host::os::launcher_paths::LauncherPaths,
    /// Dev's per-store app directory (`<store>/app`), substituting for a Place's
    /// first `Dir` grant so a manifest's `Dir(".")` does not cover `<store>/fleet`.
    dev_store: Option<OwnedFd>,
    /// Dev's working directory, which its Place runs in instead of a group directory.
    dev_workdir: Option<(OwnedFd, PathBuf)>,
    /// Optional default upper bound on untied worker threads (`Some` for dev
    /// single-Place pack hosts; `None` for production pack hosts so they scale
    /// to full `available_parallelism()` unless `HIRSEL_UNTIED` is set).
    default_worker_cap: Option<usize>,
    sinks: Option<Sinks>,
}

use super::pack_slots::PackSlots;

pub(in crate::launcher) struct PackHost {
    config: std::sync::Arc<PackConfig>,
    room: crate::launcher::session::PoolId,
    running: Option<Running>,
    /// Whether this host holds a [`PackSlots`] slot: from before its first spawn until its
    /// process is reaped.
    slot: bool,
    /// A process of this host outlived its kill: its slot is never given back.
    unreaped: bool,
    /// Starts the pack host has not answered.
    pub(super) starting: FxHashMap<Child, PreparedChild>,
    pub(super) serving: FxHashSet<Child>,
    /// In-flight telemetry tail requests forwarded to this pack host.
    pub(super) tailing: Vec<(u64, Child)>,
    /// The launch of each child the pack host starts or serves.
    launches: FxHashMap<Child, Launch>,
    /// Stage and Published commands whose step the pack host has not answered,
    /// in the order it was asked.
    relays: VecDeque<Relay>,
    /// Children whose head was told of a staged candidate and has not answered.
    answering: FxHashSet<Child>,
    /// Heads stopped for a cold replacement, with the launch that replaces each.
    cold: FxHashMap<Child, Launch>,
}

pub(super) fn starting_in<'a>(
    named: &'a mut std::collections::BTreeMap<crate::launcher::session::PoolId, PackHost>,
    child: &Child,
) -> Option<&'a mut PreparedChild> {
    named
        .values_mut()
        .find_map(|pack| pack.starting.get_mut(child))
}

struct Relay {
    child: Child,
    command: HostCommand,
    /// For a Stage, the launch that replaces the Place cold.
    cold: Option<Launch>,
}

struct StartTokens {
    secret: Option<u64>,
    places: Option<u64>,
    stderr: Option<u64>,
}

/// What one live Place adds to the pack host's memory limit. Budget 16 MiB for the
/// runtime's private writable mappings. Linux `RLIMIT_DATA` counts the full writable
/// size of sparse Store buffers and task stacks. Add the default root heap allowance,
/// [`PLACE_DEFAULT_BYTES`](hirsel_config_schema::launch::PLACE_DEFAULT_BYTES).
const PLACE_BYTES: u64 = (16 << 20) + hirsel_config_schema::launch::PLACE_DEFAULT_BYTES;

/// The pack host's memory limit (docs/spec/launch.md "Serving executor"). An operator's
/// `HIRSEL_MEMORY_LIMIT` (`explicit`, the launcher's own limit in force) holds as it is.
/// Otherwise the limit is a helper's [`DEFAULT_LIMIT`](hirsel_guard::DEFAULT_LIMIT) for the
/// pack host's own pools and code, plus [`PLACE_BYTES`] for each of `max_places`, at most
/// `host_bytes` (the host's memory, 0 when unknown) and never under the helper default.
/// It is whole GiB, which every allocator arena block divides.
pub(in crate::launcher) fn memory_limit(
    explicit: Option<u64>,
    max_places: u64,
    host_bytes: u64,
) -> u64 {
    if let Some(limit) = explicit {
        return limit;
    }
    let wanted = max_places
        .saturating_mul(PLACE_BYTES)
        .saturating_add(hirsel_guard::DEFAULT_LIMIT);
    let capped = if host_bytes == 0 {
        wanted
    } else {
        wanted.min(host_bytes)
    };
    (capped >> 30 << 30).max(hirsel_guard::DEFAULT_LIMIT)
}

/// The launcher's own memory limit when the operator set one with `HIRSEL_MEMORY_LIMIT`.
fn explicit_limit() -> Option<u64> {
    std::env::var_os("HIRSEL_MEMORY_LIMIT").and_then(|_| hirsel_guard::limit())
}

/// The pack host `program`'s command: a helper's environment, its memory limit, the
/// wake-phase sink and the workspace settings.
pub(in crate::launcher) fn command(
    program: &std::path::Path,
    workspace: WorkspaceSettings,
    memory_limit: u64,
) -> Command {
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    command.env("HIRSEL_MEMORY_LIMIT", memory_limit.to_string());
    if hirsel_rt_kernel::wake_phases::enabled() {
        command.arg(hirsel_rt_kernel::wake_phases::FLAG);
        if let Some(value) = hirsel_rt_kernel::wake_phases::sink_env_value() {
            command.env(hirsel_rt_kernel::wake_phases::ENV, value);
        }
    }
    command.args(workspace.arguments());
    command
}

/// The pack host `program`'s command: a helper's environment, its memory limit,
/// an optional default untied worker cap (used only for dev single-Place pack
/// hosts), the wake-phase sink and the workspace settings.
pub(in crate::launcher) fn command_with_worker_cap(
    program: &std::path::Path,
    workspace: WorkspaceSettings,
    memory_limit: u64,
    default_worker_cap: Option<usize>,
) -> Command {
    let mut command = command(program, workspace, memory_limit);
    if let Some(cap) = default_worker_cap {
        crate::child_env::apply_default_worker_cap(&mut command, cap);
    }
    command
}

impl PackConfig {
    /// A pack host for at most `max_places` live Places.
    pub(in crate::launcher) fn new(
        program: PathBuf,
        workspace: WorkspaceSettings,
        retired_code_bytes: u64,
        max_places: u64,
        cwd: PathBuf,
        sinks: Option<Sinks>,
        protected: hirsel_rt_host::os::launcher_paths::LauncherPaths,
    ) -> Self {
        Self {
            program,
            workspace,
            retired_code_bytes,
            memory_limit: memory_limit(
                explicit_limit(),
                max_places,
                crate::host::host_memory_capacity_bytes(),
            ),
            cwd,
            protected,
            dev_store: None,
            dev_workdir: None,
            default_worker_cap: None,
            sinks,
        }
    }

    pub(super) fn program(&self) -> &std::path::Path {
        &self.program
    }
}

impl PackHost {
    fn new(config: std::sync::Arc<PackConfig>, room: crate::launcher::session::PoolId) -> Self {
        Self {
            config,
            room,
            running: None,
            slot: false,
            unreaped: false,
            starting: FxHashMap::default(),
            serving: FxHashSet::default(),
            tailing: Vec::new(),
            launches: FxHashMap::default(),
            relays: VecDeque::new(),
            answering: FxHashSet::default(),
            cold: FxHashMap::default(),
        }
    }

    /// The running pack host's process id.
    pub(in crate::launcher) fn pid(&self) -> Option<libc::pid_t> {
        self.running.as_ref().map(|running| running.process.pid())
    }

    /// Kill and reap the running process, if any. One that outlives its kill marks the host
    /// unreaped.
    fn reap(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.process.signal(libc::SIGKILL);
            if wait_pid(running.process.pid()).is_err() {
                self.unreaped = true;
            }
        }
    }

    /// Give this stopped host's slot back, unless one of its processes was never reaped.
    fn release(&mut self, slots: &mut PackSlots) {
        debug_assert!(self.running.is_none());
        if std::mem::take(&mut self.slot) && !self.unreaped {
            slots.give_back();
        }
    }

    pub(super) fn holds(&self, child: &Child) -> bool {
        self.starting.contains_key(child) || self.serving.contains(child)
    }

    pub(super) fn replacement_generations(&self) -> impl Iterator<Item = [u8; 32]> {
        self.relays
            .iter()
            .filter_map(|relay| relay.cold.as_ref())
            .chain(self.cold.values())
            .map(|launch| launch.generation)
            .filter(|generation| *generation != [0; 32])
    }

    /// The relay the pack host answered for `child`: the oldest one asked.
    fn answered(&mut self, child: &Child) -> Option<Relay> {
        let at = self.relays.iter().position(|relay| &relay.child == child)?;
        self.relays.remove(at)
    }

    /// Send an order that carries no rights to a running pack host. A failed
    /// write marks the host lost for the launcher's next turn.
    pub(super) fn tell(&mut self, order: &Order) -> bool {
        self.running
            .as_mut()
            .is_some_and(|running| running.order(order, vec![]).is_ok())
    }

    fn start(&mut self, poll: &Readiness) -> io::Result<Running> {
        let (ours, theirs) = UnixStream::pair()?;
        let mut command = command_with_worker_cap(
            &self.config.program,
            self.config.workspace,
            self.config.memory_limit,
            self.config.default_worker_cap,
        );
        command
            .arg(self.config.retired_code_bytes.to_string())
            .arg(self.room.argument());
        self.config.protected.designate(&mut command);
        let null = File::options().read(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(null.as_raw_fd())?, Pack::Stdin),
            (above_launch_slots(libc::STDOUT_FILENO)?, Pack::Stdout),
            (above_launch_slots(libc::STDERR_FILENO)?, Pack::Stderr),
            (above_launch_slots(theirs.as_raw_fd())?, Pack::Orders),
        ];
        let lease = telemetry::inherit(
            self.config.sinks.as_ref(),
            Kind::PackHost,
            Pack::Telemetry,
            "",
            &mut command,
            &mut slots,
        )?;
        let process = spawn::start(&command, &self.config.cwd, slots, None, false)?;
        let watched = (|| {
            let exit = poll.watch_exit(&process)?;
            let mut orders = Conn::new(poll, ours)?;
            orders.watch()?;
            Ok::<_, io::Error>((exit, orders))
        })();
        match watched {
            Ok((exit, orders)) => Ok(Running {
                process,
                exit,
                orders,
                pending: VecDeque::new(),
                _telemetry: lease,
            }),
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                if wait_pid(process.pid()).is_err() {
                    self.unreaped = true;
                }
                Err(error)
            }
        }
    }

    /// Send one order. A failed write leaves the stream unusable, so the host
    /// is treated as lost on the launcher's next turn.
    fn order(&mut self, poll: &Readiness, order: &Order, rights: Vec<OwnedFd>) -> io::Result<()> {
        if self.running.is_none() {
            assert!(self.slot, "a pack host spawns only under a held slot");
            self.running = Some(self.start(poll)?);
        }
        let running = self.running.as_mut().expect("started above");
        running.order(order, rights)
    }

    #[expect(clippy::too_many_arguments, reason = "packed start context")]
    fn order_start(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        image: &Image,
        groups: &super::super::group_dir::GroupDirs,
        open_place: impl FnOnce(u64, u64) -> io::Result<(OwnedFd, PathBuf)>,
        scratch: PathBuf,
        journal: Option<super::super::journal::SlotStreams>,
        assets: Option<OwnedFd>,
    ) -> io::Result<StartTokens> {
        let Mode::Serving(_, serve) = &launch.mode else {
            unreachable!("a packed start is a serving launch")
        };
        let packed = image.place().expect("a packed image");
        // The pack host receives the Place or group directory as a right, never a path.
        let (workdir, shown) = match (&self.config.dev_workdir, launch.place) {
            (Some((dev, shown)), _) => (dev.try_clone()?, shown.clone()),
            (None, Some((place, incarnation))) => open_place(place, incarnation)?,
            (None, None) if launch.seat.is_none() => (
                groups.create_store(&launch.group.name)?,
                groups.path(&launch.group.name)?,
            ),
            (None, None) => (
                groups.create(&launch.group.name)?,
                groups.path(&launch.group.name)?,
            ),
        };
        let store = match &self.config.dev_store {
            Some(dev) => Some(dev.try_clone()?),
            None if launch.seat.is_none() => Some(workdir.try_clone()?),
            None => None,
        };
        let xdg_home = if store.is_some() {
            crate::child_env::make_scratch_xdg(&scratch)?;
            &scratch
        } else {
            std::fs::create_dir_all(&scratch)?;
            crate::child_env::make_xdg_bases(workdir.as_fd(), &shown)?;
            &shown
        };
        let (ours, theirs) = UnixStream::pair()?;
        let (front, place) = UnixStream::pair()?;
        // A Hub's `places` stream follows its lifecycle and Front streams.
        // The pack host exchanges `places.Seed` before it sends Started.
        let (mut places, mut hub, mut places_token) = (None, None, None);
        if let Some(params) = &image.services.places {
            let (ours, theirs) = UnixStream::pair()?;
            let mut stream = PlacesStream::new(Conn::new(poll, ours)?, params.clone());
            stream.watch()?;
            places_token = Some(stream.token());
            places = Some(stream);
            hub = Some(theirs);
        }
        let mut rights = super::super::sealed::packed_rights(
            &image.sealed,
            &self.config.protected.state,
            &std::path::absolute(xdg_home)?,
            self.config.dev_workdir.is_some(),
        )?;
        if let Some((seat, _)) = &launch.seat {
            // A packed seat is streamed: its journal helper holds the custody key.
            rights.extend(super::super::seat::streamed_rights(seat));
        }
        let (entry_pipe, mut secret_delivery) = (!rights.is_empty())
            .then(|| SecretDelivery::channel(poll, &rights))
            .transpose()?
            .unzip();
        let resolver = image
            .services
            .resolver
            .needed()
            .then(|| image.services.resolver.channel(None))
            .transpose()?;
        // The pack host reads the rights before it sends Started.
        let secret_token = if let Some(delivery) = &mut secret_delivery {
            delivery.watch.set(WRITE)?;
            Some(delivery.watch.token())
        } else {
            None
        };
        let has_journal = journal.is_some();
        let (mut stderr_tail, stderr_write) = super::super::stderr_tail::StderrTail::pipe(poll)?;
        let stderr_token = stderr_tail.arm()?;
        let prepared = PreparedChild {
            handover: None,
            opener: None,
            secret_delivery,
            reattach_front: false,
            opening: Some(ServingOpen {
                version: (serve.activation != 0).then_some(serve.activation),
                store: serve.store_id,
                n_place: image.n_place,
            }),
            endpoint: Some(Conn::new(poll, ours)?),
            front: Some(front),
            answer: None,
            install_target: None,
            triggers: None,
            cgroup: None,
            places,
            telemetry: None,
            stderr: Some(stderr_tail),
        };
        let child = launch.child();
        let kept = launch.clone();
        let order = Order::Start(Box::new(Start {
            launch,
            code: packed.code.clone(),
            root: packed.root,
            decoded_bytes: packed.decoded_bytes,
            module: packed.module.clone(),
            digest: image.digest,
            n_place: image.n_place,
            scratch,
            places: hub.is_some(),
            entry_rights: !image.sealed.is_empty(),
            resolver: resolver.as_ref().map(|(_, instance)| *instance),
            journal: has_journal,
            assets: assets.is_some(),
            store: store.is_some(),
        }));
        if hirsel_rt_kernel::wake_phases::enabled()
            && let Mode::Serving(generation, serve) = &kept.mode
        {
            hirsel_rt_kernel::wake_phases::emit_direct(
                "packed",
                &child.group.name,
                *generation,
                serve.store_id,
                "launcher_start_order",
                hirsel_rt_kernel::wake_phases::now_ns(),
            );
        }
        let mut rights = vec![theirs.into(), place.into(), workdir, stderr_write];
        rights.extend(hub.map(OwnedFd::from));
        rights.extend(entry_pipe);
        if let Some(slot) = journal {
            rights.extend([slot.data, slot.control, slot.object].map(OwnedFd::from));
        }
        rights.extend(assets);
        rights.extend(store);
        rights.extend(resolver.map(|(fd, _)| OwnedFd::from(fd)));
        self.order(poll, &order, rights)?;
        self.launches.insert(child.clone(), kept);
        self.starting.insert(child, prepared);
        Ok(StartTokens {
            secret: secret_token,
            places: places_token,
            stderr: stderr_token,
        })
    }
}

impl Drop for PackHost {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
        }
    }
}

/// A launch handed back for a dedicated process, with the journal streams and asset tree
/// it was offered.
type Unpacked = (
    Launch,
    Image,
    Option<super::super::journal::SlotStreams>,
    Option<OwnedFd>,
);

impl ChildSupervisor {
    /// Serve at most `max_places` packed Places in a pack host process of the executable
    /// at `program`.
    pub(in crate::launcher) fn supervise_pack_host(
        &mut self,
        program: PathBuf,
        workspace: WorkspaceSettings,
        max_places: u64,
        cwd: PathBuf,
    ) {
        self.pack_config = Some(std::sync::Arc::new(PackConfig::new(
            program,
            workspace,
            self.retired_code_bytes,
            max_places,
            cwd,
            self.sinks.clone(),
            self.protected.clone(),
        )));
    }

    pub(in crate::launcher) fn supervise_dev_pack_host(
        &mut self,
        program: PathBuf,
        cwd: PathBuf,
        workdir: &Path,
        app_dir: &Path,
    ) -> io::Result<()> {
        // Dev sets no `host.max_places`: its pack host keeps a helper's default limit.
        let mut pack = PackConfig::new(
            program,
            WorkspaceSettings::DEFAULT,
            self.retired_code_bytes,
            0,
            cwd,
            self.sinks.clone(),
            self.protected.clone(),
        );
        pack.dev_store = Some(crate::host::spawn::open_cwd(app_dir)?);
        pack.dev_workdir = Some((crate::host::spawn::open_cwd(workdir)?, workdir.to_owned()));
        pack.default_worker_cap = Some(crate::child_env::HELPER_DEFAULT_MAX_WORKERS);
        self.dev_workdir = Some(workdir.to_owned());
        self.dev_store = Some(app_dir.to_owned());
        self.pack_config = Some(std::sync::Arc::new(pack));
        Ok(())
    }

    pub(super) fn packs(&self) -> impl Iterator<Item = &PackHost> {
        self.named_packs.values()
    }

    fn pack_for_child(&mut self, child: &Child) -> Option<&mut PackHost> {
        self.named_packs.values_mut().find(|pack| pack.holds(child))
    }

    /// Order a serving start from the pack host when the image has a Place
    /// module and the launch needs nothing only a process has: a recording, the
    /// launch words its native entry parses.
    /// Any other launch is handed back for a dedicated process.
    #[expect(clippy::too_many_arguments, reason = "packed start context")]
    pub(super) fn start_packed(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        image: Image,
        journal: Option<super::super::journal::SlotStreams>,
        assets: Option<OwnedFd>,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) -> Option<Unpacked> {
        let room = match &launch.mode {
            Mode::Serving(_, serve) => &serve.room,
            _ => return Some((launch, image, journal, assets)),
        };
        let Some(pool) = room.pool() else {
            if image.place().is_some() {
                self.fail_active_start(
                    &launch.child(),
                    Refusal::Unbuilt("room: Process requires a dedicated assembly".into()),
                    notices,
                );
                return None;
            }
            return Some((launch, image, journal, assets));
        };
        if image.place().is_some() && launch.seat.is_some() && journal.is_none() {
            self.fail_active_start(
                &launch.child(),
                Refusal::Unbuilt("a packed Fleet seat requires a journal slot".into()),
                notices,
            );
            return None;
        }
        let packs = launch.recording.is_none()
            && image.place().is_some()
            && !launch
                .args
                .first()
                .is_some_and(|w| w.starts_with("--hirsel-"));
        if !packs || self.pack_config.is_none() || self.pack_slots.limit == 0 {
            if matches!(room, crate::launcher::session::ServingRoom::Required(_)) {
                self.fail_active_start(
                    &launch.child(),
                    Refusal::Unbuilt("room: Pool requires a packed serving image".into()),
                    notices,
                );
                return None;
            }
            return Some((launch, image, journal, assets));
        }
        // A pool with a host keeps its slot; a new one takes a slot before its map entry.
        let held = self.named_packs.get(&pool).is_some_and(|pack| pack.slot);
        if !held && !self.pack_slots.try_take() {
            let limit = self.pack_slots.limit;
            self.fail_active_start(&launch.child(), Refusal::PackCapacity(limit), notices);
            return None;
        }
        let scratch = self.scratch_of(&launch.group);
        let config = self.pack_config.as_ref().expect("checked above");
        let pack = self
            .named_packs
            .entry(pool)
            .or_insert_with_key(|name| PackHost::new(config.clone(), name.clone()));
        if !held {
            pack.slot = true;
            pack.unreaped = false;
        }
        let child = launch.child();
        let places = &self.places;
        let place_live = &self.place_live;
        let deferred_reap = &mut self.deferred_reap;
        match pack.order_start(
            poll,
            launch,
            &image,
            &self.groups,
            |place, incarnation| {
                let (fd, deferred) =
                    places.create(place, incarnation, |p, i| place_live.contains_key(&(p, i)))?;
                for old in deferred {
                    deferred_reap.insert((place, old));
                }
                Ok((fd, places.path(place, incarnation)?))
            },
            scratch,
            journal,
            assets,
        ) {
            Ok(tokens) => {
                if let Some(token) = tokens.secret {
                    self.tokens
                        .insert(token, WatchTarget::SecretDelivery(child.clone()));
                }
                if let Some(token) = tokens.places {
                    self.tokens
                        .insert(token, WatchTarget::Places(child.clone()));
                }
                if let Some(token) = tokens.stderr {
                    self.tokens
                        .insert(token, WatchTarget::Stderr(child.clone()));
                }
                if let Some(signal) = pending_signal {
                    self.signal_packed(&child, signal);
                }
            }
            Err(error) => {
                self.fail_active_start(&child, Refusal::Spawn(error.to_string()), notices);
            }
        }
        None
    }

    /// Stop asks the Place to drain; Kill requests a run stop on its Execution.
    pub(super) fn signal_packed(&mut self, child: &Child, signal: i32) -> bool {
        let Some(pack) = self.pack_for_child(child) else {
            return false;
        };
        let order = if signal == libc::SIGKILL {
            Order::Kill(child.clone())
        } else {
            Order::Stop(child.clone())
        };
        pack.tell(&order)
    }

    /// Whether the pack host serves `child`, so that it stages and publishes
    /// the child's replacements.
    pub(in crate::launcher) fn serves_packed(&self, child: &Child) -> bool {
        self.packs().any(|pack| pack.serving.contains(child))
    }

    pub(in crate::launcher) fn serving_assembly(&mut self, child: &Child) -> Option<[u8; 32]> {
        if !self.serves_packed(child) {
            return None;
        }
        self.control
            .inspect(child)??
            .selection
            .as_ref()?
            .assembly
            .as_slice()
            .try_into()
            .ok()
    }

    /// The Place's head answered a staged candidate with `accepted`. A refused
    /// candidate is given up now rather than at the next Stage.
    pub(super) fn answer_packed(&mut self, child: &Child, accepted: bool) {
        let Some(pack) = self.pack_for_child(child) else {
            return;
        };
        if pack.answering.remove(child) && !accepted {
            pack.tell(&Order::Abandon(child.clone()));
        }
    }

    /// One launcher turn of the pack host: its answers to start orders, the
    /// ends of the Places it serves, and its own loss.
    pub(super) fn turn_pack_host(
        &mut self,
        events: &[ReadyEvent],
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        // Each endpoint stays attached to its original room until its process exits.
        for room in self.named_packs.keys().cloned().collect::<Vec<_>>() {
            self.turn_room(&room, events, notices)?;
            if self
                .named_packs
                .get(&room)
                .is_some_and(|pack| pack.starting.is_empty() && pack.serving.is_empty())
                && let Some(mut pack) = self.named_packs.remove(&room)
            {
                pack.reap();
                pack.release(&mut self.pack_slots);
            }
        }
        Ok(())
    }

    fn turn_room(
        &mut self,
        room: &crate::launcher::session::PoolId,
        events: &[ReadyEvent],
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let Some(pack) = self.named_packs.get_mut(room) else {
            return Ok(());
        };
        let Some(running) = &mut pack.running else {
            return Ok(());
        };
        if running.orders.watch.fired(events)
            && !running.pending.is_empty()
            && let Err(error) = Running::flush_orders(&mut running.orders, &mut running.pending)
        {
            eprintln!("hirsel launcher: pack host order stream: {error}");
            running.orders.closed = true;
        }
        running.orders.fill();
        let mut told = Vec::new();
        while let Some(frame) = running.orders.frame() {
            match Notice::decode(&frame) {
                Ok(notice) => told.push(notice),
                Err(_) => running.orders.closed = true,
            }
        }
        let lost = running.orders.closed || running.exit.fired(events);
        if lost {
            pack.reap();
            pack.release(&mut self.pack_slots);
            super::tail::stop_pack_tails(&mut pack.tailing, None, notices);
            eprintln!("hirsel launcher: the pack host was lost");
        }
        for notice in told {
            let pack = self.named_packs.get_mut(room).expect("checked above");
            match notice {
                Notice::Started(child) => {
                    if let Some(prepared) = pack.starting.remove(&child) {
                        pack.serving.insert(child.clone());
                        let mut exits = Vec::new();
                        self.promote_started(
                            child, None, prepared, None, false, &mut exits, notices,
                        )?;
                    }
                }
                Notice::Drain(child) => {
                    if !pack.serving.contains(&child) {
                        continue;
                    }
                    self.drain(&child);
                }
                Notice::Tailed(conn, outcome) => {
                    super::tail::finish_pack_tail(&mut pack.tailing, conn, outcome, notices);
                }
                Notice::Refused(child, why) => {
                    pack.launches.remove(&child);
                    if let Some(prepared) = pack.starting.remove(&child) {
                        if let Some(delivery) = prepared.secret_delivery {
                            self.tokens.remove(&delivery.watch.token());
                        }
                        if let Some(stream) = prepared.places {
                            self.unwatch_places(&child, &stream);
                        }
                        self.end_stderr(&child, prepared.stderr, Status::Code(1));
                        self.fail_active_start(&child, Refusal::Spawn(why), notices);
                    }
                }
                Notice::Ended(child, status) => {
                    pack.relays.retain(|relay| relay.child != child);
                    pack.answering.remove(&child);
                    pack.launches.remove(&child);
                    super::tail::stop_pack_tails(&mut pack.tailing, Some(&child), notices);
                    let cold = pack.cold.remove(&child);
                    if pack.serving.remove(&child) {
                        self.ended(&child, status, None, notices)?;
                        notices.extend(cold.map(ChildNotice::Restart));
                    }
                }
                Notice::Staged(child) | Notice::Published(child) => {
                    let Some(relay) = pack.answered(&child) else {
                        continue;
                    };
                    let staging = matches!(relay.command, HostCommand::Stage { .. });
                    if staging {
                        pack.answering.insert(child.clone());
                    }
                    if !self.send_command(&child, &relay.command) {
                        self.answer_packed(&child, false);
                        let gone = HostReply::Refused("the child has no live endpoint".into());
                        notices.push(ChildNotice::Reply(child, gone));
                    }
                }
                Notice::Unstaged(child, why) => {
                    let Some(relay) = pack.answered(&child) else {
                        continue;
                    };
                    let why = match (why, relay.cold) {
                        (Unstaged::Grants, Some(launch)) => {
                            pack.cold.insert(child.clone(), launch);
                            self.signal(&child, libc::SIGTERM);
                            "the replacement names other grants than its head; the Place is replaced cold".into()
                        }
                        (Unstaged::Grants, None) => {
                            "the replacement names other grants than its head".into()
                        }
                        (Unstaged::Draining(handle), _) => {
                            format!("the preceding generation {handle} is still draining")
                        }
                        (Unstaged::Failed(why), _) => why,
                    };
                    notices.push(ChildNotice::Reply(child, HostReply::Refused(why)));
                }
            }
        }
        if lost {
            let pack = self.named_packs.get_mut(room).expect("checked above");
            let starting: Vec<_> = pack.starting.drain().collect();
            let serving: Vec<_> = pack.serving.drain().collect();
            pack.relays.clear();
            pack.answering.clear();
            pack.launches.clear();
            pack.cold.clear();
            for (child, prepared) in starting {
                if let Some(delivery) = prepared.secret_delivery {
                    self.tokens.remove(&delivery.watch.token());
                }
                if let Some(stream) = prepared.places {
                    self.unwatch_places(&child, &stream);
                }
                self.end_stderr(&child, prepared.stderr, Status::Signal(libc::SIGKILL));
                let why = Refusal::Spawn("the pack host was lost".into());
                self.fail_active_start(&child, why, notices);
            }
            for child in serving {
                self.ended(&child, Status::Signal(libc::SIGKILL), None, notices)?;
            }
        }
        Ok(())
    }
}

#[path = "packed_replacement.rs"]
mod replacement;

#[cfg(test)]
#[path = "packed_memory_law.rs"]
mod tests;
