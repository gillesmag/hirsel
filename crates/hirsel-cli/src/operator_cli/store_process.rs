//! Starting an installed Store helper: its pre-opened directories in the
//! inherited slots, and the launcher services its launch section declares,
//! as `hirsel run` gives them (launch.md "Launcher services").
use hirsel_core_ids::launch::FIRST_INHERITED_FD;
use std::{
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn command(
    helper: &str,
    source: &File,
    destination: &File,
) -> Result<Command, Box<dyn std::error::Error>> {
    Ok(command_for(
        &super::installed(helper)?,
        source,
        destination,
    )?)
}

/// `source` and `destination` in the first two inherited slots.
pub(crate) fn command_for(helper: &Path, source: &File, destination: &File) -> io::Result<Command> {
    with_descriptors(helper, [source, destination])
}

/// The Store desk's Directory source: `source`, opened read-only, in the first inherited slot,
/// which the helper's grant names ReadOnlyDir.
pub(crate) fn desk_command(source: &File) -> Result<Command, Box<dyn std::error::Error>> {
    Ok(desk_command_for(&super::installed("store_desk")?, source)?)
}

/// The `store_desk` helper at `helper` over the Directory `source`, granted read-only at fd 8.
pub(crate) fn desk_command_for(helper: &Path, source: &File) -> io::Result<Command> {
    with_descriptors(helper, [source])
}

/// `store` in the first inherited slot.
pub(crate) fn retain_command(helper: &Path, store: &File) -> io::Result<Command> {
    with_descriptors(helper, [store])
}

pub(crate) fn hide_credentials(command: &mut Command) {
    command.env_remove("HIRSEL_TAPE_KEY_FILE");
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
}

fn with_descriptors<const N: usize>(helper: &Path, directories: [&File; N]) -> io::Result<Command> {
    let mut command = Command::new(helper);
    hide_credentials(&mut command);
    command.stdin(Stdio::null());
    // Above every slot, so neither the launcher's descriptors nor another
    // directory's slot overwrites a source before it is placed.
    let sources = directories
        .into_iter()
        .map(|directory| {
            // SAFETY: fcntl reads a descriptor `directory` keeps open.
            let fd = unsafe { libc::fcntl(directory.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 16) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: fcntl returned a new descriptor that nothing else owns.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        })
        .collect::<io::Result<Vec<_>>>()?;
    // The launcher's services first: they take descriptors below the slots.
    hirsel_launch::services(helper)?.direct(&mut command)?;
    // SAFETY: Only async-signal-safe descriptor operations run between fork and
    // exec. The closure owns the sources until Command has spawned its child.
    unsafe {
        command.pre_exec(move || {
            for (slot, fd) in (FIRST_INHERITED_FD..).zip(&sources) {
                if libc::dup2(fd.as_raw_fd(), slot) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    Ok(command)
}
