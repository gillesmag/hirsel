//! The embedder's side of the helper: spawn requests, and a reader thread
//! that routes the helper's replies and child exits to their waiters.
use super::spawn::{self, Started};
use super::wire::{self, Fields, Frame, Inbox};
use crate::host::exec::{Signal, SpawnError, SpawnInput, Termination};
use hirsel_rt_kernel::run_stop::Execution;
use hirsel_rt_kernel::run_stop::Stop;
use hirsel_rt_kernel::tasks::Outside;
use std::collections::{HashMap, VecDeque};
use std::ffi::CStr;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

type Pipes = [Option<OwnedFd>; 3];

enum Reply {
    Spawned(Pipes),
    Failed(io::Error),
}

#[derive(Default)]
struct Entry {
    ended: Option<Result<Termination, i32>>,
    released: Arc<AtomicBool>,
    signal_reply: Option<i32>,
    waiter: Option<(Outside, u64)>,
}

#[derive(Default)]
struct State {
    next: u64,
    procs: HashMap<u64, Entry>,
    outbound: VecDeque<Outbound>,
    spawning: Option<(u64, [bool; 3])>,
    reply: Option<Reply>,
    lost: bool,
}

enum Outbound {
    Spawn(Frame, OwnedFd),
    Signal(u64, Signal),
}

struct Shared {
    socket: OwnedFd,
    state: Mutex<State>,
    replied: Condvar,
}

impl Shared {
    fn spawn_reply(&self, id: u64, reply: Reply) -> io::Result<()> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((pending, expected)) = state.spawning else {
            return Err(io::Error::from_raw_os_error(libc::EPROTO));
        };
        if pending != id
            || state.reply.is_some()
            || matches!(&reply, Reply::Spawned(fds) if fds.each_ref().map(Option::is_some) != expected)
        {
            return Err(io::Error::from_raw_os_error(libc::EPROTO));
        }
        state.reply = Some(reply);
        Ok(())
    }
}

/// A running helper. Drop closes the socket, which the helper answers by
/// releasing every child it holds and ending; Drop then reaps it.
pub(crate) struct Helper {
    shared: Arc<Shared>,
    spawn_slot: Mutex<()>,
    closing: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
    started: Option<Started>,
}

impl Helper {
    /// Start the helper at `image` and wait up to `timeout` for its startup
    /// verdict: its Supervisor's startup checks run in the helper and their
    /// refusal is this one. A helper that is missing, denied, silent or of
    /// another build is an `ExecHelper(..)` refusal. The helper's unexpected
    /// end later records the `ExecSupervisor` run stop on `generation`.
    pub(crate) fn start(
        image: &CStr,
        embedded: Option<(Duration, Arc<Execution>)>,
    ) -> Result<Arc<Self>, String> {
        let path = image.to_string_lossy();
        let fail = |error: io::Error| format!("ExecHelper({path}: {error})");
        let (ours, theirs) = wire::pair().map_err(fail)?;
        let (timeout, generation) = embedded.unzip();
        #[cfg(target_os = "macos")]
        let arg = generation
            .is_none()
            .then_some(crate::host::exec_custody::ARG);
        #[cfg(target_os = "linux")]
        let arg = None;
        let started =
            spawn::start(image, &theirs, arg).map_err(|error| match error.raw_os_error() {
                Some(libc::ENOENT | libc::ENOTDIR) => format!("ExecHelper(missing: {path})"),
                Some(libc::EACCES | libc::EPERM) => format!("ExecHelper(denied: {path})"),
                _ => fail(error),
            })?;
        drop(theirs);
        let mut inbox = Inbox::new(ours.as_raw_fd());
        #[cfg(target_os = "macos")]
        if generation.is_none()
            && let Err(error) = crate::host::exec_custody::same_image(started.pid)
        {
            started.kill();
            started.reap();
            return Err(fail(error));
        }
        let verdict = receive_timeout(&ours, timeout)
            .map_err(fail)
            .and_then(|()| verdict(&mut inbox))
            .and_then(|()| receive_timeout(&ours, None).map_err(fail));
        if let Err(error) = verdict {
            started.kill();
            drop(ours);
            started.reap();
            return Err(error);
        }
        let shared = Arc::new(Shared {
            socket: ours,
            state: Mutex::new(State::default()),
            replied: Condvar::new(),
        });
        let closing = Arc::new(AtomicBool::new(false));
        let writer = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("hirsel-exec-tx".into())
                .spawn(move || write_controls(&shared))
        };
        let writer = match writer {
            Ok(writer) => writer,
            Err(error) => {
                drop(shared);
                started.reap();
                return Err(fail(error));
            }
        };
        let reader = {
            let shared = shared.clone();
            let closing = closing.clone();
            let tx = writer.thread().clone();
            thread::Builder::new()
                .name("hirsel-exec-helper".into())
                .spawn(move || {
                    read(&shared, inbox, &closing, generation.as_deref());
                    tx.unpark();
                })
        };
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                shared
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .lost = true;
                writer.thread().unpark();
                #[expect(
                    clippy::disallowed_methods,
                    reason = "teardown: a pump thread's panic was already reported on its own thread"
                )]
                let _ = writer.join();
                drop(shared);
                started.reap();
                return Err(fail(error));
            }
        };
        Ok(Arc::new(Self {
            shared,
            spawn_slot: Mutex::new(()),
            closing,
            reader: Some(reader),
            writer: Some(writer),
            started: Some(started),
        }))
    }

    pub(super) fn spawn(&self, input: SpawnInput) -> Result<(Pipes, Proc), SpawnError> {
        hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::Bounded, || {
            self.spawn_now(input)
        })
    }

    fn spawn_now(&self, input: SpawnInput) -> Result<(Pipes, Proc), SpawnError> {
        let _slot = self
            .spawn_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.lost {
                return Err(io::Error::from_raw_os_error(libc::EIO).into());
            }
            state
                .procs
                .try_reserve(1)
                .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
            state.next = state
                .next
                .checked_add(1)
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EOVERFLOW))?;
            state.next
        };
        let [mode, b, c] = input.io.words();
        let mut frame = Frame::new(wire::SPAWN).u64(id).u8(mode as u8).u64(b).u64(c);
        frame = match input.pin {
            Some(pin) => frame.u8(1).bytes(&pin.encode()),
            None => frame.u8(0),
        };
        frame = frame
            .bytes(input.image.to_bytes())
            .u64(input.argv.len() as u64);
        for arg in &input.argv {
            frame = frame.bytes(arg.as_bytes());
        }
        frame = frame.u64(input.envp.len() as u64);
        for var in &input.envp {
            frame = frame.bytes(var.as_bytes());
        }
        let entry = Entry::default();
        let released = entry.released.clone();
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .outbound
            .try_reserve(1)
            .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
        if state.lost {
            return Err(io::Error::from_raw_os_error(libc::EIO).into());
        }
        let expected = match input.io {
            hirsel_core_net::exec::ChildIo::Terminal { .. } => [true, false, false],
            hirsel_core_net::exec::ChildIo::Streams(pipes) => pipes,
        };
        state.spawning = Some((id, expected));
        state.procs.insert(id, entry);
        state.outbound.push_back(Outbound::Spawn(frame, input.cwd));
        #[expect(clippy::unwrap_used, reason = "a live Helper holds its writer thread")]
        self.writer.as_ref().unwrap().thread().unpark();
        state = self
            .shared
            .replied
            .wait_while(state, |s| s.reply.is_none() && !s.lost)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.spawning = None;
        let reply = state
            .reply
            .take()
            .unwrap_or_else(|| Reply::Failed(io::Error::from_raw_os_error(libc::EIO)));
        match reply {
            #[expect(clippy::unwrap_used, reason = "a live Helper holds its writer thread")]
            Reply::Spawned(pipes) => Ok((
                pipes,
                Proc {
                    shared: self.shared.clone(),
                    id,
                    released,
                    writer: self.writer.as_ref().unwrap().thread().clone(),
                    termination: None,
                },
            )),
            Reply::Failed(error) => {
                state.procs.remove(&id);
                Err(error.into())
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::SeqCst);
        // SAFETY: a live socket; shutdown ends both directions for the peer.
        unsafe { libc::shutdown(self.shared.socket.as_raw_fd(), libc::SHUT_RDWR) };
        #[expect(clippy::unwrap_used, reason = "a Helper holds its threads until drop")]
        let reader = self.reader.take().unwrap();
        #[expect(clippy::unwrap_used, reason = "a Helper holds its threads until drop")]
        let writer = self.writer.take().unwrap();
        #[expect(clippy::unwrap_used, reason = "a Helper holds its threads until drop")]
        let started = self.started.take().unwrap();
        hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::Bounded, || {
            #[expect(
                clippy::disallowed_methods,
                reason = "teardown: a pump thread's panic was already reported on its own thread"
            )]
            let _ = reader.join();
            writer.thread().unpark();
            #[expect(
                clippy::disallowed_methods,
                reason = "teardown: a pump thread's panic was already reported on its own thread"
            )]
            let _ = writer.join();
            started.reap();
        });
    }
}

/// The startup verdict: `READY` with this build's identity, or the refusal.
fn verdict(inbox: &mut Inbox) -> Result<(), String> {
    let want = wire::identity();
    match inbox.next() {
        Ok(Some((wire::READY, fields))) => match Fields(&fields).bytes() {
            Ok(got) if got == want.as_bytes() && inbox.expect_fds(0).is_ok() => Ok(()),
            got => Err(format!(
                "ExecHelper(version: got {}, want {want})",
                String::from_utf8_lossy(got.unwrap_or_default())
            )),
        },
        Ok(Some((wire::REFUSED, fields))) => Err(Fields(&fields)
            .bytes()
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .unwrap_or_else(|_| "ExecHelper(refused)".into())),
        Ok(_) => Err("ExecHelper(ended during startup)".into()),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
            Err("ExecHelper(no answer)".into())
        }
        Err(error) => Err(format!("ExecHelper({error})")),
    }
}

/// Bound (or, with `None`, unbound) each receive on `socket`.
fn receive_timeout(socket: &OwnedFd, timeout: Option<Duration>) -> io::Result<()> {
    let timeout = timeout.unwrap_or_default();
    let value = libc::timeval {
        tv_sec: timeout.as_secs().min(i32::MAX as u64) as libc::time_t,
        tv_usec: timeout.subsec_micros() as libc::suseconds_t,
    };
    // SAFETY: SO_RCVTIMEO reads one timeval.
    let set = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const value).cast(),
            std::mem::size_of_val(&value) as libc::socklen_t,
        )
    };
    if set < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read(shared: &Shared, mut inbox: Inbox, closing: &AtomicBool, generation: Option<&Execution>) {
    while let Ok(Some(frame)) = inbox.next() {
        if route(shared, &mut inbox, frame).is_err() {
            break;
        }
    }
    // A framing error also closes the write half, transferring all remote launches
    // to the helper and waking a writer blocked in sendmsg.
    unsafe { libc::shutdown(shared.socket.as_raw_fd(), libc::SHUT_RDWR) };
    let waiters: Vec<_> = {
        let mut state = shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.lost = true;
        state
            .procs
            .values_mut()
            .filter_map(|entry| entry.waiter.take())
            .collect()
    };
    shared.replied.notify_all();
    for (outside, token) in waiters {
        outside.complete(token);
    }
    if !closing.load(Ordering::SeqCst) {
        // This reader runs no part of the generation, so it wakes its workers.
        let stop = Stop::from_static(b"ExecSupervisor");
        if let Some(generation) = generation {
            generation.record_stop(stop);
            generation.generation.end.notify();
        } else {
            hirsel_rt_kernel::run_stop::record(stop);
        }
    }
}

fn route(shared: &Shared, inbox: &mut Inbox, (tag, bytes): (u8, Vec<u8>)) -> io::Result<()> {
    let mut fields = Fields(&bytes);
    if tag != wire::SPAWNED {
        inbox.expect_fds(0)?;
    }
    match tag {
        wire::SPAWNED => {
            let id = fields.u64()?;
            let mask = fields.u8()?;
            if mask > 7 || !fields.0.is_empty() {
                return Err(io::Error::from_raw_os_error(libc::EPROTO));
            }
            inbox.expect_fds(mask.count_ones() as usize)?;
            let mut pipes: Pipes = [None, None, None];
            for (at, pipe) in pipes.iter_mut().enumerate() {
                if mask & (1 << at) != 0 {
                    *pipe = Some(inbox.fd()?);
                }
            }
            shared.spawn_reply(id, Reply::Spawned(pipes))?;
            shared.replied.notify_all();
        }
        wire::SPAWN_FAILED => {
            let id = fields.u64()?;
            let errno = fields.u64()? as i32;
            shared.spawn_reply(id, Reply::Failed(io::Error::from_raw_os_error(errno)))?;
            shared.replied.notify_all();
        }
        wire::SIGNAL_RESULT => {
            let id = fields.u64()?;
            let errno = fields.u64()? as i32;
            let mut state = shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = state
                .procs
                .get_mut(&id)
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EPROTO))?;
            entry.signal_reply = Some(errno);
            shared.replied.notify_all();
        }
        wire::EXITED | wire::WAIT_FAILED => {
            let id = fields.u64()?;
            let ended = if tag == wire::EXITED {
                let kind = fields.u8()?;
                let code = fields.u8()?;
                Ok(if kind == 0 {
                    Termination::Exited(code)
                } else {
                    Termination::Signalled(code)
                })
            } else {
                Err(fields.u64()? as i32)
            };
            let waiter = {
                let mut state = shared
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.procs.get_mut(&id).and_then(|entry| {
                    entry.ended = Some(ended);
                    entry.waiter.take()
                })
            };
            if let Some((outside, token)) = waiter {
                outside.complete(token);
            }
        }
        _ => return Err(io::Error::from_raw_os_error(libc::EIO)),
    }
    Ok(())
}

/// A child the helper holds for this embedder.
pub(crate) struct Proc {
    shared: Arc<Shared>,
    id: u64,
    termination: Option<Termination>,
    released: Arc<AtomicBool>,
    writer: thread::Thread,
}

impl Proc {
    pub(super) fn wait_or_park(&mut self, token: Option<u64>) -> io::Result<Option<Termination>> {
        if self.termination.is_some() {
            return Ok(self.termination);
        }
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let lost = state.lost;
        let entry = state
            .procs
            .get_mut(&self.id)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::ECHILD))?;
        match entry.ended {
            Some(Ok(status)) => {
                self.termination = Some(status);
            }
            Some(Err(errno)) => return Err(io::Error::from_raw_os_error(errno)),
            None if lost => return Err(io::Error::from_raw_os_error(libc::EIO)),
            None => {
                if let Some(token) = token {
                    let waiter = entry
                        .waiter
                        .get_or_insert_with(|| (Outside::begin(), token));
                    debug_assert_eq!(waiter.1, token);
                }
            }
        }
        Ok(self.termination)
    }

    pub(super) fn withdraw_wait(&self) {
        let waiter = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .procs
            .get_mut(&self.id)
            .and_then(|entry| entry.waiter.take());
        drop(waiter);
    }

    pub(super) fn signal(
        &mut self,
        signal: Signal,
        cancelled: impl FnOnce() -> bool,
    ) -> io::Result<bool> {
        // An exclusive Proc borrow permits exactly one outstanding reply for id.
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.lost {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        state
            .outbound
            .try_reserve(1)
            .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))?;
        if cancelled() {
            return Ok(false);
        }
        state.outbound.push_back(Outbound::Signal(self.id, signal));
        drop(state);
        self.writer.unpark();
        hirsel_rt_kernel::units::off_slot(hirsel_rt_kernel::units::HostCall::Bounded, || {
            let state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut state = self
                .shared
                .replied
                .wait_while(state, |s| {
                    !s.lost && s.procs[&self.id].signal_reply.is_none()
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match state
                .procs
                .get_mut(&self.id)
                .and_then(|p| p.signal_reply.take())
            {
                Some(0) => Ok(true),
                Some(errno) => Err(io::Error::from_raw_os_error(errno)),
                None => Err(io::Error::from_raw_os_error(libc::EIO)),
            }
        })
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.released.store(true, Ordering::Release);
        self.writer.unpark();
    }
}

fn write_controls(shared: &Shared) {
    loop {
        let mut state = shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.lost {
            return;
        }
        // Drain released records before admitting more spawns to the wire.
        // An exclusive Proc cannot be released while its signal awaits a reply.
        let (frame, cwd) = if let Some(id) = state
            .procs
            .iter()
            .find_map(|(&id, entry)| entry.released.load(Ordering::Acquire).then_some(id))
        {
            state.procs.remove(&id);
            (Frame::new(wire::RELEASE).u64(id), None)
        } else {
            match state.outbound.pop_front() {
                Some(Outbound::Signal(id, signal)) => (
                    Frame::new(wire::SIGNAL)
                        .u64(id)
                        .u8(super::signal_code(signal)),
                    None,
                ),
                Some(Outbound::Spawn(frame, cwd)) => (frame, Some(cwd)),
                None => {
                    drop(state);
                    thread::park();
                    continue;
                }
            }
        };
        drop(state);
        let fd = cwd.as_ref().map(AsRawFd::as_raw_fd);
        if frame
            .send(shared.socket.as_raw_fd(), fd.as_slice())
            .is_err()
        {
            // The reader settles every outstanding reply as delivery unknown.
            unsafe { libc::shutdown(shared.socket.as_raw_fd(), libc::SHUT_RDWR) };
            return;
        }
    }
}

#[cfg(feature = "unit-check")]
#[path = "transport_tests.rs"]
mod checks;
#[cfg(feature = "unit-check")]
pub use checks::{abandoned_launch, check_transport};
