//! Signal ownership while this CLI process runs one entry on its terminal.
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

const SIGNALS: [i32; 5] = [
    libc::SIGINT,
    libc::SIGQUIT,
    libc::SIGHUP,
    libc::SIGTERM,
    libc::SIGCHLD,
];

// A handler already dispatched on a compiler thread can finish after its
// disposition is restored. Its nonblocking writer lives until process exit.
static ACTIVE: Mutex<()> = Mutex::new(());
static CHANNEL: OnceLock<(UnixDatagram, UnixDatagram)> = OnceLock::new();
static PENDING: AtomicU32 = AtomicU32::new(0);

extern "C" fn notice(signal: i32) {
    if matches!(signal, libc::SIGINT | libc::SIGQUIT) {
        return; // The terminal delivered the same signal to the entry.
    }
    PENDING.fetch_or(1 << signal, Ordering::Release);
    if let Some((_, writer)) = CHANNEL.get() {
        // SAFETY: one byte on a process-lifetime, nonblocking descriptor.
        // A full socket already wakes the waiter. Preserve the interrupted errno.
        unsafe {
            let errno = crate::host::spawn::errno_ptr();
            let saved = *errno;
            while libc::write(writer.as_raw_fd(), [1u8].as_ptr().cast(), 1) < 0
                && *errno == libc::EINTR
            {}
            *errno = saved;
        }
    }
}

struct Actions(Vec<(i32, libc::sigaction)>);

impl Drop for Actions {
    fn drop(&mut self) {
        for (signal, action) in self.0.drain(..).rev() {
            // SAFETY: restore the disposition saved by this launch.
            unsafe { libc::sigaction(signal, &action, std::ptr::null_mut()) };
        }
    }
}

pub(super) fn status(command: &mut Command) -> io::Result<ExitStatus> {
    let _active = ACTIVE
        .lock()
        .map_err(|_| io::Error::other("run signal wait poisoned"))?;
    PENDING.store(0, Ordering::Relaxed);
    if CHANNEL.get().is_none() {
        let (reader, writer) = UnixDatagram::pair()?;
        writer.set_nonblocking(true)?;
        let _ = CHANNEL.set((reader, writer));
    }
    let (reader, _) = CHANNEL.get().unwrap();
    let mut actions = Actions(Vec::with_capacity(SIGNALS.len()));
    // SAFETY: install before spawning, so even a termination during spawn
    // stays pending until its target exists.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        libc::sigfillset(&mut action.sa_mask);
        action.sa_sigaction = notice as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART | libc::SA_NOCLDSTOP;
        for signal in SIGNALS {
            let mut previous = std::mem::zeroed();
            if libc::sigaction(signal, &action, &mut previous) < 0 {
                return Err(io::Error::last_os_error());
            }
            actions.0.push((signal, previous));
        }
    }
    crate::host::spawn::guard_run_entry(command);
    // Block the terminal signals across fork. The entry takes any pending
    // group interrupt with its own dispositions, including before exec.
    // SAFETY: the child hook only uses signal syscalls and captured integers.
    unsafe {
        let mut blocked = std::mem::zeroed();
        libc::sigemptyset(&mut blocked);
        for sig in SIGNALS {
            libc::sigaddset(&mut blocked, sig);
        }
        let mut previous = std::mem::zeroed();
        let rc = libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, &mut previous);
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let mut running = previous;
        for sig in SIGNALS {
            libc::sigdelset(&mut running, sig);
        }
        command.pre_exec(move || {
            for sig in SIGNALS {
                if libc::signal(sig, libc::SIG_DFL) == libc::SIG_ERR {
                    return Err(io::Error::last_os_error());
                }
            }
            if libc::sigprocmask(libc::SIG_SETMASK, &running, std::ptr::null_mut()) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
        let child = command.spawn();
        libc::pthread_sigmask(libc::SIG_SETMASK, &running, std::ptr::null_mut());
        let result = child.and_then(|mut child| wait(&mut child, reader));
        libc::pthread_sigmask(libc::SIG_SETMASK, &previous, std::ptr::null_mut());
        result
    }
}

fn wait(child: &mut Child, reader: &UnixDatagram) -> io::Result<ExitStatus> {
    let result = loop {
        let pending = PENDING.swap(0, Ordering::Acquire);
        for signal in [libc::SIGHUP, libc::SIGTERM] {
            if pending & (1 << signal) != 0 {
                // SAFETY: only this thread reaps the child. Its pid is still pinned.
                unsafe { libc::kill(child.id() as libc::pid_t, signal) };
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) if error.raw_os_error() == Some(libc::ECHILD) => return Err(error),
            Err(error) => break Err(error),
        }
        if let Err(error) = reader.recv(&mut [0])
            && error.kind() != io::ErrorKind::Interrupted
        {
            break Err(error);
        }
    };
    let _ = child.kill();
    child.wait()?;
    result
}
