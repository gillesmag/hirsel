//! Net's host seam: the socket, confined-path and executable-image mechanisms
//! that differ between host kernels, with one provider per host OS chosen at
//! compile time. Readiness has its own seam in `reactor`.

#[cfg(target_vendor = "apple")]
mod darwin;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_vendor = "apple")]
use darwin as provider;
#[cfg(target_os = "linux")]
use linux as provider;

/// The target this runtime runs on (EXEC-2 install records).
pub use provider::HOST_TARGET;
pub(crate) use provider::RIGHTS_FLAGS;
/// Suppress SIGPIPE on hosts that configure it per pipe descriptor.
pub use provider::prepare_pipe_write;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) use provider::{image, unix as native_unix};

/// The real path of `file`, which was opened by `name`.
pub(crate) fn real_path(
    file: &std::fs::File,
    name: &std::path::Path,
) -> std::io::Result<std::ffi::CString> {
    #[cfg(target_vendor = "apple")]
    {
        let _ = name;
        darwin::path::real_path(file)
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let _ = file;
        let real = std::fs::canonicalize(name)?;
        std::ffi::CString::new(real.as_os_str().as_bytes()).map_err(std::io::Error::from)
    }
}

#[cfg(target_vendor = "apple")]
use darwin::path::open_beneath;
#[cfg(target_os = "linux")]
use linux::unix::open_beneath;

#[path = "unix_api.rs"]
pub mod unix;

pub mod ingress;

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) mod exec_image;
pub mod exec_api {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub use super::exec_image::{ImagePin, PinnedImage, PinnedProfile};
}

/// The macOS provider's pinned Unix connect (`freeze`), which the runtime's
/// Darwin provider also uses for send-to; empty on Linux, whose runtime
/// resolves to the socket itself.
pub mod pinned {
    #[cfg(target_os = "macos")]
    pub use super::darwin::unix::{Frozen, freeze, socket_identity};
}

/// Shared macOS `posix_spawn` action and attribute ownership used by the
/// launcher and Exec provider; empty on non-macOS targets.
pub mod darwin_spawn {
    #[cfg(target_os = "macos")]
    pub use super::darwin::spawn::{Actions, Attributes, spawn};
}

/// A pipe whose ends are close-on-exec from creation.
pub fn blocking_secret_rights_pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)>
{
    let (read, write) = provider::cloexec_pipe()?;
    prepare_pipe_write(&write)?;
    Ok((read, write))
}

/// A close-on-exec pipe whose read end goes to the child and whose write end stays nonblocking.
pub fn secret_rights_pipe() -> std::io::Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd)> {
    use std::os::fd::AsRawFd;
    let (read, write) = blocking_secret_rights_pipe()?;
    // SAFETY: this changes only the fresh pipe's write end.
    checked(unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) })?;
    Ok((read, write))
}

pub(crate) fn checked(result: i32) -> std::io::Result<i32> {
    if result < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod pipe_laws {
    use std::{fs, os::fd::AsRawFd, sync::Barrier};

    #[test]
    fn secret_rights_pipe_is_created_close_on_exec() {
        const SIBLING: &str = "HIRSEL_TEST_RIGHTS_PIPE_SIBLING";
        if std::env::var_os(SIBLING).is_some() {
            for entry in fs::read_dir("/proc/self/fd").unwrap().flatten() {
                if let Ok(target) = fs::read_link(entry.path())
                    && target.as_os_str().as_encoded_bytes().starts_with(b"pipe:")
                {
                    println!("{}", target.display());
                }
            }
            return;
        }
        let current = std::thread::current();
        let test = current.name().unwrap();
        if hirsel_test_platform::process::run_isolated(test) {
            return;
        }

        // Only pipe2 with O_CLOEXEC may create an anonymous pipe in this process.
        // This checks the creation contract without relying on reproducing a race.
        let insn = |code: u32, jt, jf, k| libc::sock_filter {
            code: code as u16,
            jt,
            jf,
            k,
        };
        let load = libc::BPF_LD | libc::BPF_W | libc::BPF_ABS;
        let equal = libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K;
        let ret = libc::BPF_RET | libc::BPF_K;
        let filter = [
            insn(load, 0, 0, 0),
            insn(equal, 3, 0, libc::SYS_pipe as u32),
            insn(equal, 0, 3, libc::SYS_pipe2 as u32),
            insn(load, 0, 0, 24), // seccomp_data.args[1] on little-endian Linux.
            insn(
                libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K,
                1,
                0,
                libc::O_CLOEXEC as u32,
            ),
            insn(ret, 0, 0, libc::SECCOMP_RET_ERRNO | libc::EPERM as u32),
            insn(ret, 0, 0, libc::SECCOMP_RET_ALLOW),
        ];
        let program = libc::sock_fprog {
            len: filter.len() as u16,
            filter: filter.as_ptr().cast_mut(),
        };
        // SAFETY: the kernel copies the filter into this test process.
        unsafe {
            super::checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)).unwrap();
            super::checked(libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &program,
            ))
            .unwrap();
        }

        let first = super::secret_rights_pipe().unwrap();
        let start = Barrier::new(2);
        let (pipes, output) = std::thread::scope(|scope| {
            let creating = scope.spawn(|| {
                start.wait();
                (0..64)
                    .map(|_| super::secret_rights_pipe().unwrap())
                    .collect::<Vec<_>>()
            });
            let mut sibling = hirsel_test_platform::process::command();
            sibling
                .args(["--exact", test, "--nocapture"])
                .env(SIBLING, "1");
            start.wait();
            let output = sibling.output().unwrap();
            (creating.join().unwrap(), output)
        });
        hirsel_test_platform::process::assert_exact_pass(test, &output);
        let stdout = std::str::from_utf8(&output.stdout).unwrap();
        for (reader, writer) in std::iter::once(first).chain(pipes) {
            for end in [&reader, &writer] {
                let pipe = fs::read_link(format!("/proc/self/fd/{}", end.as_raw_fd())).unwrap();
                assert!(!stdout.lines().any(|line| line == pipe.to_str().unwrap()));
            }
        }
    }
}
pub mod external_wire;
