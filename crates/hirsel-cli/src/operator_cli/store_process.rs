//! Pre-opened source and destination grants for the installed Store helper.
use std::{
    fs::File,
    io,
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn command(
    helper: &str,
    source: &File,
    destination: &File,
) -> Result<Command, Box<dyn std::error::Error>> {
    Ok(command_for(&super::installed(helper)?, source, destination))
}

pub(crate) fn command_for(helper: &Path, source: &File, destination: &File) -> Command {
    with_descriptors(helper, 3, [source, destination])
}

pub(crate) fn retain_command(helper: &Path, store: &File) -> Command {
    with_descriptors(helper, hirsel_core_ids::launch::FIRST_INHERITED_FD, [store])
}

fn with_descriptors<const N: usize>(helper: &Path, first: i32, directories: [&File; N]) -> Command {
    let mut command = Command::new(helper);
    for role in [
        "HIRSEL_ARCHIVE_READ",
        "HIRSEL_ARCHIVE_HOLD",
        "HIRSEL_ARCHIVE_EXPIRY",
        "HIRSEL_RESTORE_BUCKET",
    ] {
        for field in ["ACCESS_KEY_ID", "SECRET_ACCESS_KEY", "SESSION_TOKEN"] {
            command.env_remove(format!("{role}_{field}"));
        }
    }
    command.stdin(Stdio::null());
    let fds = directories.map(AsRawFd::as_raw_fd);
    // SAFETY: Only async-signal-safe descriptor operations run between fork and exec.
    // Stage both before placing either on the potentially overlapping grant descriptors.
    unsafe {
        command.pre_exec(move || {
            let mut staged = [-1; N];
            for (slot, fd) in staged.iter_mut().zip(fds) {
                *slot = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10);
                if *slot < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for (i, fd) in staged.into_iter().enumerate() {
                if libc::dup2(fd, first + i as i32) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command
}
