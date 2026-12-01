//! The secret rights of one process (docs/spec/launch.md "Secret rights"): the record both
//! ends agree on and the launcher's half. The launcher writes every right into a pipe
//! before it starts the child and passes only the read end, so the bytes are in no
//! argument, environment value or file.
use std::{io, os::fd::OwnedFd};
use zeroize::Zeroizing;

pub const VERSION: u8 = 1;
/// `PPID:FD`, set only for a child the launcher gave secret rights.
pub const SECRET_RIGHTS_ENV: &str = "HIRSEL_SECRET_RIGHTS";
/// One pipe buffer: the launcher writes the whole descriptor before the child exists.
pub const MAX_LEN: usize = 65536;

/// The value of `SECRET_RIGHTS_ENV` for a child started by `parent` with the descriptor at `fd`.
pub fn designation(parent: i32, fd: i32) -> String {
    format!("{parent}:{fd}")
}

/// One right: what the secret is for, the policy the runtime holds it under, and its bytes.
pub struct SecretRight {
    pub label: u64,
    pub policy: String,
    pub material: Zeroizing<Vec<u8>>,
}

/// The label of a numbered member of a set: the set in the high word.
pub const fn label(set: u32, number: u32) -> u64 {
    (set as u64) << 32 | number as u64
}

/// Label set of the host's edge KEK generations; the number is the generation.
pub const EDGE_KEK: u32 = 1;
/// Label set of the host's DNS provider credentials; the number is the provider's
/// position in `host.edge.dns`.
pub const EDGE_DNS: u32 = 2;

/// The descriptor: the version, then per right the label, the policy text under a `u16`
/// length and the bytes under a `u32` length, every integer little-endian.
pub fn encode(rights: &[SecretRight]) -> io::Result<Zeroizing<Vec<u8>>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "secret rights do not fit");
    let mut out = Zeroizing::new(Vec::with_capacity(MAX_LEN));
    out.push(VERSION);
    for right in rights {
        let policy = u16::try_from(right.policy.len()).map_err(|_| invalid())?;
        let material = u32::try_from(right.material.len()).map_err(|_| invalid())?;
        if material == 0 || out.len() + 14 + right.policy.len() + right.material.len() > MAX_LEN {
            return Err(invalid());
        }
        out.extend_from_slice(&right.label.to_le_bytes());
        out.extend_from_slice(&policy.to_le_bytes());
        out.extend_from_slice(right.policy.as_bytes());
        out.extend_from_slice(&material.to_le_bytes());
        out.extend_from_slice(&right.material);
    }
    Ok(out)
}

/// Every right of a whole descriptor, or none when any byte of it is not a record.
pub fn decode(mut bytes: &[u8]) -> Option<Vec<SecretRight>> {
    fn take<'a>(bytes: &mut &'a [u8], len: usize) -> Option<&'a [u8]> {
        let (head, rest) = bytes.split_at_checked(len)?;
        *bytes = rest;
        Some(head)
    }
    if take(&mut bytes, 1)? != [VERSION] {
        return None;
    }
    let mut rights = Vec::new();
    while !bytes.is_empty() {
        let label = u64::from_le_bytes(take(&mut bytes, 8)?.try_into().ok()?);
        let len = u16::from_le_bytes(take(&mut bytes, 2)?.try_into().ok()?);
        let policy = std::str::from_utf8(take(&mut bytes, len.into())?).ok()?;
        let len = u32::from_le_bytes(take(&mut bytes, 4)?.try_into().ok()?);
        let material = take(&mut bytes, usize::try_from(len).ok()?)?;
        if material.is_empty() {
            return None;
        }
        rights.push(SecretRight {
            label,
            policy: policy.to_owned(),
            material: Zeroizing::new(material.to_vec()),
        });
    }
    Some(rights)
}

/// The read end of a pipe that holds the whole descriptor and has no writer left.
#[cfg(unix)]
pub fn pipe(rights: &[SecretRight]) -> io::Result<OwnedFd> {
    use std::{io::Write, os::fd::FromRawFd};
    let bytes = encode(rights)?;
    let mut fds = [0; 2];
    // SAFETY: pipe initializes two descriptors, owned below.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: both descriptors are fresh and owned here.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    for fd in [&read, &write] {
        use std::os::fd::AsRawFd;
        // SAFETY: fcntl only marks an owned descriptor.
        if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    std::fs::File::from(write).write_all(&bytes)?;
    Ok(read)
}
