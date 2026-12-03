//! Child supervision: indexed listeners and children, pipelined Linux exec acknowledgement,
//! pidfd/cgroup exit watching, serving child endpoints, and cold listener arrivals.
use super::control_session::ChildReport;
use super::places::read_child_outputs;
use super::ready::{CHANGE, NONE, READ, Readiness, ReadyEvent, Watch};
use super::secret_rights::SecretDelivery;
use super::session::{
    Child, ChildState, End, Event, Group, HostCommand, HostReply, Launch, Mode, Phase, Refusal,
    Role, Status,
};
use super::spawn::{PreparedChild, RunningChild, cleanup_cgroup, spawn_child};
use super::{Conn, Image, spawn};
use hirsel_core_ids::hex;
use listening::{Listening, Socket};
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::fs::File;
use std::io;
use std::net::TcpListener;
use std::os::fd::AsRawFd;
use std::path::PathBuf;

/// Maximum children simultaneously awaiting kernel exec acknowledgement.
pub(super) const MAX_CONCURRENT_STARTS: usize = 64;

/// Group admission availability for `Request::Admit`.
pub(super) enum GroupAdmitState {
    Unknown,
    Retiring,
    Active,
}

mod front;
mod listening;
mod packed;
mod places;
mod start;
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
}

struct Process {
    secret_delivery: Option<SecretDelivery>,
    watch: Option<Watch>,
    child: Option<RunningChild>,
    /// A serving child's private endpoint (descriptor 4).
    endpoint: Option<Conn>,
    front: front::FrontEnd,
    reattach_front: bool,
    /// A serving open awaiting the host's durable acceptance. Replay it after Hello.
    opened: Option<(HostReply, HostCommand)>,
    opening: Option<super::store_open::ServingOpen>,
    report: ChildReport,
    /// Standard output of a child with a bounded answer.
    answer: Option<(File, u64)>,
    install_target: Option<u64>,
    /// A prepare child's `TRIGGERS` file in its export directory, with its bound.
    triggers: Option<(PathBuf, u64)>,
    /// A Hub's `places` stream (RUNNER-SPEC §14.5 "The places relay").
    places: Option<places::PlacesStream>,
    /// A dedicated serving child's sink region, let go when the process is.
    _telemetry: Option<super::telemetry::Lease>,
}

struct Kept {
    state: ChildState,
    process: Option<Process>,
    install_reply: Option<HostReply>,
}

struct PendingChild {
    error_watch: Option<Watch>,
    pidfd_watch: Option<Watch>,
    spawn: Option<spawn::PendingSpawn>,
    prepared: PreparedChild,
    pending_signal: Option<i32>,
    exited_early: bool,
}

pub(super) enum ChildProgram {
    Application(Image),
    StoreControl,
}

struct QueuedStart {
    launch: Launch,
    program: ChildProgram,
}

pub(super) struct ChildSupervisor {
    cgroup_root: Option<PathBuf>,
    scratch: PathBuf,
    #[cfg(test)]
    pub(super) stderr: Option<File>,
    pub(super) listeners: FxHashMap<Box<str>, Listening>,
    children: FxHashMap<Child, Kept>,
    pending: FxHashMap<Child, PendingChild>,
    queued_signals: FxHashMap<Child, Option<i32>>,
    start_queue: VecDeque<QueuedStart>,
    group_live: FxHashMap<Group, usize>,
    group_serving: FxHashMap<Group, usize>,
    tokens: FxHashMap<u64, WatchTarget>,
    already_exited: Vec<Child>,
    fronts: front::Fronts,
    pack: Option<packed::PackHost>,
    pub(super) bucket: Option<super::seat::Credentials>,
    pub(super) flight: Option<super::flight::Recorder>,
    #[cfg(test)]
    pub(super) store_control: Option<PathBuf>,
    /// The host's sink regions, when it runs a Telemetry Unit.
    pub(super) sinks: Option<super::telemetry::Sinks>,
}

impl ChildSupervisor {
    pub(super) fn new(cgroup_root: Option<PathBuf>, scratch: PathBuf) -> Self {
        Self {
            cgroup_root,
            scratch,
            #[cfg(test)]
            stderr: None,
            listeners: FxHashMap::default(),
            children: FxHashMap::default(),
            pending: FxHashMap::default(),
            queued_signals: FxHashMap::default(),
            start_queue: VecDeque::new(),
            group_live: FxHashMap::default(),
            group_serving: FxHashMap::default(),
            tokens: FxHashMap::default(),
            already_exited: Vec::new(),
            fronts: front::Fronts::default(),
            pack: None,
            bucket: None,
            flight: None,
            #[cfg(test)]
            store_control: None,
            sinks: None,
        }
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

    fn inc_active(&mut self, child: &Child) -> io::Result<()> {
        *self.group_live.entry(child.group.clone()).or_insert(0) += 1;
        if matches!(child.role, Role::Serving(_) | Role::StoreControl(_)) {
            *self.group_serving.entry(child.group.clone()).or_insert(0) += 1;
            self.sync_listener_watch(&child.group)?;
        }
        Ok(())
    }

    fn dec_active(&mut self, child: &Child) -> io::Result<()> {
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

    pub(super) fn bind(&mut self, poll: &Readiness, group: Group, address: &str) -> Event {
        if let Some(held) = self.listeners.get(group.name.as_str()) {
            return if held.incarnation != group.incarnation {
                let held = held.incarnation;
                Event::BindFailed(group, format!("the name is bound at incarnation {held}"))
            } else {
                self.bound(group)
            };
        }
        if self.group_live_count(&group) > 0 {
            return Event::BindFailed(group, "the group has live children".into());
        }
        // An empty address binds no listener: the group is reached by its Place route.
        let socket = if address.is_empty() {
            None
        } else {
            let listener = match TcpListener::bind(address) {
                Ok(listener) => listener,
                Err(error) => return Event::BindFailed(group, error.to_string()),
            };
            let mut watch = poll.watch(listener.as_raw_fd());
            if let Err(error) = watch.set(READ) {
                return Event::BindFailed(group, error.to_string());
            }
            self.tokens
                .insert(watch.token(), WatchTarget::Listener(group.clone()));
            Some(Box::new(Socket { watch, listener }))
        };
        self.listeners.insert(
            group.name.clone().into_boxed_str(),
            Listening::new(group.incarnation, socket),
        );
        self.bound(group)
    }

    pub(super) fn close(&mut self, group: Group) -> Event {
        self.withdraw_front(&group);
        if self.listener(&group).is_some()
            && let Some(listener) = self.listeners.remove(group.name.as_str())
        {
            if let Some(socket) = &listener.socket {
                self.tokens.remove(&socket.watch.token());
            }
            drop(listener);
        }
        Event::Closed(group)
    }

    pub(super) fn retire(&mut self, group: &Group, notices: &mut Vec<ChildNotice>) {
        if let Some(listener) = self.listener_mut(group) {
            listener.retiring = true;
            if let Some(socket) = &mut listener.socket {
                socket.disarm();
            }
        }
        self.withdraw_front(group);
        self.check_retired(group, notices);
    }

    fn check_retired(&self, group: &Group, notices: &mut Vec<ChildNotice>) {
        if self.listener(group).is_some_and(|l| l.retiring) && self.group_live_count(group) == 0 {
            notices.push(ChildNotice::Event(Event::Retired(group.clone())));
        }
    }

    /// Reserve and launch (or enqueue when at the concurrent-start bound) a validated start
    /// whose store-holder claim has already been acquired.
    pub(super) fn start_reserved(
        &mut self,
        poll: &Readiness,
        launch: Launch,
        program: ChildProgram,
        notices: &mut Vec<ChildNotice>,
    ) {
        let child = launch.child();
        if let Err(error) = self.inc_active(&child) {
            let refusal = Refusal::Spawn(error.to_string());
            Self::log_certs_refusal(&child, &refusal);
            notices.push(ChildNotice::ClaimReleased(child.clone()));
            notices.push(ChildNotice::Event(Event::Refused(child, refusal)));
            return;
        }
        if self.pending.len() >= MAX_CONCURRENT_STARTS {
            self.queued_signals.insert(child, None);
            self.start_queue.push_back(QueuedStart { launch, program });
            return;
        }
        self.begin_spawn(poll, launch, program, None, notices);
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
        let Some(started) = self.start_program(poll, launch, program, pending_signal, notices)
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

    fn install_pending(
        &mut self,
        poll: &Readiness,
        child: Child,
        pending_spawn: spawn::PendingSpawn,
        mut prepared: PreparedChild,
        pending_signal: Option<i32>,
        notices: &mut Vec<ChildNotice>,
    ) {
        let mut error_watch = poll.watch(pending_spawn.error_fd());
        let error_token = error_watch.token();
        let (source, exit_token, exit_fd) = pending_spawn.exit_source();
        let watch_setup = error_watch
            .set(READ)
            .and_then(|()| poll.watch_exit_source(source, exit_token, exit_fd));
        let pidfd_watch = match watch_setup {
            Ok(watch) => watch,
            Err(error) => {
                drop(error_watch);
                pending_spawn.kill_and_reap();
                if let Some(group) = prepared.cgroup.take() {
                    let _ = cleanup_cgroup(group);
                }
                return self.fail_active_start(&child, Refusal::Spawn(error.to_string()), notices);
            }
        };
        if pending_signal == Some(libc::SIGKILL) {
            let _ = pending_spawn.signal(libc::SIGKILL);
        }
        self.tokens
            .insert(error_token, WatchTarget::ExecPipe(child.clone()));
        self.tokens
            .insert(pidfd_watch.token(), WatchTarget::PendingExit(child.clone()));
        let exited_early = pidfd_watch.is_exited();
        self.pending.insert(
            child,
            PendingChild {
                error_watch: Some(error_watch),
                pidfd_watch: Some(pidfd_watch),
                spawn: Some(pending_spawn),
                prepared,
                pending_signal,
                exited_early,
            },
        );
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
        };
        let watch = match poll.watch_exit(&running.process) {
            Ok(watch) => watch,
            Err(error) => {
                if running.signal(libc::SIGKILL).is_ok() {
                    let _ = running.wait();
                }
                return self.fail_active_start(&child, Refusal::Spawn(error.to_string()), notices);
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

    fn poll_pending_exec(
        &mut self,
        child: &Child,
        exit_fired: bool,
        exits: &mut Vec<Child>,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        let Some(entry) = self.pending.get_mut(child) else {
            return Ok(());
        };
        let poll_result = entry.spawn.as_mut().expect("pending spawn").poll_exec();
        match poll_result {
            spawn::ExecPoll::Pending => {
                if exit_fired {
                    entry.exited_early = true;
                }
                Ok(())
            }
            spawn::ExecPoll::Ready(spawned) => {
                let mut entry = self.pending.remove(child).expect("checked above");
                if let Some(error_watch) = entry.error_watch.take() {
                    self.tokens.remove(&error_watch.token());
                    drop(error_watch);
                }
                drop(entry.spawn.take());
                let pidfd_watch = entry.pidfd_watch.take().expect("pending pidfd watch");
                let running = RunningChild {
                    process: spawned,
                    group: entry.prepared.cgroup.take(),
                    status: None,
                };
                if let Err(error) = self.promote_started(
                    child.clone(),
                    Some((running, pidfd_watch)),
                    entry.prepared,
                    entry.pending_signal,
                    exit_fired || entry.exited_early,
                    exits,
                    notices,
                ) {
                    let refusal = Refusal::Spawn(error.to_string());
                    Self::log_certs_refusal(child, &refusal);
                    notices.push(ChildNotice::ClaimReleased(child.clone()));
                    notices.push(ChildNotice::Event(Event::Refused(child.clone(), refusal)));
                    self.check_retired(&child.group, notices);
                }
                Ok(())
            }
            spawn::ExecPoll::Failed(error) => {
                let mut entry = self.pending.remove(child).expect("checked above");
                if let Some(error_watch) = entry.error_watch.take() {
                    self.tokens.remove(&error_watch.token());
                    drop(error_watch);
                }
                if let Some(pidfd_watch) = entry.pidfd_watch.take() {
                    self.tokens.remove(&pidfd_watch.token());
                    drop(pidfd_watch);
                }
                drop(entry.spawn.take());
                if let Some(group) = entry.prepared.cgroup.take() {
                    cleanup_cgroup(group)?;
                }
                self.dec_active(child)?;
                let refusal = Refusal::Spawn(error.to_string());
                Self::log_certs_refusal(child, &refusal);
                notices.push(ChildNotice::ClaimReleased(child.clone()));
                notices.push(ChildNotice::Event(Event::Refused(child.clone(), refusal)));
                self.check_retired(&child.group, notices);
                Ok(())
            }
        }
    }

    fn pump_start_queue(&mut self, poll: &Readiness, notices: &mut Vec<ChildNotice>) {
        while self.pending.len() < MAX_CONCURRENT_STARTS {
            let Some(queued) = self.start_queue.pop_front() else {
                break;
            };
            let child = queued.launch.child();
            let pending_signal = self.queued_signals.remove(&child).flatten();
            self.begin_spawn(poll, queued.launch, queued.program, pending_signal, notices);
        }
    }

    pub(super) fn signal(&mut self, child: &Child, signal: i32) {
        if self.signal_packed(child, signal) {
            return;
        }
        if let Some(kept) = self.children.get(child)
            && let Some(process) = &kept.process
            && let Some(running) = &process.child
        {
            let _ = running.signal(signal);
            return;
        }
        if let Some(entry) = self.pending.get_mut(child) {
            if signal == libc::SIGKILL {
                entry.pending_signal = Some(libc::SIGKILL);
                if let Some(spawn) = &entry.spawn {
                    let _ = spawn.signal(libc::SIGKILL);
                }
            } else if entry.pending_signal.is_none() {
                entry.pending_signal = Some(signal);
            }
            return;
        }
        if let Some(slot) = self.queued_signals.get_mut(child)
            && (signal == libc::SIGKILL || slot.is_none())
        {
            *slot = Some(signal);
        }
    }

    pub(super) fn acknowledge(&mut self, child: &Child) {
        if self
            .children
            .get(child)
            .is_some_and(|kept| kept.process.is_none())
        {
            self.children.remove(child);
        }
    }

    /// Forward `command` to a live serving child's endpoint. Returns `true` if sent.
    pub(super) fn send_command(&mut self, child: &Child, command: &HostCommand) -> bool {
        let Some(kept) = self.children.get_mut(child) else {
            return false;
        };
        let Some(process) = kept.process.as_mut() else {
            return false;
        };
        let accepting = *command == HostCommand::StoreAccepted;
        let command = match &process.opened {
            None if accepting => return false,
            Some((_, HostCommand::StoreAccepted)) if accepting && process.reattach_front => {
                &HostCommand::StoreAcceptedFront
            }
            Some((_, accepted)) if accepting => accepted,
            _ => command,
        };
        let Some(conn) = process.endpoint.as_mut() else {
            return false;
        };
        let front_pending = conn.offering_front();
        conn.queue(command);
        conn.flush();
        let _ = conn.watch();
        if conn.closed {
            return false;
        }
        if accepting {
            if let Some((HostReply::Opened(ready), _)) = process.opened.take()
                && let front::FrontEnd::Held(stream) =
                    std::mem::replace(&mut process.front, front::FrontEnd::Absent)
            {
                process.front = front::FrontEnd::Accepted(stream, ready.ingress_sockets);
            }
            kept.state.store_accepted = true;
        }
        if accepting || (front_pending && !conn.offering_front()) {
            self.sync_front(&child.group);
        }
        true
    }

    pub(super) fn record_answer(&mut self, child: &Child, reply: &HostReply) {
        if let Some(kept) = self.children.get_mut(child)
            && kept
                .process
                .as_ref()
                .is_some_and(|process| process.opened.is_none())
        {
            kept.state.answer = Some(reply.clone());
        }
    }

    pub(super) fn record_deposed(&mut self, child: &Child, reply: &HostReply) {
        if let Some(kept) = self.children.get_mut(child) {
            kept.state.answer = Some(reply.clone());
        }
    }

    /// Snapshot child inventory, cold readable listeners (marking them reported and
    /// disarming their watches), and replayed `Placed` replies for `Request::Hello`.
    pub(super) fn inventory_for_hello(
        &mut self,
    ) -> (Vec<ChildState>, Vec<Group>, Vec<(Child, HostReply)>) {
        self.abandon_places();
        let children = self
            .children
            .values()
            .map(|kept| kept.state.clone())
            .collect();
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
        for kept in self.children.values() {
            let serving_open = kept
                .process
                .as_ref()
                .and_then(|p| p.opened.as_ref().map(|(reply, _)| reply));
            if let Some(reply) = serving_open.or(kept.install_reply.as_ref()) {
                replayed.push((kept.state.child.clone(), reply.clone()));
            }
        }
        (children, cold, replayed)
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
        let mut deliveries = Vec::new();
        let mut exits = std::mem::take(&mut self.already_exited);
        let mut arrivals = Vec::new();
        self.turn_ingress(poll, events, notices)?;
        self.turn_pack_host(events, notices)?;

        for event in events {
            match self.tokens.get(&event.token()) {
                Some(WatchTarget::ExecPipe(child)) => exec_ready.push(child.clone()),
                Some(WatchTarget::PendingExit(child)) => pending_exited.push(child.clone()),
                Some(WatchTarget::Endpoint(child)) => endpoints.push(child.clone()),
                Some(WatchTarget::Places(child)) => places.push(child.clone()),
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

        for child in exits {
            self.complete_child_exit(poll, &child, notices)?;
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
        if attached {
            self.sync_front(&child.group);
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
            match reply {
                HostReply::Installed(..) => staged = Some(true),
                HostReply::InstallRefused(_) => staged = Some(false),
                _ => {}
            }
            if let HostReply::Opened(ready) = &reply {
                kept.state.store_accepted = false;
                process.opened = None;
                match super::store_open::ServingOpen::accept(&mut process.opening, ready) {
                    Ok(accepted) => {
                        if matches!(child.role, Role::Serving(_)) {
                            process.opened = Some((reply.clone(), accepted));
                        }
                    }
                    Err(why) => {
                        process.report = ChildReport::ProtocolError;
                        refused = true;
                        let refused = HostReply::Refused(why.to_string());
                        notices.push(ChildNotice::Reply(child.clone(), refused));
                        break;
                    }
                }
            }
            if matches!(reply, HostReply::Deposed(..) | HostReply::StoreMismatch(..)) {
                kept.state.store_accepted = false;
                process.opened = None;
                process.opening = None;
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
            let mut watch = poll.watch(group.event_fd());
            watch.set(CHANGE)?;
            self.tokens
                .insert(watch.token(), WatchTarget::ChildExit(child.clone()));
            process.watch = Some(watch);
            return Ok(());
        }
        let status = process.child.take().expect("a live child").finish()?;
        self.ended(child, status, notices)
    }

    /// A child has exited: relay its endpoint's last frames, read its report and answer,
    /// sample its listener, emit its end, and only then re-arm the listener watch.
    fn ended(
        &mut self,
        child: &Child,
        status: Status,
        notices: &mut Vec<ChildNotice>,
    ) -> io::Result<()> {
        self.drain_endpoint(child, notices);
        self.drop_places(child);
        let mut process = self
            .children
            .get_mut(child)
            .and_then(|kept| kept.process.take())
            .expect("a live child");
        if let Some(conn) = process.endpoint.take() {
            self.tokens.remove(&conn.watch.token());
            drop(conn);
        }
        let report = process.report.ended(status);
        let (saved_install, output_events) = read_child_outputs(
            child,
            status,
            process.answer.take(),
            process.install_target,
            process.triggers.take(),
        )?;
        if let Some(reply) = saved_install
            && let Some(kept) = self.children.get_mut(child)
        {
            kept.install_reply = Some(reply);
        }
        for event in output_events {
            notices.push(ChildNotice::Event(event));
        }
        let mut sample = false;
        if matches!(child.role, Role::Serving(_) | Role::StoreControl(_))
            && let Some(listener) = self.listener_mut(&child.group)
        {
            sample = listener.readable();
            listener.reported = sample;
        }
        let end = End {
            status,
            report,
            readable: sample,
        };
        self.log_certs_exit(child, &end);
        if let Some(kept) = self.children.get_mut(child) {
            kept.state.phase = Phase::Exited(end.clone());
        }
        self.dec_active(child)?;
        self.front_ended(child);
        notices.push(ChildNotice::Exited(child.clone()));
        notices.push(ChildNotice::ClaimReleased(child.clone()));
        notices.push(ChildNotice::Event(Event::Ended(child.clone(), end)));
        self.check_retired(&child.group, notices);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn has_pending_starts(&self) -> bool {
        !self.pending.is_empty() || !self.start_queue.is_empty()
    }

    #[cfg(test)]
    pub(super) fn has_cgroup_root(&self) -> bool {
        self.cgroup_root.is_some()
    }

    #[cfg(test)]
    pub(super) fn is_child_live(&self, child: &Child) -> bool {
        self.children
            .get(child)
            .is_some_and(|kept| kept.process.is_some())
            || self.pending.contains_key(child)
            || self.queued_signals.contains_key(child)
    }
}

impl Drop for ChildSupervisor {
    fn drop(&mut self) {
        self.tokens.clear();
        self.start_queue.clear();
        self.queued_signals.clear();
        for (_, mut entry) in self.pending.drain() {
            entry.error_watch.take();
            entry.pidfd_watch.take();
            if let Some(spawn) = entry.spawn.take() {
                spawn.kill_and_reap();
            }
            if let Some(group) = entry.prepared.cgroup.take() {
                let _ = cleanup_cgroup(group);
            }
        }
        for (_, mut kept) in self.children.drain() {
            if let Some(mut process) = kept.process.take()
                && let Some(child) = process.child.take()
            {
                process.watch.take();
                if child.signal(libc::SIGKILL).is_ok() {
                    let _ = child.wait();
                }
            }
        }
    }
}
