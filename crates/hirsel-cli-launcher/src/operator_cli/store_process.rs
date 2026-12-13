use crate::sealed_store::{
    STORE_BACKUP_CHECKPOINT, STORE_BACKUP_CHECKPOINT_LEN, STORE_BACKUP_OPENER_LEN, Vault,
    refused_detail, store_backup_opener_name,
};
use hirsel_core_ids::launch::FIRST_INHERITED_FD;
use hirsel_core_net::secret_rights::{self, BUCKET_TOOL_CRED, ENTRY_SECRET, SecretRight};
use std::{
    fs::File,
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Child, Command, Stdio},
};
use zeroize::Zeroizing;

pub fn command(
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

pub(crate) fn command_for(helper: &Path, source: &File, destination: &File) -> io::Result<Command> {
    with_descriptors(helper, [source, destination])
}

pub(crate) fn desk_command(source: &File) -> Result<Command, Box<dyn std::error::Error>> {
    Ok(desk_command_for(&super::installed("store_desk")?, source)?)
}

pub fn desk_command_for(helper: &Path, source: &File) -> io::Result<Command> {
    with_descriptors(helper, [source])
}

pub(crate) fn retain_command(helper: &Path, store: &File) -> io::Result<Command> {
    with_descriptors(helper, [store])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackupRight {
    Seal,
    Open { epoch: u64 },
}

pub(crate) struct SecretPipe {
    write: io::PipeWriter,
    rights: Vec<SecretRight>,
}

impl SecretPipe {
    pub(crate) fn add(&mut self, right: SecretRight) {
        self.rights.push(right);
    }

    fn encode(self) -> io::Result<(io::PipeWriter, secret_rights::Encoded)> {
        Ok((self.write, secret_rights::encode(&self.rights)?))
    }
}

pub(crate) fn spawn_with_rights(
    mut command: Command,
    pipe: Option<SecretPipe>,
) -> io::Result<Child> {
    let delivery = pipe.map(SecretPipe::encode).transpose()?;
    let mut child = command.spawn()?;
    // Drop the extra read end before delivery so a startup refusal closes the pipe.
    drop(command);
    if let Some((mut writer, bytes)) = delivery {
        match writer.write_all(&bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
            Err(error) => {
                drop(writer);
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    }
    Ok(child)
}

pub(crate) const BUCKET_TOOL_RIGHTS: i32 = FIRST_INHERITED_FD + 2;

pub(crate) fn bucket_right(number: u32, document: Zeroizing<Vec<u8>>) -> SecretRight {
    SecretRight {
        label: secret_rights::label(BUCKET_TOOL_CRED, number),
        policy: "kdf".into(),
        material: document,
    }
}

pub(crate) fn attach_rights(
    command: &mut Command,
    slot: i32,
    rights: Vec<SecretRight>,
) -> io::Result<SecretPipe> {
    if rights
        .iter()
        .any(|right| right.label >> 32 == u64::from(BUCKET_TOOL_CRED))
        && is_recording_or_replaying()
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "bucket credentials require a live run",
        ));
    }
    let (reader, write) = secret_rights::blocking_pipe()?;
    let read = crate::launcher::duplicate_from(reader.as_raw_fd(), (slot + 1).max(16))?;
    drop(reader);
    command.env(
        secret_rights::SECRET_RIGHTS_ENV,
        secret_rights::designation(std::process::id() as i32, slot),
    );
    // SAFETY: Only async-signal-safe dup2 runs between fork and exec; the closure
    // owns `read` (opened with FD_CLOEXEC above the launch slots) until the command drops.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(read.as_raw_fd(), slot) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(SecretPipe {
        write: write.into(),
        rights,
    })
}

pub(crate) fn is_recording_or_replaying() -> bool {
    std::env::var_os("HIRSEL_RECORD").is_some()
        || std::env::var_os("HIRSEL_RECORD_ID").is_some()
        || std::env::var_os("HIRSEL_REPLAY").is_some()
}

pub(crate) fn resolve_backup_right(vault: &Vault, right: BackupRight) -> io::Result<SecretRight> {
    let (name, policy, expected_len) = match right {
        BackupRight::Seal => (
            STORE_BACKUP_CHECKPOINT.to_owned(),
            "sign(ed25519)",
            STORE_BACKUP_CHECKPOINT_LEN,
        ),
        BackupRight::Open { epoch } => (
            store_backup_opener_name(epoch),
            "store_restore",
            STORE_BACKUP_OPENER_LEN,
        ),
    };
    let material = vault.resolve(&name)?;
    if material.len() != expected_len {
        return Err(refused_detail(format!(
            "{name}: expected {expected_len} bytes, found {}",
            material.len()
        )));
    }
    Ok(SecretRight {
        label: secret_rights::label(ENTRY_SECRET, 0),
        policy: policy.into(),
        material,
    })
}

pub(crate) fn attach_backup_right(
    command: &mut Command,
    slot: i32,
    vault: &Vault,
    right: BackupRight,
    recorded_or_replayed: bool,
) -> io::Result<Option<SecretPipe>> {
    command.env_remove(secret_rights::SECRET_RIGHTS_ENV);
    if recorded_or_replayed || is_recording_or_replaying() {
        return Ok(None);
    }
    let resolved = resolve_backup_right(vault, right)?;
    attach_rights(command, slot, vec![resolved]).map(Some)
}

pub(crate) fn keyed_command_for<const N: usize>(
    helper: &Path,
    directories: [&File; N],
    vault: &Vault,
    right: BackupRight,
    recorded_or_replayed: bool,
) -> io::Result<(Command, Option<SecretPipe>)> {
    let mut command = with_descriptors(helper, directories)?;
    let slot = FIRST_INHERITED_FD + N as i32;
    let pipe = attach_backup_right(&mut command, slot, vault, right, recorded_or_replayed)?;
    Ok((command, pipe))
}

pub(crate) fn store_seal_command(
    source: &File,
    destination: &File,
    custody: &Path,
    recorded_or_replayed: bool,
) -> Result<(Command, Option<SecretPipe>), Box<dyn std::error::Error>> {
    Ok(keyed_command_for(
        &super::installed("store_seal")?,
        [source, destination],
        &Vault::at(custody),
        BackupRight::Seal,
        recorded_or_replayed,
    )?)
}

pub(crate) fn store_open_command(
    source: &File,
    destination: &File,
    ledger: &File,
    staging: &File,
    custody: &Path,
    epoch: u64,
    recorded_or_replayed: bool,
) -> Result<(Command, Option<SecretPipe>), Box<dyn std::error::Error>> {
    Ok(keyed_command_for(
        &super::installed("store_open")?,
        [source, destination, ledger, staging],
        &Vault::at(custody),
        BackupRight::Open { epoch },
        recorded_or_replayed,
    )?)
}

pub(crate) fn bucket_open_command(
    source: &File,
    work: &File,
    ledger: &File,
    staging: &File,
    custody: &Path,
    epoch: u64,
    recorded_or_replayed: bool,
) -> Result<(Command, Option<SecretPipe>), Box<dyn std::error::Error>> {
    Ok(keyed_command_for(
        &super::installed("bucket_open")?,
        [source, work, ledger, staging],
        &Vault::at(custody),
        BackupRight::Open { epoch },
        recorded_or_replayed,
    )?)
}

fn with_descriptors<const N: usize>(helper: &Path, directories: [&File; N]) -> io::Result<Command> {
    let mut command = crate::child_env::command(helper, crate::child_env::Kind::Helper);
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
