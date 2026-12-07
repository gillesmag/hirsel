//! The Fleet host journal helper (`libexec/hirsel/fleet_janitor`): one helper per host
//! incarnation, started on `Request::StartJournal`, given a private catalog stream over
//! `STATE/fleet-journal.sock`, bucket seat rights, and an `IngressStart` channel over which
//! the launcher transfers connected per-Place journal slot triples (data, control, object link).
use super::ready::{NONE, READ, Readiness, ReadyEvent, WRITE, Watch};
use super::seat::{Credentials, bucket_rights};
use super::secret_rights::SecretDelivery;
use super::session::{Child, End, Event, Launch, Refusal, Seat, Status};
use super::supervision::{ChildProgram, StartCheck};
use super::{above_launch_slots, spawn, wait_pid};
use crate::launch_settings::{self as settings, Assignments};
use crate::launcher::spawn::layout::Journal as JournalSlot;
use hirsel_config_schema::host_v1::JournalSettings;
use hirsel_core_net::ingress::{
    FLEET_UDP_ENV, INGRESS_ENV, IngressStart, JOURNAL_ENV, TELEMETRY_ENV, journal_designation,
};
use hirsel_core_net::secret_rights::SECRET_RIGHTS_ENV;
use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;

pub(super) const SOCKET: &str = "fleet-journal.sock";

#[derive(Clone, Debug)]
pub(super) struct Config {
    plan: String,
    op_ms: u64,
    lanes: (u64, u64),
    janitor_share: u64,
}

impl Config {
    pub(super) fn local(max_places: u64) -> io::Result<Self> {
        let root = crate::fleet_dev::JOURNAL_PREFIX.trim_end_matches('/');
        // This is node 1's only stream in its private bucket. Identity and prefix do not
        // change across host incarnations; the journal arbitrates their ownership.
        // The Store stream register fits 10,698 slots, one of which is the janitor.
        let slots = max_places
            .checked_add(1)
            .filter(|slots| *slots <= 10_698)
            .ok_or_else(|| {
                io::Error::other("host.max_places exceeds the local journal slot limit")
            })?;
        let plan = format!(
            "store.StreamPlan(sid: HostStreamId(hi: 1, lo: 1), prefix: \"{root}\", \
             batching: Batching(max_wait_ms: Some(0), max_batch_bytes: Some(16781392)), \
             stream: StreamSettings(max_slots: Some({slots}), max_pins: Some({slots}), \
             hold_ms: Some(20000), idle_poll_ms: Some(250), index_every: Some(10000), \
             pin_ttl_s: Some(0), slot_bytes: Some(131072), max_parked: Some({max_places})), \
             pool: StreamPool(lanes: Some(2), reserve: Some(1)))"
        );
        Ok(Self {
            plan,
            op_ms: 5000,
            lanes: (1, 1048576),
            janitor_share: 2147483648,
        })
    }

    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self {
            plan: "plan".into(),
            op_ms: 5000,
            lanes: (1, 1048576),
            janitor_share: 1048576,
        }
    }

    pub(super) fn resolve(
        settings: &mut Assignments,
        file: Option<JournalSettings>,
        production: bool,
    ) -> Result<Option<Self>, Box<dyn std::error::Error>> {
        let (file_plan, file_op_ms, file_lanes, file_share) = match file {
            Some(j) => (j.plan, j.op_ms, j.lanes, j.janitor_share),
            None => (None, None, None, None),
        };
        let plan = settings::merge(
            settings::JOURNAL,
            settings.take(settings::JOURNAL),
            file_plan,
        )?;
        let op_ms = settings::merge(
            settings::JOURNAL_OP_MS,
            parse_positive(
                settings::JOURNAL_OP_MS,
                settings.take(settings::JOURNAL_OP_MS),
            )?,
            file_op_ms,
        )?;
        let lanes = settings::merge(
            settings::JOURNAL_LANES,
            settings.take(settings::JOURNAL_LANES),
            file_lanes,
        )?;
        let janitor_share = settings::merge(
            settings::JOURNAL_JANITOR_SHARE,
            parse_positive(
                settings::JOURNAL_JANITOR_SHARE,
                settings.take(settings::JOURNAL_JANITOR_SHARE),
            )?,
            file_share,
        )?;
        let Some(plan) = plan else {
            if op_ms.is_some() || lanes.is_some() || janitor_share.is_some() {
                return Err("host.journal.* requires host.journal".into());
            }
            return Ok(None);
        };
        if !production {
            return Err("host.journal requires --operator-listen or LISTEN_FDS".into());
        }
        let op_ms = op_ms.ok_or("host.journal requires host.journal.op_ms")?;
        if op_ms == 0 {
            return Err(format!("{}: must be positive", settings::JOURNAL_OP_MS).into());
        }
        let lanes = parse_lanes(&lanes.ok_or("host.journal requires host.journal.lanes")?)?;
        let janitor_share =
            janitor_share.ok_or("host.journal requires host.journal.janitor_share")?;
        if janitor_share == 0 {
            return Err(format!("{}: must be positive", settings::JOURNAL_JANITOR_SHARE).into());
        }
        Ok(Some(Self {
            plan,
            op_ms,
            lanes,
            janitor_share,
        }))
    }
}

fn parse_positive(
    key: &str,
    value: Option<String>,
) -> Result<Option<u64>, Box<dyn std::error::Error>> {
    let Some(text) = value else {
        return Ok(None);
    };
    let n: u64 = text
        .trim()
        .parse()
        .map_err(|_| format!("{key}: expects a positive integer"))?;
    if n == 0 {
        return Err(format!("{key}: must be positive").into());
    }
    Ok(Some(n))
}

fn parse_lanes(text: &str) -> Result<(u64, u64), Box<dyn std::error::Error>> {
    let (count, bytes) = text
        .split_once(',')
        .ok_or("host.journal.lanes expects COUNT,BYTES")?;
    let count: u64 = count
        .trim()
        .parse()
        .map_err(|_| "host.journal.lanes expects COUNT,BYTES")?;
    let bytes: u64 = bytes
        .trim()
        .parse()
        .map_err(|_| "host.journal.lanes expects COUNT,BYTES")?;
    if count == 0 || bytes == 0 {
        return Err("host.journal.lanes values must be positive".into());
    }
    Ok((count, bytes))
}

struct Running {
    incarnation: u64,
    seat: Seat,
    process: spawn::Spawned,
    exit: Watch,
    start: IngressStart,
    rights: Watch,
    confirmed: bool,
    secret_delivery: Option<SecretDelivery>,
}

struct WaitingOffer {
    child: Child,
    launch: Launch,
    program: ChildProgram,
    pending_signal: Option<i32>,
}

/// The Place ends of one journal slot right, in transfer order: data, control, object link.
pub(super) struct SlotStreams {
    pub(super) data: UnixStream,
    pub(super) control: UnixStream,
    pub(super) object: UnixStream,
}

struct InFlightOffer {
    child: Child,
    launch: Launch,
    program: ChildProgram,
    streams: SlotStreams,
    pending_signal: Option<i32>,
}

pub(super) struct GrantedSlot {
    pub(super) launch: Launch,
    pub(super) program: ChildProgram,
    pub(super) streams: SlotStreams,
    pub(super) pending_signal: Option<i32>,
}

pub(super) enum DecisionOutcome {
    Granted(GrantedSlot),
    Refused(Child, String),
    Missing,
}

pub(super) struct Journal {
    program: Option<(PathBuf, Config)>,
    cwd: PathBuf,
    running: Option<Running>,
    next_session: u64,
    next_transfer: u64,
    waiting: VecDeque<WaitingOffer>,
    in_flight: BTreeMap<u64, InFlightOffer>,
    failures: super::seat::BucketLog,
}

/// The janitor `program`'s command: a helper's environment, its journal designation and
/// its services.
pub(super) fn command(program: &std::path::Path) -> io::Result<Command> {
    let mut command = crate::child_env::command(program, crate::child_env::Kind::Helper);
    // SAFETY: getpid has no failure.
    let parent = unsafe { libc::getpid() };
    command.env(JOURNAL_ENV, journal_designation(parent));
    hirsel_launch::services(program)?.designate(&mut command)?;
    Ok(command)
}

impl Journal {
    pub(super) fn new(program: Option<(PathBuf, Config)>, cwd: PathBuf) -> Self {
        Self {
            program,
            cwd,
            running: None,
            next_session: 1,
            next_transfer: 1,
            waiting: VecDeque::new(),
            in_flight: BTreeMap::new(),
            failures: super::seat::BucketLog::new("hirsel launcher: journal slots"),
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.program.is_some()
    }

    pub(super) fn is_pending(&self, child: &Child) -> bool {
        self.waiting.iter().any(|offer| &offer.child == child)
            || self.in_flight.values().any(|offer| &offer.child == child)
    }

    pub(super) fn signal(&mut self, child: &Child, signal: i32) -> bool {
        if let Some(offer) = self.waiting.iter_mut().find(|o| &o.child == child) {
            if signal == libc::SIGKILL || offer.pending_signal.is_none() {
                offer.pending_signal = Some(signal);
            }
            return true;
        }
        if let Some(offer) = self.in_flight.values_mut().find(|o| &o.child == child) {
            if signal == libc::SIGKILL || offer.pending_signal.is_none() {
                offer.pending_signal = Some(signal);
            }
            return true;
        }
        false
    }

    /// The asset generation each offer still waiting on its journal decision will start
    /// with. No supervisor map holds such a start until its slot is granted, so a collection
    /// keeps these too: a start whose generation went cannot open its tree.
    pub(super) fn offered_generations(&self) -> impl Iterator<Item = [u8; 32]> + '_ {
        let waiting = self.waiting.iter().map(|offer| &offer.launch);
        let in_flight = self.in_flight.values().map(|offer| &offer.launch);
        waiting
            .chain(in_flight)
            .filter_map(|launch| launch.assets.as_deref()?.try_into().ok())
    }

    /// Queue `launch` as an offer waiting on its journal decision, without a helper: a law
    /// holds a start there to collect around it.
    #[cfg(test)]
    pub(super) fn queue_for_law(&mut self, launch: Launch, program: ChildProgram) {
        self.waiting.push_back(WaitingOffer {
            child: launch.child(),
            launch,
            program,
            pending_signal: None,
        });
    }

    /// Clear pending offers and end any old helper when a new platform host session starts.
    pub(super) fn on_hello(&mut self) -> Vec<Child> {
        let mut released = Vec::new();
        for offer in self.waiting.drain(..) {
            released.push(offer.child);
        }
        for (_, offer) in std::mem::take(&mut self.in_flight) {
            released.push(offer.child);
        }
        self.end();
        released
    }

    /// Start the journal helper for `incarnation` if not already running for it.
    pub(super) fn start(
        &mut self,
        poll: &Readiness,
        incarnation: u64,
        seat: Seat,
        bucket: Option<&Credentials>,
    ) -> (Vec<Event>, Vec<Child>) {
        if self
            .running
            .as_ref()
            .is_some_and(|r| r.incarnation == incarnation)
        {
            return (Vec::new(), Vec::new());
        }
        let (mut events, released) = self.fail_pending("journal helper restarted");
        self.end();
        let session = self.next_session;
        self.next_session += 1;
        match self.spawn(poll, incarnation, session, &seat, bucket) {
            Ok(running) => {
                self.running = Some(running);
                events.push(Event::JournalConnected(session));
            }
            Err(error) => {
                eprintln!("hirsel launcher: cannot start fleet_janitor: {error}");
                events.push(Event::JournalEnded(
                    incarnation,
                    End {
                        status: Status::Code(127),
                        report: None,
                        readable: false,
                        oom_kills: None,
                    },
                ));
            }
        }
        (events, released)
    }

    /// Restart a running journal helper after a bucket credential rotation so it reloads the
    /// rotated credential and runs the purge probe again before advertising its stream plan.
    /// Does nothing when no helper is running (a first-time install starts via `StartJournal`).
    pub(super) fn restart(
        &mut self,
        poll: &Readiness,
        bucket: Option<&Credentials>,
    ) -> (Vec<Event>, Vec<Child>) {
        let Some(running) = self.running.as_ref() else {
            return (Vec::new(), Vec::new());
        };
        let incarnation = running.incarnation;
        let seat = running.seat.clone();
        let (mut events, released) =
            self.fail_pending("journal helper restarted for rotated bucket credential");
        self.end();
        let session = self.next_session;
        self.next_session += 1;
        match self.spawn(poll, incarnation, session, &seat, bucket) {
            Ok(running) => {
                self.running = Some(running);
                events.push(Event::JournalConnected(session));
            }
            Err(error) => {
                eprintln!("hirsel launcher: cannot restart fleet_janitor: {error}");
                events.push(Event::JournalEnded(
                    incarnation,
                    End {
                        status: Status::Code(127),
                        report: None,
                        readable: false,
                        oom_kills: None,
                    },
                ));
            }
        }
        (events, released)
    }

    fn spawn(
        &self,
        poll: &Readiness,
        incarnation: u64,
        session: u64,
        seat: &Seat,
        bucket: Option<&Credentials>,
    ) -> io::Result<Running> {
        let (program, config) = self
            .program
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no installed fleet_janitor"))?;
        let mut catalog = UnixStream::connect(self.cwd.join(SOCKET))?;
        catalog.write_all(&session.to_le_bytes())?;
        let (mut start, rights) = IngressStart::pair()?;
        let mut command = command(program)?;
        command.args([
            config.plan.clone(),
            config.op_ms.to_string(),
            config.lanes.0.to_string(),
            config.lanes.1.to_string(),
            config.janitor_share.to_string(),
        ]);
        let mut resolver = hirsel_launch::resolver::Ceiling::default();
        let seat_rights = bucket_rights(seat, bucket, &mut resolver, &self.cwd)?;
        let null = File::options().read(true).open("/dev/null")?;
        let mut slots = vec![
            (above_launch_slots(null.as_raw_fd())?, JournalSlot::Stdin),
            (
                above_launch_slots(libc::STDOUT_FILENO)?,
                JournalSlot::Stdout,
            ),
            (
                above_launch_slots(libc::STDERR_FILENO)?,
                JournalSlot::Stderr,
            ),
            (above_launch_slots(rights.as_raw_fd())?, JournalSlot::Rights),
            (
                above_launch_slots(catalog.as_raw_fd())?,
                JournalSlot::Control,
            ),
        ];
        if resolver.needed() {
            let channel = resolver.start(&mut command, None)?;
            slots.push((
                above_launch_slots(channel.as_raw_fd())?,
                JournalSlot::Resolver,
            ));
        }
        let mut secret_delivery = SecretDelivery::prepare(
            poll,
            &mut command,
            &mut slots,
            JournalSlot::Secrets,
            &seat_rights,
        )?;
        let process = spawn::start(&command, &self.cwd, slots, None, false)?;
        drop((rights, catalog));
        let prepared = (|| {
            start.challenge(process.pid() as u32)?;
            secret_delivery.watch.set(WRITE)?;
            let exit = poll.watch_exit(&process)?;
            let rights_watch = poll.watch(start.as_raw_fd(), READ)?;
            Ok::<_, io::Error>((exit, rights_watch))
        })();
        match prepared {
            Ok((exit, rights_watch)) => Ok(Running {
                incarnation,
                seat: seat.clone(),
                process,
                exit,
                start,
                rights: rights_watch,
                confirmed: false,
                secret_delivery: Some(secret_delivery),
            }),
            Err(error) => {
                let _ = process.signal(libc::SIGKILL);
                let _ = wait_pid(process.pid());
                Err(error)
            }
        }
    }

    /// Queue a seated serving launch for journal slot admission. Returns `Ok(events)` if queued
    /// or offered, or `Err(reason)` if no journal helper is running.
    pub(super) fn offer(
        &mut self,
        launch: Launch,
        program: ChildProgram,
    ) -> Result<Vec<Event>, String> {
        if self.running.is_none() {
            return Err("journal helper is not running".into());
        }
        let child = launch.child();
        self.waiting.push_back(WaitingOffer {
            child,
            launch,
            program,
            pending_signal: None,
        });
        Ok(self.flush_waiting())
    }

    fn flush_waiting(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        let Some(running) = self.running.as_ref().filter(|r| r.confirmed) else {
            return events;
        };
        while let Some(offer) = self.waiting.pop_front() {
            let triple = (|| {
                let (place_data, helper_data) = UnixStream::pair()?;
                let (place_ctrl, helper_ctrl) = UnixStream::pair()?;
                let (place_obj, helper_obj) = UnixStream::pair()?;
                place_data.set_nonblocking(true)?;
                place_ctrl.set_nonblocking(true)?;
                place_obj.set_nonblocking(true)?;
                let transfer = self.next_transfer;
                self.next_transfer += 1;
                running.start.transfer(
                    transfer,
                    &[helper_data.as_fd(), helper_ctrl.as_fd(), helper_obj.as_fd()],
                )?;
                Ok::<_, io::Error>((
                    transfer,
                    SlotStreams {
                        data: place_data,
                        control: place_ctrl,
                        object: place_obj,
                    },
                ))
            })();
            match triple {
                Ok((transfer, streams)) => {
                    let child = offer.child.clone();
                    self.in_flight.insert(
                        transfer,
                        InFlightOffer {
                            child: offer.child,
                            launch: offer.launch,
                            program: offer.program,
                            streams,
                            pending_signal: offer.pending_signal,
                        },
                    );
                    events.push(Event::JournalOffered(transfer, child));
                }
                Err(error) => {
                    // Put it back if the socket temporarily blocked; otherwise fail on helper exit.
                    if error.kind() == io::ErrorKind::WouldBlock {
                        self.waiting.push_front(offer);
                    } else {
                        self.waiting.push_front(offer);
                    }
                    break;
                }
            }
        }
        events
    }

    pub(super) fn decide(
        &mut self,
        transfer: u64,
        child: &Child,
        reason: Option<String>,
    ) -> DecisionOutcome {
        let Some(offer) = self.in_flight.remove(&transfer) else {
            return DecisionOutcome::Missing;
        };
        if &offer.child != child {
            return DecisionOutcome::Refused(offer.child, "journal decision child mismatch".into());
        }
        if let Some(why) = reason {
            let place = offer.launch.place.map(|(place, _)| place);
            self.failures.failed(&why, place);
            return DecisionOutcome::Refused(offer.child, why);
        }
        if offer.pending_signal == Some(libc::SIGKILL) {
            return DecisionOutcome::Refused(offer.child, "child killed before start".into());
        }
        DecisionOutcome::Granted(GrantedSlot {
            launch: offer.launch,
            program: offer.program,
            streams: offer.streams,
            pending_signal: offer.pending_signal,
        })
    }

    pub(super) fn turn(&mut self, events: &[ReadyEvent]) -> io::Result<(Vec<Event>, Vec<Child>)> {
        self.failures.flush();
        let mut out_events = Vec::new();
        let mut lost = false;
        let mut confirmed_now = false;
        if let Some(running) = &mut self.running {
            if let Some(delivery) = running.secret_delivery.as_mut()
                && delivery.watch.fired(events)
            {
                match delivery.send() {
                    Ok(false) => {}
                    Ok(true) => running.secret_delivery = None,
                    Err(error) => {
                        eprintln!(
                            "hirsel launcher: cannot deliver fleet_janitor secret rights: {error}"
                        );
                        running.secret_delivery = None;
                        lost = true;
                    }
                }
            }
            if !running.confirmed && running.rights.fired(events) {
                match running.start.confirm() {
                    Ok(()) => {
                        running.confirmed = true;
                        running.rights.set(NONE)?;
                        confirmed_now = true;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => lost = true,
                }
            }
            lost |= running.exit.fired(events);
        }
        if lost {
            let Running {
                incarnation,
                process,
                exit,
                rights,
                secret_delivery,
                ..
            } = self.running.take().expect("checked above");
            drop((exit, rights, secret_delivery));
            let _ = process.signal(libc::SIGKILL);
            let status = match wait_pid(process.pid()) {
                Ok(status) => match (
                    status.code(),
                    std::os::unix::process::ExitStatusExt::signal(&status),
                ) {
                    (Some(code), _) => Status::Code(code),
                    (None, Some(signal)) => Status::Signal(signal),
                    (None, None) => Status::Code(-1),
                },
                Err(_) => Status::Code(-1),
            };
            let (failed_events, released) = self.fail_pending("journal helper ended");
            out_events.extend(failed_events);
            out_events.push(Event::JournalEnded(
                incarnation,
                End {
                    status,
                    report: None,
                    readable: false,
                    oom_kills: None,
                },
            ));
            return Ok((out_events, released));
        }
        if confirmed_now {
            out_events.extend(self.flush_waiting());
        }
        Ok((out_events, Vec::new()))
    }

    fn fail_pending(&mut self, why: &str) -> (Vec<Event>, Vec<Child>) {
        let mut events = Vec::new();
        let mut released = Vec::new();
        for offer in self.waiting.drain(..) {
            released.push(offer.child.clone());
            events.push(Event::Refused(offer.child, Refusal::Spawn(why.into())));
        }
        for (_, offer) in std::mem::take(&mut self.in_flight) {
            released.push(offer.child.clone());
            events.push(Event::Refused(offer.child, Refusal::Spawn(why.into())));
        }
        (events, released)
    }

    fn end(&mut self) {
        if let Some(running) = self.running.take() {
            drop((running.exit, running.rights, running.secret_delivery));
            let _ = running.process.signal(libc::SIGKILL);
            let _ = wait_pid(running.process.pid());
        }
    }
}

impl Drop for Journal {
    fn drop(&mut self) {
        self.end();
    }
}

impl<I: super::Images> super::Launcher<I> {
    /// Run the Fleet host journal helper at `program` when the host asks for it.
    pub(super) fn supervise_journal(&mut self, program: PathBuf, config: Config, cwd: PathBuf) {
        self.journal = Journal::new(Some((program, config)), cwd);
    }

    pub(super) fn signal_child(&mut self, child: &Child, sig: i32) {
        if !self.journal.signal(child, sig) {
            self.supervisor.signal(child, sig);
        }
    }

    pub(super) fn start(&mut self, launch: Launch) {
        let child = launch.child();
        if self.journal.is_pending(&child) {
            return;
        }
        let program = match self
            .supervisor
            .check_start(&launch, &mut self.objects.images)
        {
            StartCheck::Existing(phase, install_reply) => {
                self.emit(Event::Launched(child.clone(), phase));
                if let Some(reply) = install_reply {
                    self.emit(Event::Placed(child, reply));
                }
                return;
            }
            StartCheck::Pending => return,
            StartCheck::Refused(why) => return self.emit(Event::Refused(child, why)),
            StartCheck::Ready(program) => program,
        };
        if let Some((launch, program)) = self.offer_journal(launch, program) {
            let mut notices = Vec::new();
            self.supervisor
                .start_reserved(&self.poll, launch, program, None, None, &mut notices);
            self.apply_notices(notices);
        }
    }

    fn offer_journal(
        &mut self,
        launch: Launch,
        program: ChildProgram,
    ) -> Option<(Launch, ChildProgram)> {
        if !self.journal.enabled()
            || launch.recording.is_some()
            || !matches!(
                &launch.mode,
                super::session::Mode::Serving(..)
                    | super::session::Mode::StoreControl(..)
                    | super::session::Mode::Install(..)
            )
            || launch.seat.is_none()
        {
            return Some((launch, program));
        }
        let child = launch.child();
        match self.journal.offer(launch, program) {
            Ok(events) => self.session.extend(events),
            Err(why) => {
                self.supervisor.release_claim(&child);
                self.emit(Event::Refused(child, Refusal::Spawn(why)));
            }
        }
        None
    }

    pub(super) fn hello_journal(&mut self) {
        for child in self.journal.on_hello() {
            self.supervisor.release_claim(&child);
        }
    }

    pub(super) fn start_journal(
        &mut self,
        incarnation: u64,
        endpoint: String,
        region: String,
        bucket: String,
        prefix: String,
    ) {
        let seat = Seat {
            endpoint,
            region,
            bucket,
            prefix,
        };
        let (events, released) = self.journal.start(
            &self.poll,
            incarnation,
            seat,
            self.supervisor.bucket.as_ref(),
        );
        for child in released {
            self.supervisor.release_claim(&child);
        }
        self.session.extend(events);
    }

    pub(super) fn restart_journal(&mut self) {
        let (events, released) = self
            .journal
            .restart(&self.poll, self.supervisor.bucket.as_ref());
        for child in released {
            self.supervisor.release_claim(&child);
        }
        self.session.extend(events);
    }

    pub(super) fn journal_decision(&mut self, transfer: u64, child: Child, reason: Option<String>) {
        match self.journal.decide(transfer, &child, reason) {
            DecisionOutcome::Granted(slot) => {
                let mut notices = Vec::new();
                self.supervisor.start_reserved(
                    &self.poll,
                    slot.launch,
                    slot.program,
                    Some(slot.streams),
                    slot.pending_signal,
                    &mut notices,
                );
                self.apply_notices(notices);
            }
            DecisionOutcome::Refused(child, why) => {
                self.supervisor.release_claim(&child);
                self.emit(Event::Refused(child, Refusal::Spawn(why)));
            }
            DecisionOutcome::Missing => {}
        }
    }

    pub(super) fn turn_journal(&mut self, events: &[ReadyEvent]) -> io::Result<()> {
        let (journal_events, journal_released) = self.journal.turn(events)?;
        for child in journal_released {
            self.supervisor.release_claim(&child);
        }
        self.session.extend(journal_events);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    #[test]
    fn restart_when_idle_is_a_noop_and_restarts_running_helper() {
        let dir = tempfile::tempdir().unwrap();
        let poll = Readiness::new().unwrap();
        let helper = dir.path().join("janitor");
        std::fs::write(&helper, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _sock = UnixListener::bind(dir.path().join(SOCKET)).unwrap();

        let config = Config {
            plan: String::new(),
            op_ms: 5000,
            lanes: (1, 1048576),
            janitor_share: 1048576,
        };
        let mut journal = Journal::new(Some((helper.clone(), config)), dir.path().to_path_buf());
        let (events, released) = journal.restart(&poll, None);
        assert!(events.is_empty() && released.is_empty());

        // Attach a running helper process and verify restart ends it, advances the session,
        // and attempts a fresh spawn for the same incarnation and seat.
        let (start, _rights) = IngressStart::pair().unwrap();
        let mut cmd = Command::new(&helper);
        let null = File::options().read(true).open("/dev/null").unwrap();
        let slots = vec![
            (
                above_launch_slots(null.as_raw_fd()).unwrap(),
                JournalSlot::Stdin,
            ),
            (
                above_launch_slots(null.as_raw_fd()).unwrap(),
                JournalSlot::Stdout,
            ),
            (
                above_launch_slots(null.as_raw_fd()).unwrap(),
                JournalSlot::Stderr,
            ),
        ];
        let process = spawn::start(&cmd, dir.path(), slots, None, false).unwrap();
        let exit = poll.watch_exit(&process).unwrap();
        let rights = poll.watch(start.as_raw_fd(), READ).unwrap();
        journal.running = Some(Running {
            incarnation: 9,
            seat: Seat {
                endpoint: "https://s3.test".into(),
                region: "us-east-1".into(),
                bucket: "bucket".into(),
                prefix: "fleet/".into(),
            },
            process,
            exit,
            start,
            rights,
            confirmed: true,
            secret_delivery: None,
        });
        let session_before = journal.next_session;
        let (events, released) = journal.restart(&poll, None);
        assert!(released.is_empty());
        assert_eq!(journal.next_session, session_before + 1);
        assert!(journal.running.is_none());
        assert!(matches!(
            events.as_slice(),
            [Event::JournalEnded(
                9,
                End {
                    status: Status::Code(127),
                    ..
                }
            )]
        ));
        let _ = &mut cmd;
    }
}
