//! Terminal setup in a fresh session. The supervisor checks the suspended
//! image before allowing it to run. Descriptor 3 is its private report socket.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::exec_custody;
use crate::host::exec::{SetupStep, SpawnError};
use std::ffi::{CStr, CString};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;

pub(crate) const ARG: &CStr = c"--hirsel-exec-terminal";
const ENV_SLOT: &[u8] = b"HIRSEL_EXEC_SLOT_";

pub(super) struct Trampoline {
    pub image: CString,
    pub args: Vec<CString>,
    pub slots: Vec<CString>,
    pub parent: UnixStream,
    pub child: OwnedFd,
}

impl Trampoline {
    pub fn new(target: &CStr, argv: &[CString], envp: &[CString]) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        let path = std::env::current_exe()?;
        let image = CString::new(path.as_os_str().as_bytes())?;
        let mut args = vec![image.clone(), ARG.to_owned(), target.to_owned()];
        args.extend_from_slice(argv);
        // dyld sees only inert slots. The child receives the real values on
        // the authenticated socket and reuses these buffers for execve.
        let mut slots = Vec::with_capacity(envp.len());
        for (i, var) in envp.iter().enumerate() {
            let mut slot = format!("HIRSEL_EXEC_SLOT_{i}=").into_bytes();
            slot.resize(slot.len() + var.as_bytes().len(), b' ');
            slots.push(CString::new(slot)?);
        }
        let (parent, child) = crate::host::exec_helper::pair()?;
        Ok(Self {
            image,
            args,
            slots,
            parent: parent.into(),
            child,
        })
    }

    pub fn finish(self, pid: libc::pid_t, env: &[CString]) -> Result<(), SpawnError> {
        let Self {
            mut parent, child, ..
        } = self;
        drop(child);
        exec_custody::same_image(pid)?;
        // SAFETY: this suspended, unreaped child belongs to this supervisor.
        if unsafe { libc::kill(pid, libc::SIGCONT) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        for var in env {
            parent.write_all(var.as_bytes())?;
        }
        parent.shutdown(std::net::Shutdown::Write)?;
        let mut ready = [0];
        parent.read_exact(&mut ready)?;
        if ready[0] != 0 {
            return Err(report(&mut parent, ready[0])?);
        }
        loop {
            match parent.read(&mut ready) {
                Ok(0) => return Ok(()),
                Ok(_) => return Err(report(&mut parent, ready[0])?),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
    }
}

fn report(reader: &mut UnixStream, step: u8) -> io::Result<SpawnError> {
    let mut errno = [0; 4];
    reader.read_exact(&mut errno)?;
    let step = match step {
        1 => SetupStep::Stdio,
        5 => SetupStep::Exec,
        6 => SetupStep::Terminal,
        _ => return Err(io::Error::from_raw_os_error(libc::EPROTO)),
    };
    Ok(SpawnError {
        error: io::Error::from_raw_os_error(i32::from_ne_bytes(errno)),
        step: Some(step),
    })
}

/// Called before argument interpretation in the generated image and shipped helper.
pub(crate) fn enter() -> ! {
    let fd = 3;
    // SAFETY: authenticate the private socket before consuming any operands.
    if exec_custody::check_parent(fd).is_err() {
        unsafe { libc::_exit(127) };
    }
    let mut socket = unsafe { UnixStream::from_raw_fd(fd) };
    let failed = |socket: &mut UnixStream, step: SetupStep, error: io::Error| -> ! {
        let _ = socket.write_all(&[step as u8]);
        let _ = socket.write_all(&error.raw_os_error().unwrap_or(libc::EIO).to_ne_bytes());
        unsafe { libc::_exit(127) };
    };
    // SAFETY: Darwin's process argument and environment arrays are writable
    // and null terminated. We replace pointers only within the original array.
    unsafe {
        if libc::fcntl(socket.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            failed(&mut socket, SetupStep::Stdio, io::Error::last_os_error());
        }
        let argv = *libc::_NSGetArgv();
        if *libc::_NSGetArgc() < 4 {
            failed(
                &mut socket,
                SetupStep::Exec,
                io::Error::from_raw_os_error(libc::EINVAL),
            );
        }
        let envp = *libc::_NSGetEnviron();
        let mut write = envp;
        let mut read = envp;
        while !(*read).is_null() {
            let ptr = *read;
            let name = CStr::from_ptr(ptr).to_bytes();
            if name.starts_with(ENV_SLOT) {
                let Some(eq) = name.iter().position(|&b| b == b'=') else {
                    failed(
                        &mut socket,
                        SetupStep::Exec,
                        io::Error::from_raw_os_error(libc::EINVAL),
                    );
                };
                let split = eq + 1;
                let len = name.len() - split;
                let value = ptr.add(split);
                if let Err(e) = socket.read_exact(std::slice::from_raw_parts_mut(value.cast(), len))
                {
                    failed(&mut socket, SetupStep::Exec, e);
                }
                *write = value;
                write = write.add(1);
            }
            read = read.add(1);
        }
        *write = std::ptr::null_mut();
        if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
            failed(&mut socket, SetupStep::Terminal, io::Error::last_os_error());
        }
        if socket.write_all(&[0]).is_err() {
            libc::_exit(127);
        }
        libc::execve(*argv.add(2), argv.add(3).cast(), envp.cast());
        failed(&mut socket, SetupStep::Exec, io::Error::last_os_error());
    }
}
