use super::{Request, Toolchain, read_message, recycling, refuse, write_message};
use hirsel_rt_kernel::Joined;
use hirsel_store::Scratch;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, mpsc};
use std::time::Duration;

pub(crate) const CPU_VARIABLE: &str = "HIRSEL_RESIDENT_CPU_SECONDS";
const INHERIT_VARIABLE: &str = "HIRSEL_RESIDENT_INHERIT";
const TICK: Duration = Duration::from_millis(50);
pub(super) const IO_PATIENCE: Duration = Duration::from_secs(1);

pub(crate) fn cpu_seconds(value: Option<&[u8]>) -> Result<Option<u64>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    std::str::from_utf8(value)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&seconds| seconds > 0)
        .map(Some)
        .ok_or_else(|| format!("{CPU_VARIABLE} expects a positive whole number of seconds"))
}

pub(super) fn request_cpu_seconds(env: &[(Vec<u8>, Vec<u8>)]) -> Option<u64> {
    let value = env
        .iter()
        .find(|(name, _)| name == CPU_VARIABLE.as_bytes())
        .map(|(_, value)| value.as_slice());
    // The client checked the value before it sent the request.
    cpu_seconds(value).ok().flatten()
}

pub(crate) fn exceeded(seconds: u64) -> String {
    format!(
        "the request passed its budget of {seconds} CPU seconds and was stopped; \
         raise or unset {CPU_VARIABLE}, or set {} to compile without the resident compiler",
        super::NO_RESIDENT_VARIABLE
    )
}

#[derive(Default)]
struct Turn {
    answered: bool,
}
static TURN: LazyLock<Arc<Mutex<Turn>>> = LazyLock::new(|| Arc::new(Mutex::new(Turn::default())));

fn lock_turn(mutex: &Mutex<Turn>) -> MutexGuard<'_, Turn> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn send(stream: &mut UnixStream, bytes: &[u8], last: bool) -> std::io::Result<()> {
    let mut turn = lock_turn(&TURN);
    let sent = write_message(stream, bytes, &[]);
    turn.answered |= last;
    sent
}

/// True when `stream`'s peer has closed the connection (hangup, error, or EOF).
/// Only call on sockets where the peer is not expected to stream unread bytes
/// concurrently on another thread (queued waiters and unanswered non-test clients).
pub(super) fn is_peer_closed(stream: &UnixStream) -> bool {
    let mut poll = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll reads and writes the single pollfd passed.
    let ready = unsafe { libc::poll(&mut poll, 1, 0) };
    if ready <= 0 {
        return false;
    }
    if poll.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
        return true;
    }
    if poll.revents & libc::POLLIN != 0 {
        let mut byte = [0u8; 1];
        // SAFETY: recv peeks one byte into `byte` without consuming it.
        let peek = unsafe {
            libc::recv(
                stream.as_raw_fd(),
                byte.as_mut_ptr().cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        return peek == 0;
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RecycleReason {
    Exceeded,
    Abandoned,
}

pub(super) struct Held {
    pub stream: UnixStream,
    pub bytes: Vec<u8>,
    pub fds: Vec<OwnedFd>,
}

pub(super) struct Watched {
    pub held: VecDeque<Held>,
    pub stopped: bool,
}

pub(super) struct Watch {
    end: mpsc::Sender<()>,
    thread: std::thread::JoinHandle<Watched>,
}
impl Watch {
    pub(super) fn start(
        listener: RawFd,
        held: VecDeque<Held>,
        client: Option<UnixStream>,
        seconds: Option<u64>,
        watch_disconnect: bool,
        recycle: Recycle,
    ) -> std::io::Result<Self> {
        let turn = Arc::clone(&TURN);
        lock_turn(&turn).answered = false;
        let (end, ended) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("resident-watch".into())
            .spawn(move || {
                watch_with(
                    listener,
                    held,
                    client,
                    seconds.map(Duration::from_secs),
                    watch_disconnect,
                    turn,
                    ended,
                    cpu_time,
                    TICK,
                    move |reason, client, held, turn| recycle.trigger(reason, client, held, turn),
                )
            })?;
        Ok(Self { end, thread })
    }

    pub(super) fn end(self) -> Watched {
        let _ = self.end.send(());
        self.thread.joined()
    }
}

#[allow(clippy::too_many_arguments)]
fn watch_with<F, R>(
    listener: RawFd,
    mut held: VecDeque<Held>,
    mut client: Option<UnixStream>,
    budget: Option<Duration>,
    watch_disconnect: bool,
    turn: Arc<Mutex<Turn>>,
    ended: mpsc::Receiver<()>,
    mut clock: F,
    tick: Duration,
    on_recycle: R,
) -> Watched
where
    F: FnMut() -> Duration,
    R: FnOnce(RecycleReason, Option<&mut UnixStream>, VecDeque<Held>, MutexGuard<'_, Turn>),
{
    let start = clock();
    let mut stopped = false;
    let mut counting = true;
    let mut on_recycle = Some(on_recycle);
    loop {
        if !matches!(ended.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return Watched { held, stopped };
        }
        held.retain(|waiting| !is_peer_closed(&waiting.stream));
        if counting {
            let elapsed = clock().saturating_sub(start);
            let reason = if watch_disconnect && client.as_ref().is_some_and(is_peer_closed) {
                Some(RecycleReason::Abandoned)
            } else if budget.is_some_and(|limit| elapsed >= limit) {
                Some(RecycleReason::Exceeded)
            } else {
                None
            };
            if let Some(reason) = reason {
                let guard = lock_turn(&turn);
                if guard.answered {
                    counting = false;
                } else {
                    if let Some(handler) = on_recycle.take() {
                        handler(reason, client.as_mut(), held, guard);
                    }
                    return Watched {
                        held: VecDeque::new(),
                        stopped,
                    };
                }
            }
        }
        let mut poll = libc::pollfd {
            fd: listener,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll reads and writes the one entry it is given.
        if unsafe { libc::poll(&mut poll, 1, tick.as_millis().min(i32::MAX as u128) as i32) } <= 0 {
            continue;
        }
        // SAFETY: the listener outlives the watcher, which only borrows it.
        let listening = std::mem::ManuallyDrop::new(unsafe { UnixListener::from_raw_fd(listener) });
        let Ok((mut stream, _)) = listening.accept() else {
            continue;
        };
        let _ = hirsel_host_tools::socket_option(stream.set_read_timeout(Some(IO_PATIENCE)));
        let Ok((bytes, fds)) = read_message(&mut stream) else {
            continue;
        };
        let _ = hirsel_host_tools::socket_option(stream.set_read_timeout(None));
        if serde_json::from_slice::<Request>(&bytes).is_ok_and(|request| request.stop) {
            let _ = refuse(&mut stream, "stopped");
            stopped = true;
            continue;
        }
        held.push_back(Held { stream, bytes, fds });
    }
}

fn cpu_time() -> Duration {
    // SAFETY: getrusage fills the struct it is given.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut usage);
        usage
    };
    let time = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    time(usage.ru_utime) + time(usage.ru_stime)
}

#[derive(Serialize, Deserialize)]
struct Inherit {
    toolchain: Toolchain,
    listener: RawFd,
    lock: RawFd,
    launched: Vec<(RawFd, Option<(RawFd, Vec<u8>)>)>,
}

pub(super) struct Recycle {
    executable: CString,
    argv: Vec<CString>,
    env: Vec<CString>,
    keep: Vec<RawFd>,
    own: [RawFd; 3],
    directory: CString,
    exceeded: Option<Vec<u8>>,
}

fn c_bytes(bytes: Vec<u8>) -> std::io::Result<CString> {
    CString::new(bytes).map_err(std::io::Error::other)
}

impl Recycle {
    pub(super) fn prepare(
        own: &super::Own,
        toolchain: Toolchain,
        listener: RawFd,
        lock: RawFd,
        launched: &[(UnixStream, Option<Scratch>)],
        seconds: Option<u64>,
    ) -> std::io::Result<Self> {
        let inherit = Inherit {
            toolchain,
            listener,
            lock,
            launched: launched
                .iter()
                .map(|(stream, scratch)| {
                    let scratch = scratch.as_ref().map(|scratch| {
                        let path = scratch.path().as_os_str().as_bytes().to_vec();
                        (scratch.lock_fd(), path)
                    });
                    (stream.as_raw_fd(), scratch)
                })
                .collect(),
        };
        let mut keep = vec![listener, lock];
        for (stream, scratch) in &inherit.launched {
            keep.push(*stream);
            keep.extend(scratch.as_ref().map(|(lock, _)| *lock));
        }
        let mut env = Vec::with_capacity(own.env.len() + 1);
        for (name, value) in &own.env {
            let mut pair = name.clone();
            pair.push(b'=');
            pair.extend_from_slice(value);
            env.push(c_bytes(pair)?);
        }
        env.push(c_bytes(
            format!("{INHERIT_VARIABLE}={}", serde_json::to_string(&inherit)?).into_bytes(),
        )?);
        let exceeded = seconds
            .map(|seconds| serde_json::to_vec(&super::Answer::Exceeded(exceeded(seconds))))
            .transpose()?;
        Ok(Self {
            executable: c_bytes(std::env::current_exe()?.into_os_string().into_vec())?,
            argv: std::env::args_os()
                .map(|arg| c_bytes(arg.into_vec()))
                .collect::<std::io::Result<_>>()?,
            env,
            keep,
            own: own.fds.each_ref().map(|fd| fd.as_raw_fd()),
            directory: c_bytes(own.directory.as_os_str().as_bytes().to_vec())?,
            exceeded,
        })
    }

    fn trigger(
        &self,
        reason: RecycleReason,
        client: Option<&mut UnixStream>,
        held: VecDeque<Held>,
        turn: MutexGuard<'_, Turn>,
    ) -> ! {
        if reason == RecycleReason::Exceeded
            && let (Some(client), Some(exceeded)) = (client, &self.exceeded)
        {
            let _ = hirsel_host_tools::socket_option(client.set_write_timeout(Some(IO_PATIENCE)));
            let _ = write_message(client, exceeded, &[]);
        }
        for mut waiting in held {
            let _ = hirsel_host_tools::socket_option(
                waiting.stream.set_write_timeout(Some(IO_PATIENCE)),
            );
            let _ = recycling(&mut waiting.stream);
        }
        let argv: Vec<*const libc::c_char> = self
            .argv
            .iter()
            .map(|a| a.as_ptr())
            .chain([std::ptr::null()])
            .collect();
        let env: Vec<*const libc::c_char> = self
            .env
            .iter()
            .map(|e| e.as_ptr())
            .chain([std::ptr::null()])
            .collect();
        // SAFETY: each call takes descriptors this process holds and
        // NUL-terminated strings and arrays that outlive it; execve replaces
        // every thread, the request's included.
        unsafe {
            for &fd in &self.keep {
                libc::fcntl(fd, libc::F_SETFD, 0);
            }
            for (fd, &own) in self.own.iter().enumerate() {
                libc::dup2(own, fd as RawFd);
            }
            libc::chdir(self.directory.as_ptr());
            libc::execve(self.executable.as_ptr(), argv.as_ptr(), env.as_ptr());
            let failed = b"hirsel serve: the resident compiler could not restart in place\n";
            libc::write(2, failed.as_ptr().cast(), failed.len());
        }
        drop(turn);
        // SAFETY: _exit ends the process without running its exit handlers.
        unsafe { libc::_exit(hirsel_guard::EXIT_STATUS) }
    }
}

pub(super) struct Inherited {
    pub toolchain: Toolchain,
    pub listener: UnixListener,
    pub lock: std::fs::File,
    pub launched: Vec<(UnixStream, Option<Scratch>)>,
}

pub(super) fn inherited() -> Option<Inherited> {
    let value = std::env::var_os(INHERIT_VARIABLE)?;
    // SAFETY: the server reads and writes the environment from its serving
    // thread only, and serves nothing yet.
    unsafe { std::env::remove_var(INHERIT_VARIABLE) };
    let inherit: Inherit = serde_json::from_slice(value.as_bytes()).ok()?;
    // SAFETY: the previous image left each descriptor open for this one,
    // which takes each once; they close on exec again.
    let own = |fd: RawFd| unsafe {
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        OwnedFd::from_raw_fd(fd)
    };
    Some(Inherited {
        toolchain: inherit.toolchain,
        listener: UnixListener::from(own(inherit.listener)),
        lock: std::fs::File::from(own(inherit.lock)),
        launched: inherit
            .launched
            .into_iter()
            .map(|(stream, scratch)| {
                let scratch = scratch.map(|(lock, path)| {
                    let path = PathBuf::from(std::ffi::OsString::from_vec(path));
                    Scratch::inherited(path, own(lock))
                });
                (UnixStream::from(own(stream)), scratch)
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_listener() -> (tempfile::TempDir, UnixListener) {
        let dir = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(dir.path().join("sock")).unwrap();
        (dir, listener)
    }

    #[test]
    fn cpu_seconds_is_unbounded_by_default_and_validates_explicit_values() {
        assert_eq!(cpu_seconds(None), Ok(None));
        assert_eq!(cpu_seconds(Some(b"1")), Ok(Some(1)));
        assert_eq!(cpu_seconds(Some(b"600")), Ok(Some(600)));
        for invalid in [&b""[..], b"0", b"-5", b"abc", b"10s"] {
            assert!(cpu_seconds(Some(invalid)).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn compile_longer_than_old_300s_budget_is_not_killed() {
        let (_dir, listener) = test_listener();
        let (server_end, _client_end) = UnixStream::pair().unwrap();
        let turn = Arc::new(Mutex::new(Turn::default()));
        let (end, ended) = mpsc::channel();
        let ticks = Arc::new(AtomicU64::new(0));
        let ticks_clock = Arc::clone(&ticks);
        let recycled = Arc::new(Mutex::new(None));
        let recycled_out = Arc::clone(&recycled);
        let listener_fd = listener.as_raw_fd();

        let thread = std::thread::spawn(move || {
            watch_with(
                listener_fd,
                VecDeque::new(),
                Some(server_end),
                cpu_seconds(None).unwrap().map(Duration::from_secs),
                true,
                turn,
                ended,
                move || {
                    let step = ticks_clock.fetch_add(1, Ordering::Relaxed);
                    Duration::from_secs(step * 120)
                },
                Duration::from_millis(5),
                move |reason, _, _, _| {
                    *recycled_out.lock().unwrap() = Some(reason);
                },
            )
        });

        while ticks.load(Ordering::Relaxed) < 6 {
            std::thread::sleep(Duration::from_millis(5));
        }
        end.send(()).unwrap();
        let watched = thread.joined();
        assert!(!watched.stopped);
        assert_eq!(
            *recycled.lock().unwrap(),
            None,
            "default resident compile must not be killed past 300 CPU seconds"
        );
    }

    #[test]
    fn explicit_cpu_budget_triggers_on_fake_clock() {
        let (_dir, listener) = test_listener();
        let (server_end, _client_end) = UnixStream::pair().unwrap();
        let turn = Arc::new(Mutex::new(Turn::default()));
        let (_end, ended) = mpsc::channel();
        let ticks = Arc::new(AtomicU64::new(0));
        let recycled = Arc::new(Mutex::new(None));
        let recycled_out = Arc::clone(&recycled);
        let listener_fd = listener.as_raw_fd();

        let thread = std::thread::spawn(move || {
            watch_with(
                listener_fd,
                VecDeque::new(),
                Some(server_end),
                cpu_seconds(Some(b"10")).unwrap().map(Duration::from_secs),
                true,
                turn,
                ended,
                move || {
                    let step = ticks.fetch_add(1, Ordering::Relaxed);
                    Duration::from_secs(step * 4)
                },
                Duration::from_millis(5),
                move |reason, _, _, _| {
                    *recycled_out.lock().unwrap() = Some(reason);
                },
            )
        });

        let _ = thread.joined();
        assert_eq!(*recycled.lock().unwrap(), Some(RecycleReason::Exceeded));
    }

    #[test]
    fn abandoned_client_disconnect_triggers_recycle_and_prunes_dead_waiters() {
        let (_dir, listener) = test_listener();
        let (server_end, client_end) = UnixStream::pair().unwrap();
        let (live_waiter, _live_peer) = UnixStream::pair().unwrap();
        let (dead_waiter, dead_peer) = UnixStream::pair().unwrap();
        drop(dead_peer);
        let held = VecDeque::from([
            Held {
                stream: dead_waiter,
                bytes: Vec::new(),
                fds: Vec::new(),
            },
            Held {
                stream: live_waiter,
                bytes: Vec::new(),
                fds: Vec::new(),
            },
        ]);
        let turn = Arc::new(Mutex::new(Turn::default()));
        let (_end, ended) = mpsc::channel();
        let observed = Arc::new(Mutex::new(None));
        let observed_out = Arc::clone(&observed);
        let listener_fd = listener.as_raw_fd();

        let thread = std::thread::spawn(move || {
            watch_with(
                listener_fd,
                held,
                Some(server_end),
                None,
                true,
                turn,
                ended,
                || Duration::ZERO,
                Duration::from_millis(5),
                move |reason, _, remaining, _| {
                    *observed_out.lock().unwrap() = Some((reason, remaining.len()));
                },
            )
        });

        std::thread::sleep(Duration::from_millis(15));
        drop(client_end);
        let _ = thread.joined();
        assert_eq!(
            *observed.lock().unwrap(),
            Some((RecycleReason::Abandoned, 1)),
            "disconnected waiter must be pruned and abandoned active client must recycle"
        );
    }
}
