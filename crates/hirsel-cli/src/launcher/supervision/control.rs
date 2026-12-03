//! The private, ordered stdio channel to the installed Hirsel supervisor.
use crate::launcher::ready::{Readiness, ReadyEvent, Watch};
use crate::launcher::session::{
    Child, ChildState, End, HostReply, MAX_FRAME, Reader, Selection, Wire, Writer, malformed,
};
use crate::launcher::spawn::layout::Stdio;
use crate::launcher::{above_launch_slots, spawn, wait_pid};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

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
    StoreAccepted(&'a Child, bool),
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
            Self::StoreAccepted(c, _) => (5, c),
            Self::Answered(c, _) => (6, c),
        };
        w.u32(tag);
        child.put(w);
        match self {
            Self::Reserved(_, selected) => w.option(selected, |w, v| v.put(w)),
            Self::Ended(_, end) => end.put(w),
            Self::StoreAccepted(_, accepted) => w.bool(*accepted),
            Self::Answered(_, answer) => answer.put(w),
            _ => {}
        }
    }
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
}

pub(super) struct Control {
    watch: Watch,
    process: spawn::Spawned,
    stream: UnixStream,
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
        let mut cmd = Command::new(program()?);
        for (key, _) in std::env::vars_os() {
            cmd.env_remove(key);
        }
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
            watch,
            process,
            stream,
            sequence: 0,
            epoch: Instant::now(),
            fault: None,
        };
        if !matches!(control.exchange(0, Input::Hello)?, Effect::None) {
            return Err(malformed("unexpected supervisor greeting"));
        }
        Ok(control)
    }

    pub(super) fn check(&mut self, events: &[ReadyEvent]) -> io::Result<()> {
        if let Some(error) = self.fault.take() {
            return Err(error);
        }
        if self.watch.fired(events) {
            return Err(io::Error::other("launcher supervisor ended"));
        }
        Ok(())
    }

    pub(super) fn dispatch(&mut self, op: u64, input: Input<'_>) -> Option<Effect> {
        if self.fault.is_some() {
            return None;
        }
        match self.exchange(op, input) {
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

    pub(super) fn exchange(&mut self, op: u64, input: Input<'_>) -> io::Result<Effect> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or_else(|| io::Error::other("supervision sequence exhausted"))?;
        let mut w = Writer::default();
        w.u32(1);
        w.u64(self.sequence);
        w.u64(u64::try_from(self.epoch.elapsed().as_nanos()).unwrap_or(u64::MAX));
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
            Input::Record(change) => change.put(&mut w),
            Input::Inspect(child) => child.put(&mut w),
            Input::Schedule(child, sig) | Input::SignalQueued(child, sig) => {
                child.put(&mut w);
                w.u32(sig as u32);
            }
            _ => {}
        }
        if w.0.len() > MAX_FRAME {
            return Err(malformed("supervision request size"));
        }
        self.stream.write_all(&(w.0.len() as u32).to_le_bytes())?;
        self.stream.write_all(&w.0)?;
        let mut size = [0; 4];
        self.stream.read_exact(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        if size > MAX_FRAME {
            return Err(malformed("supervision reply size"));
        }
        let mut body = vec![0; size];
        self.stream.read_exact(&mut body)?;
        let mut r = Reader::new(&body);
        if r.u32()? != 1 || r.u64()? != self.sequence {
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
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        let _ = self.process.signal(libc::SIGKILL);
        let _ = wait_pid(self.process.pid());
    }
}
