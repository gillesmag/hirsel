//! The private, ordered stdio channel to the installed Hirsel supervisor.
use crate::launcher::cutovers::{Cut, Decision};
use crate::launcher::ready::{Readiness, ReadyEvent, Watch};
use crate::launcher::session::{
    Child, ChildState, End, Group, HostReply, MAX_FRAME, PlaceReady, Reader, Selection, Wire,
    Writer, malformed,
};
use crate::launcher::spawn::layout::Stdio;
use crate::launcher::{above_launch_slots, spawn, wait_pid, wait_pid_until};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long an ordinary exchange, the greeting included, waits for the
/// supervisor's answer. Stop and kill wait only until the drain deadline.
const ANSWER_BUDGET: Duration = Duration::from_secs(10);

pub(super) fn answer_deadline() -> Instant {
    Instant::now() + ANSWER_BUDGET
}

/// The supervisor did not answer an exchange by its deadline. It has been
/// killed and reaped, and the launcher's next turn fails with this error.
#[derive(Debug)]
pub(in crate::launcher) struct Unanswered;

impl std::fmt::Display for Unanswered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the launcher supervisor did not answer by its deadline")
    }
}

impl std::error::Error for Unanswered {}

fn unanswered() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, Unanswered)
}

fn is_unanswered(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.downcast_ref::<Unanswered>().is_some())
}

#[derive(Clone, Copy)]
pub(super) enum Signal {
    None,
    Term,
    Kill,
}
impl Signal {
    pub(super) fn requested(signal: i32) -> Self {
        match signal {
            libc::SIGKILL => Self::Kill,
            libc::SIGTERM => Self::Term,
            _ => unreachable!("launcher signal"),
        }
    }

    fn decode(tag: u32) -> io::Result<Self> {
        match tag {
            0 => Ok(Self::None),
            1 => Ok(Self::Term),
            2 => Ok(Self::Kill),
            _ => Err(malformed("supervision signal")),
        }
    }

    pub(super) fn number(self) -> Option<i32> {
        match self {
            Self::None => None,
            Self::Term => Some(libc::SIGTERM),
            Self::Kill => Some(libc::SIGKILL),
        }
    }
}

pub(super) enum Change<'a> {
    Reserved(&'a Child, Option<Selection>),
    Started(&'a Child),
    Ended(&'a Child, &'a End),
    Refused(&'a Child),
    Acknowledged(&'a Child),
    Answered(&'a Child, &'a HostReply),
}

impl Change<'_> {
    fn put(&self, w: &mut Writer) {
        let (tag, child) = match self {
            Self::Reserved(c, _) => (0, c),
            Self::Started(c) => (1, c),
            Self::Ended(c, _) => (2, c),
            Self::Refused(c) => (3, c),
            Self::Acknowledged(c) => (4, c),
            Self::Answered(c, _) => (5, c),
        };
        w.u32(tag);
        child.put(w);
        match self {
            Self::Reserved(_, selected) => w.option(selected, |w, v| v.put(w)),
            Self::Ended(_, end) => end.put(w),
            Self::Answered(_, answer) => answer.put(w),
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::launcher) enum Collection {
    Begin,
    Release(crate::launcher::session::Attempt),
    Query,
    End,
    Reset,
}

pub(in crate::launcher) enum CollectionDecision {
    Fenced(bool),
    Drop(Vec<crate::launcher::session::Attempt>, bool),
    DropAll,
}

pub(super) enum Input<'a> {
    Pending(Signal, bool),
    Signalled(Signal),
    ExitSeen,
    PipeClosed(bool),
    SpawnFailed,
    Hello,
    Record(Change<'a>),
    Inspect(&'a Child),
    Snapshot,
    Schedule(&'a Child, Signal),
    SignalQueued(&'a Child, Signal),
    NextStart,
    SelectFront(&'a Child, u64),
    SuspendFront(&'a Child),
    ClearFront(&'a Group),
    SelectedFront(&'a Group),
    Open(Open<'a>),
    Claim(&'a Child, Option<u64>),
    ReleaseClaim(&'a Child),
    Collection(Collection),
    Cut(Cut<'a>),
}

pub(super) enum Open<'a> {
    Expect(&'a Child, &'a super::super::store_open::ServingOpen),
    Ready(&'a Child, &'a PlaceReady),
    Invalidate(&'a Child),
    CatalogAccepted(&'a Child),
    Delivered(&'a Child),
    Reopen(&'a Child),
}

impl Open<'_> {
    fn put(&self, w: &mut Writer) {
        let (tag, child) = match self {
            Self::Expect(c, _) => (0, c),
            Self::Ready(c, _) => (1, c),
            Self::Invalidate(c) => (2, c),
            Self::CatalogAccepted(c) => (3, c),
            Self::Delivered(c) => (4, c),
            Self::Reopen(c) => (5, c),
        };
        w.u32(tag);
        child.put(w);
        match self {
            Self::Expect(_, expected) => {
                w.option(&expected.version, |w, v| w.u64(*v));
                w.option(&expected.store, |w, (hi, lo)| {
                    w.u64(*hi);
                    w.u64(*lo);
                });
                w.u64(expected.n_place);
                expected.archive.put(w);
            }
            Self::Ready(..) => unreachable!("ready frame travels separately"),
            _ => {}
        }
    }
}

pub(super) enum Effect {
    None,
    Signal(Signal),
    Promote,
    DrainUnconfirmed(Signal),
    RefuseSpawn,
    Inspected(Option<ChildState>),
    Inventory(Vec<ChildState>),
    Spawn(Child, Signal),
    ChangedFront(bool),
    Selected(Option<u64>),
    OpenChecked(Result<(), String>),
    AcceptStore(Option<u64>),
    Replay(Option<PlaceReady>),
    Claimed(bool),
    CollectionStep(CollectionDecision),
    CutStep(Decision),
}

pub(super) struct Control {
    /// Taken when the supervisor misses a deadline; its drop kills and reaps it.
    helper: Option<Helper>,
    sequence: u64,
    epoch: Instant,
    fault: Option<io::Error>,
}

fn program() -> io::Result<PathBuf> {
    #[cfg(test)]
    if let Some(directory) = std::env::var_os("HIRSEL_TEST_SUPERVISOR") {
        return Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(directory)
            .join("supervisor"));
    }
    crate::operator_cli::installed("supervisor").map_err(|why| io::Error::other(why.to_string()))
}

impl Control {
    pub(super) fn start(poll: &Readiness, cwd: &Path) -> io::Result<Self> {
        let (stream, peer) = UnixStream::pair()?;
        let cmd = crate::child_env::command(program()?, crate::child_env::Kind::Helper);
        let slots = vec![
            (above_launch_slots(peer.as_raw_fd())?, Stdio::Stdin),
            (above_launch_slots(peer.as_raw_fd())?, Stdio::Stdout),
            (above_launch_slots(libc::STDERR_FILENO)?, Stdio::Stderr),
        ];
        let process = spawn::start(&cmd, cwd, slots, None, false)?;
        drop(peer);
        let watch = poll.watch_exit(&process).inspect_err(|_| {
            let _ = process.signal(libc::SIGKILL);
            let _ = wait_pid(process.pid());
        })?;
        let mut control = Self {
            helper: Some(Helper {
                watch,
                process,
                stream,
            }),
            sequence: 0,
            epoch: Instant::now(),
            fault: None,
        };
        if !matches!(
            control.exchange(0, Input::Hello, answer_deadline())?,
            Effect::None
        ) {
            return Err(malformed("unexpected supervisor greeting"));
        }
        Ok(control)
    }

    pub(super) fn check(&mut self, events: &[ReadyEvent]) -> io::Result<()> {
        if let Some(error) = self.fault.take() {
            return Err(error);
        }
        if self
            .helper
            .as_ref()
            .is_some_and(|helper| helper.watch.fired(events))
        {
            return Err(io::Error::other("launcher supervisor ended"));
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, op: u64, input: Input<'_>) -> Option<Effect> {
        self.dispatch_until(op, input, answer_deadline())
    }

    pub(super) fn dispatch_until(
        &mut self,
        op: u64,
        input: Input<'_>,
        deadline: Instant,
    ) -> Option<Effect> {
        if self.fault.is_some() {
            return None;
        }
        match self.exchange(op, input, deadline) {
            Ok(effect) => Some(effect),
            Err(error) => {
                self.fault = Some(error);
                None
            }
        }
    }

    pub(super) fn record(&mut self, change: Change<'_>) {
        if self
            .dispatch(0, Input::Record(change))
            .is_some_and(|e| !matches!(e, Effect::None))
        {
            self.fault = Some(malformed("unexpected inventory change reply"));
        }
    }

    pub(super) fn inspect(&mut self, child: &Child) -> Option<Option<ChildState>> {
        match self.dispatch(0, Input::Inspect(child))? {
            Effect::Inspected(state) => Some(state),
            _ => {
                self.fault = Some(malformed("unexpected child inspection reply"));
                None
            }
        }
    }

    pub(super) fn inventory(&mut self) -> Option<Vec<ChildState>> {
        match self.dispatch(0, Input::Snapshot)? {
            Effect::Inventory(rows) => Some(rows),
            _ => {
                self.fault = Some(malformed("unexpected inventory reply"));
                None
            }
        }
    }

    pub(super) fn invalid(&mut self, reason: &'static str) {
        self.fault = Some(malformed(reason));
    }

    pub(super) fn selected(&mut self, group: &Group) -> Option<u64> {
        match self.dispatch(0, Input::SelectedFront(group))? {
            Effect::Selected(cut) => cut,
            _ => {
                self.invalid("unexpected front selection");
                None
            }
        }
    }

    pub(super) fn change_front(&mut self, input: Input<'_>) -> bool {
        match self.dispatch(0, input) {
            Some(Effect::ChangedFront(changed)) => changed,
            None => false,
            _ => {
                self.invalid("unexpected front decision");
                false
            }
        }
    }
    pub(super) fn opening(&mut self, action: Open<'_>) -> Option<Effect> {
        self.dispatch(0, Input::Open(action))
    }

    /// The supervisor's answer to `input`. One that has not arrived by
    /// `deadline` fails with [`Unanswered`] and ends the supervisor.
    pub(super) fn exchange(
        &mut self,
        op: u64,
        input: Input<'_>,
        deadline: Instant,
    ) -> io::Result<Effect> {
        let answer = self.ask(op, input, deadline);
        if let Err(error) = &answer
            && is_unanswered(error)
        {
            self.helper = None;
        }
        answer
    }

    fn ask(&mut self, op: u64, input: Input<'_>, deadline: Instant) -> io::Result<Effect> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("supervision sequence exhausted"))?;
        let mut w = Writer::default();
        w.u32(2);
        w.u64(self.sequence);
        w.u64(u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX));
        let proof = if let Input::Open(Open::Ready(child, ready)) = input {
            w.u32(1);
            w.u64(op);
            child.put(&mut w);
            Some(ready)
        } else {
            w.u32(0);
            Self::put_operation(&mut w, op, input);
            None
        };
        self.send_frame(&w.0, deadline)?;
        if let Some(ready) = proof {
            self.send_frame(&ready.encode(), deadline)?;
        }
        let body = self.read_frame(deadline)?;
        let mut r = Reader::new(&body);
        if r.u32()? != 2 || r.u64()? != self.sequence {
            return Err(malformed("supervision reply sequence"));
        }
        let effect = match r.u32()? {
            0 => Effect::None,
            1 => {
                let tag = r.u32()?;
                if r.u64()? != op {
                    return Err(malformed("supervision reply operation"));
                }
                match tag {
                    0 => Effect::Signal(Signal::decode(r.u32()?)?),
                    1 => Effect::Promote,
                    2 => Effect::DrainUnconfirmed(Signal::decode(r.u32()?)?),
                    3 => Effect::RefuseSpawn,
                    4 => Effect::Inspected(r.option(ChildState::get)?),
                    5 => Effect::Inventory(
                        (0..r.count(4)?)
                            .map(|_| ChildState::get(&mut r))
                            .collect::<io::Result<_>>()?,
                    ),
                    6 => Effect::Spawn(Child::get(&mut r)?, Signal::decode(r.u32()?)?),
                    7 => Effect::ChangedFront(r.bool()?),
                    8 => Effect::Selected(r.option(|r| r.u64())?),
                    9 => Effect::OpenChecked(match r.u32()? {
                        0 => Ok(()),
                        1 => Err(r.string()?),
                        _ => return Err(malformed("expected Store result")),
                    }),
                    10 => Effect::AcceptStore(r.option(|r| r.u64())?),
                    11 => Effect::Replay(if r.bool()? {
                        Some(PlaceReady::decode(&self.read_frame(deadline)?)?)
                    } else {
                        None
                    }),
                    12 => Effect::Claimed(r.bool()?),
                    13 => Effect::CollectionStep(match r.u32()? {
                        0 => CollectionDecision::Fenced(r.bool()?),
                        1 => CollectionDecision::Drop(
                            (0..r.count(16)?)
                                .map(|_| crate::launcher::session::Attempt::get(&mut r))
                                .collect::<io::Result<_>>()?,
                            r.bool()?,
                        ),
                        2 => CollectionDecision::DropAll,
                        _ => return Err(malformed("supervision collection decision")),
                    }),
                    14 => Effect::CutStep(Decision::read(&mut r)?),
                    _ => return Err(malformed("supervision effect")),
                }
            }
            _ => return Err(malformed("supervision effects")),
        };
        if !r.finished() {
            return Err(malformed("trailing supervision effect"));
        }
        Ok(effect)
    }
    fn stream(&mut self) -> io::Result<&mut UnixStream> {
        match &mut self.helper {
            Some(helper) => Ok(&mut helper.stream),
            None => Err(unanswered()),
        }
    }

    fn send_frame(&mut self, body: &[u8], deadline: Instant) -> io::Result<()> {
        if body.len() > MAX_FRAME {
            return Err(malformed("supervision request size"));
        }
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
        frame.extend_from_slice(body);
        let stream = self.stream()?;
        let mut sent = 0;
        while sent < frame.len() {
            stream.set_write_timeout(Some(left(deadline)?))?;
            match stream.write(&frame[sent..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => sent += n,
                Err(error) => return Err(timed_out(error)),
            }
        }
        Ok(())
    }

    fn read_frame(&mut self, deadline: Instant) -> io::Result<Vec<u8>> {
        let mut size = [0; 4];
        self.read_until(&mut size, deadline)?;
        let size = u32::from_le_bytes(size) as usize;
        if size == 0 || size > MAX_FRAME {
            return Err(malformed("supervision reply size"));
        }
        let mut body = vec![0; size];
        self.read_until(&mut body, deadline)?;
        Ok(body)
    }

    fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<()> {
        let stream = self.stream()?;
        let mut read = 0;
        while read < buf.len() {
            stream.set_read_timeout(Some(left(deadline)?))?;
            match stream.read(&mut buf[read..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => read += n,
                Err(error) => return Err(timed_out(error)),
            }
        }
        Ok(())
    }

    /// The supervisor's process id.
    #[cfg(test)]
    pub(super) fn pid(&self) -> Option<libc::pid_t> {
        self.helper.as_ref().map(|helper| helper.process.pid())
    }

    fn put_operation(w: &mut Writer, op: u64, input: Input<'_>) {
        let tag = match input {
            Input::Pending(..) => 0,
            Input::Signalled(_) => 1,
            Input::ExitSeen => 2,
            Input::PipeClosed(_) => 3,
            Input::SpawnFailed => 4,
            Input::Hello => 5,
            Input::Record(_) => 6,
            Input::Inspect(_) => 7,
            Input::Snapshot => 8,
            Input::Schedule(..) => 9,
            Input::SignalQueued(..) => 10,
            Input::NextStart => 11,
            Input::SelectFront(..) => 12,
            Input::SuspendFront(_) => 13,
            Input::ClearFront(_) => 14,
            Input::SelectedFront(_) => 15,
            Input::Open(_) => 16,
            Input::Claim(..) => 17,
            Input::ReleaseClaim(_) => 18,
            Input::Collection(_) => 19,
            Input::Cut(_) => 20,
        };
        w.u32(tag);
        if !matches!(input, Input::Hello) {
            w.u64(op);
        }
        match input {
            Input::Pending(signal, early) => {
                w.u32(signal as u32);
                w.bool(early);
            }
            Input::Signalled(signal) => w.u32(signal as u32),
            Input::PipeClosed(early) => w.bool(early),
            Input::Record(change) => change.put(w),
            Input::Open(action) => action.put(w),
            Input::Claim(child, old) => {
                child.put(w);
                w.option(&old, |w, v| w.u64(*v));
            }
            Input::ReleaseClaim(child) => child.put(w),
            Input::Cut(action) => action.put(w),
            Input::Collection(action) => match action {
                Collection::Begin => w.u32(0),
                Collection::Release(attempt) => {
                    w.u32(1);
                    attempt.put(w);
                }
                Collection::Query => w.u32(2),
                Collection::End => w.u32(3),
                Collection::Reset => w.u32(4),
            },
            Input::Inspect(child) | Input::SuspendFront(child) => child.put(w),
            Input::SelectFront(child, cut) => {
                child.put(w);
                w.u64(cut);
            }
            Input::ClearFront(group) | Input::SelectedFront(group) => group.put(w),
            Input::Schedule(child, sig) | Input::SignalQueued(child, sig) => {
                child.put(w);
                w.u32(sig as u32);
            }
            _ => {}
        }
    }
}

/// The time left before `deadline`, or [`Unanswered`] once it has passed.
fn left(deadline: Instant) -> io::Result<Duration> {
    Some(deadline.saturating_duration_since(Instant::now()))
        .filter(|left| !left.is_zero())
        .ok_or_else(unanswered)
}

fn timed_out(error: io::Error) -> io::Error {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => unanswered(),
        _ => error,
    }
}

/// The running supervisor and its private channel.
struct Helper {
    watch: Watch,
    process: spawn::Spawned,
    stream: UnixStream,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        let _ = self.process.signal(libc::SIGKILL);
        let _ = wait_pid_until(
            self.process.pid(),
            crate::launcher::cgroup::drain_deadline(),
        );
    }
}

impl super::ChildSupervisor {
    pub(in crate::launcher) fn cut(&mut self, action: Cut<'_>) -> Option<Decision> {
        match self.control.dispatch(0, Input::Cut(action))? {
            Effect::CutStep(result) => Some(result),
            _ => {
                self.invalid_cut();
                None
            }
        }
    }

    pub(in crate::launcher) fn invalid_cut(&mut self) {
        self.control.invalid("unexpected cutover decision");
    }
}
