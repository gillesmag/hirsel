//! Child lifecycle, listener arrivals, exec acknowledgment, and pidfd/cgroup exit watches.
use super::control_session::ChildReport;
use super::places::read_child_outputs;
use super::ready::{CHANGE, NONE, READ, Readiness, ReadyEvent, Watch};
use super::secret_rights::SecretDelivery;
use super::session::{
    Child, ChildState, End, Event, Group, HostCommand, HostReply, Launch, Mode, Refusal, Role,
    Status, WorkloadSample,
};
use super::spawn::{PreparedChild, RunningChild, spawn_child};
use super::{Conn, Image, cgroup, spawn};
use hirsel_core_ids::hex;
use listening::Listening;
use rustc_hash::FxHashMap;
use std::collections::BTreeSet;
use std::fs::File;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Instant;

/// Group admission availability for `Request::Admit`.
pub(super) enum GroupAdmitState {
    Unknown,
    Retiring,
    Active,
}

mod control;
mod dev;
#[cfg(test)]
mod fixtures;
mod front;
mod handover;
mod listening;
mod pack_slots;
pub(super) mod packed;
mod tail;
pub(in crate::launcher) use pack_slots::PackSlots;
mod pending;
mod places;
mod start;
mod stderr;
pub(super) use places::PlacesStream;
pub(super) use start::StartCheck;

/// Notices emitted by [`ChildSupervisor`] for request orchestration and object lifecycle.
pub(super) enum ChildNotice {
    Event(Event),
    Reply(Child, HostReply),
    ClaimReleased(Child),
    Exited(Child),
    /// Start this launch in place of its child, which has ended and been
    /// reported: a cold replacement.
    Restart(Launch),
}

enum WatchTarget {
    Listener(Group),
    Endpoint(Child),
    Places(Child),
    SecretDelivery(Child),
    ChildExit(Child),
    ExecPipe(Child),
    PendingExit(Child),
    Stderr(Child),
}

struct Process {
    handover: Option<super::handover::Endpoint>,
    _opener: Option<super::local_opener::Lease>,
    secret_delivery: Option<SecretDelivery>,
    watch: Option<Watch>,
    child: Option<RunningChild>,
    /// A serving child's private endpoint (descriptor 4).
    endpoint: Option<Conn>,
    front: front::FrontEnd,
    reattach_front: bool,
    report: ChildReport,
    /// Standard output of a child with a bounded answer.
    answer: Option<(File, u64)>,
    install_target: Option<u64>,
    /// A prepare child's `TRIGGERS` file in its export directory, with its bound.
    triggers: Option<(PathBuf, u64)>,
    /// A Hub's `places` stream (RUNNER-SPEC §14.5 "The places relay").
    places: Option<places::PlacesStream>,
    /// A dedicated serving child's sink region, let go when the process is.
    telemetry: Option<spawn::ChildTelemetry>,
    stderr: Option<super::stderr_tail::StderrTail>,
}

struct Kept {
    process: Option<Process>,
    install_reply: Option<HostReply>,
    /// The last `Owed` reply a serving child sent, replayed after each inventory while
    /// the child runs (RUNNER-SPEC §14.5 "The control session").
    owed: Option<HostReply>,
    mailbox_depth: Option<(u64, u64)>,
}

struct PendingChild {
    error_watch: Option<Watch>,
    pidfd_watch: Option<Watch>,
    spawn: Option<spawn::PendingSpawn>,
    prepared: PreparedChild,
    op: u64,
}

struct Unconfirmed {
    group_watch: bool,
    watch: Watch,
    running: RunningChild,
    _prepared: PreparedChild,
}

pub(super) enum ChildProgram {
    Application(Image, bool),
    StoreControl,
}

struct QueuedStart {
    launch: Launch,
    program: ChildProgram,
    journal: Option<super::journal::SlotStreams>,
}

pub(super) struct InstalledCalls {
    pub(super) bytes: Vec<u8>,
    opening_genesis: bool,
}

pub(super) struct ChildSupervisor {
    pub(super) broker: super::handover::HandoverBroker,
    pub(super) cores: super::cores_settings::Leases,
    control: control::Control,
    draining: FxHashMap<Child, Unconfirmed>,
    failed_cleanup: FxHashMap<Child, pending::Cleanup>,
    cleanup_at: Option<Instant>,
    cgroup_root: Option<PathBuf>,
    pub(super) protected: hirsel_rt_host::os::launcher_paths::LauncherPaths,
    scratch: PathBuf,
    groups: super::group_dir::GroupDirs,
    places: super::place_dir::PlaceDirs,
    child_place: FxHashMap<Child, (u64, u64)>,
    place_live: FxHashMap<(u64, u64), usize>,
    deferred_reap: BTreeSet<(u64, u64)>,
    #[cfg(test)]
    pub(super) stderr: Option<File>,
    #[cfg(test)]
    pub(in crate::launcher) logged_stderr: Vec<String>,
    pub(super) listeners: FxHashMap<Box<str>, Listening>,
    children: FxHashMap<Child, Kept>,
    pending: FxHashMap<Child, PendingChild>,
    start_queue: FxHashMap<Child, QueuedStart>,
    /// Stop orders kept until the serving generation leaves custody.
    ordered_stops: BTreeSet<Child>,
    /// Catalog attachments can change while the execution that owns this table survives.
    pub(super) hub_bindings: FxHashMap<Child, InstalledCalls>,
    /// The asset generation whose tree each started child was handed ([`Self::linked_generations`]).
    linked: FxHashMap<Child, [u8; 32]>,
    group_live: FxHashMap<Group, usize>,
    group_serving: FxHashMap<Group, usize>,
    tokens: FxHashMap<u64, WatchTarget>,
    places_deadlines: BTreeSet<(u64, Child)>,
    already_exited: Vec<Child>,
    fronts: front::Fronts,
    pack_config: Option<std::sync::Arc<packed::PackConfig>>,
    pub(super) retired_code_bytes: u64,
    named_packs: std::collections::BTreeMap<crate::launcher::session::PoolId, packed::PackHost>,
    /// `host.places.pack_processes`: the pack host processes held across every pool.
    pub(super) pack_slots: PackSlots,
    dev_workdir: Option<PathBuf>,
    dev_store: Option<PathBuf>,
    pub(super) dev_trace: Option<crate::dev_telemetry::Session>,
    pub(super) bucket: Option<super::seat::Credentials>,
    pub(super) flight: Option<super::flight::Recorder>,
    #[cfg(test)]
    pub(super) store_control: Option<PathBuf>,
    /// The host's sink regions, when it runs a Telemetry Unit.
    pub(super) sinks: Option<super::telemetry::Sinks>,
}

#[cfg(test)]
pub(in crate::launcher) use control::Unanswered;
pub(in crate::launcher) use control::{Collection, CollectionDecision};

impl ChildSupervisor {
    pub(in crate::launcher) fn collection(
        &mut self,
        action: Collection,
    ) -> Option<CollectionDecision> {
        match self
            .control
            .dispatch(0, control::Input::Collection(action))?
        {
            control::Effect::CollectionStep(decision) => Some(decision),
            _ => {
                self.control.invalid("unexpected collection result");
                None
            }
        }
    }

    pub(super) fn new(
        poll: &Readiness,
        cgroup_root: Option<PathBuf>,
        protected: hirsel_rt_host::os::launcher_paths::LauncherPaths,
        scratch: PathBuf,
        groups: super::group_dir::GroupDirs,
        places: super::place_dir::PlaceDirs,
    ) -> io::Result<Self> {
        Ok(Self {
            broker: Default::default(),
            control: control::Control::start(poll, &scratch)?,
            draining: FxHashMap::default(),
            failed_cleanup: FxHashMap::default(),
            cleanup_at: None,
            cgroup_root,
            protected,
            scratch,
            groups,
            places,
            child_place: FxHashMap::default(),
            place_live: FxHashMap::default(),
            deferred_reap: BTreeSet::new(),
            #[cfg(test)]
            stderr: None,
            #[cfg(test)]
            logged_stderr: Vec::new(),
            listeners: FxHashMap::default(),
            children: FxHashMap::default(),
            pending: FxHashMap::default(),
            start_queue: FxHashMap::default(),
            ordered_stops: BTreeSet::new(),
            hub_bindings: FxHashMap::default(),
            linked: FxHashMap::default(),
            cores: Default::default(),
            group_live: FxHashMap::default(),
            group_serving: FxHashMap::default(),
            tokens: FxHashMap::default(),
            places_deadlines: BTreeSet::new(),
            already_exited: Vec::new(),
            fronts: front::Fronts::default(),
            pack_config: None,
            retired_code_bytes: hirsel_compiler::DEFAULT_RETIRED_BYTES,
            named_packs: Default::default(),
            pack_slots: PackSlots::new(hirsel_config_schema::host_v1::DEFAULT_PLACE_PACK_PROCESSES),
            dev_workdir: None,
            dev_store: None,
            dev_trace: None,
            bucket: None,
            flight: None,
            #[cfg(test)]
            store_control: None,
            sinks: None,
        })
    }

    pub(super) fn has_exec_observation(&self, events: &[ReadyEvent]) -> bool {
        events.iter().any(|event| {
            matches!(
                self.tokens.get(&event.token()),
                Some(WatchTarget::ExecPipe(_) | WatchTarget::PendingExit(_))
            )
        })
    }

    pub(super) fn check_control(&mut self, events: &[ReadyEvent]) -> io::Result<()> {
        self.control.check(events)
    }

    pub(super) fn scratch_of(&self, group: &Group) -> PathBuf {
        self.scratch.join(format!(
            "{}-{}",
            hex::encode(group.name.as_bytes()),
            group.incarnation
        ))
    }

    pub(super) fn group_admit_state(&self, group: &Group) -> GroupAdmitState {
        match self.listener(group) {
            None => GroupAdmitState::Unknown,
            Some(listener) if listener.retiring => GroupAdmitState::Retiring,
            Some(_) => GroupAdmitState::Active,
        }
    }

    pub(super) fn sample_workload(&self, child: Child) -> Option<WorkloadSample> {
        if !matches!(child.role, Role::Serving(_)) {
            return None;
        }
        let kept = self.children.get(&child)?;
        let process = kept.process.as_ref()?;
        let rss = if let Some(running) = &process.child {
            if running.status.is_some() {
                return None;
            }
            let rss = Self::resident_memory(running);
            // The unreaped leader pins the PID. Discard values for an ended Place.
            if running.process.exited() {
                return None;
            }
            rss
        } else {
            // Packed Places share an OS process and have no per-Place RSS.
            None
        };
        (rss.is_some() || kept.mailbox_depth.is_some()).then_some(WorkloadSample {
            child,
            rss,
            mailbox_depth: kept.mailbox_depth,
        })
    }

    fn resident_memory(running: &RunningChild) -> Option<(u64, u64)> {
        let bytes = hirsel_core_driver::host::process_resident_bytes(running.process.pid() as u32)?;
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some((at.as_millis().try_into().ok()?, bytes))
    }

    pub(super) fn record_mailbox_depth(&mut self, child: &Child, at: u64, depth: u64) {
        if matches!(child.role, Role::Serving(_))
            && let Some(kept) = self.children.get_mut(child)
            && kept.process.is_some()
        {
            kept.mailbox_depth = Some((at, depth));
        }
    }

    pub(super) fn serves_fork_source(&self, source: &Child, place: u64) -> bool {
        matches!(source.role, Role::Serving(_))
            && self
                .children
                .get(source)
                .is_some_and(|kept| kept.process.is_some())
            && self
                .child_place
                .get(source)
                .is_some_and(|(p, _)| *p == place)
    }

    pub(super) fn may_hold_fork_capture(&self, child: &Child) -> bool {
        self.children.contains_key(child)
            || self.draining.contains_key(child)
            || self.failed_cleanup.contains_key(child)
            || self.pending.contains_key(child)
            || self.start_queue.contains_key(child)
    }

    fn group_live_count(&self, group: &Group) -> usize {
        self.group_live.get(group).copied().unwrap_or(0)
    }

    fn group_serving_count(&self, group: &Group) -> usize {
        self.group_serving.get(group).copied().unwrap_or(0)
    }

    fn sync_listener_watch(&mut self, group: &Group) -> io::Result<()> {
        let serving = self.group_serving_count(group) > 0;
        if let Some(listener) = self.listener_mut(group)
            && let Some(socket) = &mut listener.socket
        {
            let cold = !listener.reported && !listener.retiring && !serving;
            socket.watch.set(if cold { READ } else { NONE })?;
        }
        Ok(())
    }

    fn inc_active(&mut self, child: &Child, place: Option<(u64, u64)>) -> io::Result<()> {
        *self.group_live.entry(child.group.clone()).or_insert(0) += 1;
        if matches!(child.role, Role::Serving(_) | Role::StoreControl(_)) {
            *self.group_serving.entry(child.group.clone()).or_insert(0) += 1;
            self.sync_listener_watch(&child.group)?;
        }
        if !matches!(child.role, Role::Reader(_)) {
            self.inc_place(child, place);
        }
        Ok(())
    }

    fn dec_active(&mut self, child: &Child) -> io::Result<()> {
        self.cores.release(child);
        self.ordered_stops.remove(child);
        self.hub_bindings.remove(child);
        self.dec_place(child);
        if let Some(count) = self.group_live.get_mut(&child.group) {
            *count -= 1;
            if *count == 0 {
                self.group_live.remove(&child.group);
            }
        }
        if matches!(child.role, Role::Serving(_) | Role::StoreControl(_)) {
            if let Some(count) = self.group_serving.get_mut(&child.group) {
                *count -= 1;
                if *count == 0 {
                    self.group_serving.remove(&child.group);
                }
            }
            self.sync_listener_watch(&child.group)?;
        }
        Ok(())
    }

    pub(super) fn close(&mut self, group: Group) -> Event {
        self.broker.discard(&group);
        self.withdraw_and_stop(&group);
        if self.listener(&group).is_some()
            && let Some(listener) = self.listeners.remove(group.name.as_str())
        {
            self.control.dispatch(0, control::Input::ClearFront(&group));
            if let Some(socket) = &listener.socket {
                self.tokens.remove(&socket.watch.token());
            }
            drop(listener);
        }
        Event::Closed(group)
    }

    pub(super) fn retire(&mut self, group: &Group, notices: &mut Vec<ChildNotice>) {
        self.broker.discard(group);
        if let Some(listener) = self.listener_mut(group) {
            listener.retiring = true;
            if let Some(socket) = &mut listener.socket {
                socket.disarm();
            }
        }
        self.withdraw_and_stop(group);
        self.check_retired(group, notices);
    }

    fn check_retired(&self, group: &Group, notices: &mut Vec<ChildNotice>) {
        if self.listener(group).is_some_and(|l| l.retiring) && self.group_live_count(group) == 0 {
            notices.push(ChildNotice::Event(Event::Retired(group.clone())));
        }
    }

    fn fail_active_start(
        &mut self,
        child: &Child,
        refusal: Refusal,
        notices: &mut Vec<ChildNotice>,
    ) {
        Self::log_certs_refusal(child, &refusal);
        let _ = self.dec_active(child);
        notices.push(ChildNotice::ClaimReleased(child.clone()));
        notices.push(ChildNotice::Event(Event::Refused(child.clone(), refusal)));
        self.check_retired(&child.group, notices);
    }

    fn begin_spawn(
        &mut self,
        poll: &Readiness,
        mut launch: Launch,
        program: ChildProgram,
        journal: Option<super::journal::SlotStreams>,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let child = launch.child();
        if self.listener(&launch.group).is_none() {
            return self.fail_active_start(&child, Refusal::UnknownGroup, notices);
        }
        if let Some(address) = self.listener_addr(&launch.group) {
            for arg in &mut launch.args {
                if arg == "{origin}" {
                    *arg = format!("http://{address}");
                }
            }
        }
        super::flight::Recorder::configure(self.flight.as_ref(), &mut launch);
        let Some(started) =
            self.start_program(poll, launch, program, journal, pending_signal, notices)
        else {
            return;
        };
        match started {
            Ok((spawn::StartOutcome::Started(spawned), prepared)) => {
                self.finish_started_sync(poll, child, spawned, prepared, pending_signal, notices);
            }
            Ok((spawn::StartOutcome::Pending(pending_spawn), prepared)) => {
                self.install_pending(
                    poll,
                    child,
                    pending_spawn,
                    prepared,
                    pending_signal,
                    notices,
                );
            }
            Err(error) => {
                self.fail_active_start(&child, Refusal::Spawn(error.to_string()), notices);
            }
        }
    }

    fn finish_started_sync(
        &mut self,
        poll: &Readiness,
        child: Child,
        spawned: spawn::Spawned,
        mut prepared: PreparedChild,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let running = RunningChild {
            process: spawned,
            group: prepared.cgroup.take(),
            status: None,
            oom_kills: None,
        };
        let watch = match poll.watch_exit(&running.process) {
            Ok(watch) => watch,
            Err(error) => {
                return self.refuse_started(&child, error, running, notices);
            }
        };
        let mut exits = Vec::new();
        if let Err(error) = self.promote_started(
            child.clone(),
            Some((running, watch)),
            prepared,
            pending_signal,
            false,
            &mut exits,
            notices,
        ) {
            let refusal = Refusal::Spawn(error.to_string());
            Self::log_certs_refusal(&child, &refusal);
            notices.push(ChildNotice::ClaimReleased(child.clone()));
            notices.push(ChildNotice::Event(Event::Refused(child.clone(), refusal)));
            self.check_retired(&child.group, notices);
            return;
        }
        self.already_exited.extend(exits);
    }

    fn spawn_scheduled(
        &mut self,
        poll: &Readiness,
        effect: Option<control::Effect>,
        notices: &mut Vec<ChildNotice>,
    ) -> bool {
        let (child, signal) = match effect {
            Some(control::Effect::Spawn(child, signal)) => (child, signal),
            Some(control::Effect::None) | None => return false,
            _ => {
                self.control.invalid("unexpected spawn effect");
                return false;
            }
        };
        let Some(queued) = self.start_queue.remove(&child) else {
            self.control
                .invalid("supervisor scheduled an unknown launch");
            return false;
        };
        self.begin_spawn(
            poll,
            queued.launch,
            queued.program,
            queued.journal,
            signal.number(),
            notices,
        );
        true
    }

    fn pump_start_queue(&mut self, poll: &Readiness, notices: &mut Vec<ChildNotice>) {
        while !self.start_queue.is_empty() {
            let next = self.control.dispatch(0, control::Input::NextStart);
            if !self.spawn_scheduled(poll, next, notices) {
                break;
            }
        }
    }

    pub(super) fn record_refusal(&mut self, child: &Child) {
        self.control.record(control::Change::Refused(child));
    }

    pub(super) fn acknowledge(&mut self, child: &Child) {
        if self
            .children
            .get(child)
            .is_some_and(|kept| kept.process.is_none())
        {
            self.control.record(control::Change::Acknowledged(child));
            self.children.remove(child);
        }
    }

    /// For a Hub call, false proves the frame was never offered to the endpoint.
    pub(super) fn send_command(&mut self, child: &Child, command: &HostCommand) -> bool {
        let Some(kept) = self.children.get_mut(child) else {
            return false;
        };
        let Some(process) = kept.process.as_mut() else {
            return false;
        };
        let draining = *command == HostCommand::Drain;
        let accepting = *command == HostCommand::StoreAccepted;
        if let HostCommand::Child(key, ..) = command {
            front::wake_mark(key, 0, "launcher_lookup_request");
        }
        // Hello can replay an open after the catalog lost its in-flight claim.
        // Only the broker can clear claimant, after delivering Activate. A replay
        // must never attach Front to a child still waiting for that decision.
        if accepting && process.handover.as_ref().is_some_and(|h| h.claimant) {
            self.signal(child, libc::SIGKILL);
            return false;
        }
        if accepting {
            child.wake_mark("launcher_store_accepted");
            match self.control.opening(control::Open::CatalogAccepted(child)) {
                Some(control::Effect::AcceptStore(Some(_))) => {}
                Some(control::Effect::AcceptStore(None)) | None => return false,
                _ => {
                    self.control.invalid("unexpected Store decision");
                    return false;
                }
            }
        }
        let command = if accepting && process.reattach_front {
            &HostCommand::StoreAcceptedFront
        } else {
            command
        };
        let Some(conn) = process.endpoint.as_mut() else {
            return false;
        };
        if conn.closed {
            return false;
        }
        let front_pending = conn.offering_front();
        if accepting {
            conn.queue_tracked(command);
        } else {
            conn.queue(command);
        }
        conn.flush();
        let _ = conn.watch();
        if conn.closed {
            // A write failure after queueing cannot prove the Hub never saw the call.
            return matches!(command, HostCommand::HubCall(_));
        }
        let front_delivered = front_pending && !conn.offering_front();
        let opened = self.finish_open(child);
        if draining {
            self.deselect_serving(child);
        } else if opened || front_delivered {
            self.sync_child_front(child);
        }
        true
    }

    fn finish_open(&mut self, child: &Child) -> bool {
        let Some(process) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
        else {
            return false;
        };
        if !process.endpoint.as_mut().is_some_and(Conn::take_delivery) {
            return false;
        }
        let sockets = match self.control.opening(control::Open::Delivered(child)) {
            Some(control::Effect::AcceptStore(Some(n))) => n,
            Some(control::Effect::AcceptStore(None)) | None => return false,
            _ => {
                self.control.invalid("unexpected Store delivery");
                return false;
            }
        };
        let front = std::mem::replace(&mut process.front, front::FrontEnd::Absent);
        process.front = match front {
            front::FrontEnd::Held(stream) => front::FrontEnd::Accepted(stream, sockets),
            other => other,
        };
        true
    }

    pub(super) fn record_answer(&mut self, child: &Child, reply: &HostReply) {
        if self
            .children
            .get(child)
            .is_some_and(|kept| kept.process.is_some())
        {
            self.control.record(control::Change::Answered(child, reply));
        }
    }

    pub(super) fn record_owed(&mut self, child: &Child, reply: &HostReply) {
        if let Some(kept) = self.children.get_mut(child) {
            kept.owed = Some(reply.clone());
        }
    }

    pub(super) fn record_deposed(&mut self, child: &Child, reply: &HostReply) {
        if self.children.contains_key(child) {
            self.control.record(control::Change::Answered(child, reply));
        }
    }

    /// Snapshot child inventory, cold readable listeners (marking them reported and
    /// disarming their watches), and replayed `Placed` replies for `Request::Hello`.
    pub(super) fn inventory_for_hello(
        &mut self,
    ) -> Option<(Vec<ChildState>, Vec<Group>, Vec<(Child, HostReply)>)> {
        let children = self.control.inventory()?;
        let mut cold = Vec::new();
        for (name, listener) in &mut self.listeners {
            if listener.socket.is_none() {
                continue;
            }
            let group = Group {
                name: name.to_string(),
                incarnation: listener.incarnation,
            };
            let serving = self.group_serving.get(&group).copied().unwrap_or(0) > 0;
            if !serving && listener.readable() {
                listener.reported = true;
                if let Some(socket) = &mut listener.socket {
                    socket.disarm();
                }
                cold.push(group);
            }
        }
        let mut replayed = Vec::new();
        for row in &children {
            if row.phase != super::session::Phase::Started
                || row.store_accepted
                || !matches!(row.child.role, Role::Serving(_))
            {
                continue;
            }
            match self.control.opening(control::Open::Reopen(&row.child))? {
                control::Effect::Replay(Some(ready)) => {
                    replayed.push((row.child.clone(), HostReply::Opened(ready)))
                }
                control::Effect::Replay(None) => {}
                _ => {
                    self.control.invalid("unexpected Store replay");
                    return None;
                }
            }
        }
        for (child, kept) in &self.children {
            if let Some(reply) = &kept.install_reply {
                replayed.push((child.clone(), reply.clone()));
            }
            if kept.process.is_some()
                && let Some(reply) = &kept.owed
            {
                replayed.push((child.clone(), reply.clone()));
            }
        }
        Some((children, cold, replayed))
    }

    /// Process one readiness turn's events in O(fired_events) time:
    /// 1. Exec pipe acknowledgements (publishing `Launched` before any exit or reply).
    /// 2. Serving child endpoints (flush outbound, drain inbound replies).
    /// 3. Child exits (final endpoint drain, answers/reports, listener sample, `Ended`, `Retired`).
    /// 4. Cold listener arrivals (`Arrived`, disarming watch once reported).
    pub(super) fn step(
        &mut self,
        poll: &Readiness,
        events: &[ReadyEvent],
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let mut exec_ready = Vec::new();
        let mut pending_exited = Vec::new();
        let mut endpoints = Vec::new();
        let mut places = Vec::new();
        let mut stderrs = Vec::new();
        let mut deliveries = Vec::new();
        let mut exits = std::mem::take(&mut self.already_exited);
        let mut arrivals = Vec::new();
        self.turn_ingress(poll, events, notices)?;
        self.expire_places_input()?;
        self.turn_pack_host(events, notices)?;

        for event in events {
            match self.tokens.get(&event.token()) {
                Some(WatchTarget::ExecPipe(child)) => exec_ready.push(child.clone()),
                Some(WatchTarget::PendingExit(child)) => pending_exited.push(child.clone()),
                Some(WatchTarget::Endpoint(child)) => endpoints.push(child.clone()),
                Some(WatchTarget::Places(child)) => places.push(child.clone()),
                Some(WatchTarget::Stderr(child)) => stderrs.push(child.clone()),
                Some(WatchTarget::SecretDelivery(child)) => deliveries.push(child.clone()),
                Some(WatchTarget::ChildExit(child)) => exits.push(child.clone()),
                Some(WatchTarget::Listener(group)) => arrivals.push(group.clone()),
                None => {}
            }
        }

        for child in &exec_ready {
            let exit_fired = pending_exited.contains(child);
            self.poll_pending_exec(child, exit_fired, &mut exits, notices)?;
        }
        for child in &pending_exited {
            if self.pending.contains_key(child) {
                self.poll_pending_exec(child, true, &mut exits, notices)?;
            }
        }
        if !exec_ready.is_empty() || !pending_exited.is_empty() {
            self.pump_start_queue(poll, notices);
        }

        for child in deliveries {
            self.deliver_secrets(&child);
        }
        for child in endpoints {
            self.service_endpoint(&child, notices)?;
        }
        for child in places {
            self.service_places(&child, notices)?;
        }
        for child in stderrs {
            self.drain_stderr(&child);
        }

        for child in exits {
            if self.draining.contains_key(&child) {
                self.complete_unconfirmed(poll, &child, notices)?;
            } else {
                self.complete_child_exit(poll, &child, notices)?;
            }
        }

        for group in arrivals {
            let serving = self.group_serving_count(&group) > 0;
            let arrived = self.listener_mut(&group).is_some_and(|listener| {
                if !listener.reported && !listener.retiring && !serving && listener.readable() {
                    listener.reported = true;
                    if let Some(socket) = &mut listener.socket {
                        socket.disarm();
                    }
                    true
                } else {
                    false
                }
            });
            if arrived {
                notices.push(ChildNotice::Event(Event::Arrived(group)));
            }
        }
        self.retry_failed_cleanup(notices)?;
        Ok(())
    }

    fn service_endpoint(
        &mut self,
        child: &Child,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let mut attached = false;
        if let Some(conn) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
            .and_then(|p| p.endpoint.as_mut())
        {
            let pending = conn.offering_front();
            conn.flush();
            attached = pending && !conn.closed && !conn.offering_front();
        }
        self.drain_endpoint(child, notices);
        if let Some(conn) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
            .and_then(|p| p.endpoint.as_mut())
        {
            conn.watch()?;
        }
        if self.finish_open(child) || attached {
            self.sync_child_front(child);
        }
        Ok(())
    }

    fn drain_endpoint(&mut self, child: &Child, notices: &mut Vec<ChildNotice>) {
        let Some(kept) = self.children.get_mut(child) else {
            return;
        };
        let Some(process) = kept.process.as_mut() else {
            return;
        };
        let Some(conn) = process.endpoint.as_mut() else {
            return;
        };
        let mut refused = false;
        let mut staged = None;
        let flight = &mut self.flight;
        for reply in process.report.read(conn, &child.group.name, |reply| {
            super::flight::consume(flight, reply)
        }) {
            staged = dev::stage_verdict(&reply).or(staged);
            if let HostReply::Child(key, ..) = &reply {
                front::wake_mark(key, 0, "launcher_lookup_answer");
            }
            if let HostReply::Opened(ready) = &reply {
                child.wake_mark("launcher_open_received");
                match self.control.opening(control::Open::Ready(child, ready)) {
                    Some(control::Effect::OpenChecked(Ok(()))) => {
                        child.wake_mark("launcher_open_checked");
                        if let Some(table) = self.hub_bindings.get_mut(child)
                            && std::mem::take(&mut table.opening_genesis)
                            && !hirsel_core_ids::launch::HubBindings::bind_genesis(
                                &mut table.bytes,
                                &child.group.name,
                                ready.version,
                            )
                        {
                            table.bytes.clear();
                        }
                    }
                    Some(control::Effect::OpenChecked(Err(reason))) => {
                        process.report = ChildReport::ProtocolError;
                        refused = true;
                        notices.push(ChildNotice::Reply(
                            child.clone(),
                            HostReply::Refused(reason),
                        ));
                        break;
                    }
                    None => return,
                    _ => {
                        self.control.invalid("unexpected Store open result");
                        return;
                    }
                }
            }
            if matches!(reply, HostReply::Deposed(..) | HostReply::StoreMismatch(..)) {
                self.control.opening(control::Open::Invalidate(child));
            }
            if let HostReply::StoreMismatch(ehi, elo, ahi, alo) = reply {
                eprintln!(
                    "hirsel host: group {}: store identity mismatch (expected {ehi:016x}{elo:016x}, found {ahi:016x}{alo:016x})",
                    child.group.name
                );
            }
            notices.push(ChildNotice::Reply(child.clone(), reply));
        }
        if let Some(accepted) = staged {
            self.answer_packed(child, accepted);
        }
        if refused {
            self.signal(child, libc::SIGKILL);
        }
    }

    fn complete_child_exit(
        &mut self,
        poll: &Readiness,
        child: &Child,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let Some(process) = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.as_mut())
        else {
            return Ok(());
        };
        if let Some(delivery) = process.secret_delivery.take() {
            self.tokens.remove(&delivery.watch.token());
        }
        if let Some(watch) = process.watch.take() {
            self.tokens.remove(&watch.token());
            drop(watch);
        }
        let running = process.child.as_mut().expect("a live child");
        running.reap_leader()?;
        if let Some(group) = &running.group
            && !group.empty()?
        {
            let watch = poll.watch(group.event_fd(), CHANGE)?;
            self.tokens
                .insert(watch.token(), WatchTarget::ChildExit(child.clone()));
            process.watch = Some(watch);
            return Ok(());
        }
        let oom_kills = running.oom_kills;
        let status = process.child.take().expect("a live child").finish()?;
        self.ended(child, status, oom_kills, notices)
    }
}
