use std::{
    fs, io,
    os::{
        fd::{AsRawFd, BorrowedFd},
        unix::ffi::OsStrExt,
    },
};

/// Identifies a Windows-backed WSL mount from an open directory descriptor.
/// The ext4, XFS, and tmpfs filesystem magics need no procfs lookup.
pub fn windows_backed(directory: BorrowedFd<'_>) -> io::Result<Option<&'static str>> {
    let fd = directory.as_raw_fd();
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: fd stays open and fstatfs initializes stat on success.
    if unsafe { libc::fstatfs(fd, stat.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fstatfs succeeded.
    if matches!(
        unsafe { stat.assume_init() }.f_type,
        libc::EXT4_SUPER_MAGIC | libc::XFS_SUPER_MAGIC | libc::TMPFS_MAGIC
    ) {
        return Ok(None);
    }

    // 9p can report the server's filesystem magic. The mount record supplies
    // both the Linux mount type and the Windows-specific server information.
    let Ok(info) = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")) else {
        return Ok(None);
    };
    let Some(id) = info.lines().find_map(|line| line.strip_prefix("mnt_id:")) else {
        return Ok(None);
    };
    let Ok(mounts) = fs::read("/proc/self/mountinfo") else {
        return Ok(None);
    };
    Ok(classify(&mounts, id.trim().as_bytes(), |tag| {
        let tag = std::str::from_utf8(tag).expect("ASCII GUID");
        fs::read_link(format!("/run/wsl/virtiofs/{tag}"))
            .is_ok_and(|source| windows_path(source.as_os_str().as_bytes()))
    }))
}

fn drive_path(path: &[u8]) -> bool {
    matches!(path, [letter, b':', ..] if letter.is_ascii_alphabetic())
}

fn windows_path(path: &[u8]) -> bool {
    drive_path(path) || path.starts_with(br"\\")
}

fn guid(tag: &[u8]) -> bool {
    let tag = tag
        .strip_prefix(b"{")
        .and_then(|tag| tag.strip_suffix(b"}"))
        .unwrap_or(tag);
    tag.len() == 36
        && tag.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

fn classify(
    mounts: &[u8],
    id: &[u8],
    mapped_share: impl FnOnce(&[u8]) -> bool,
) -> Option<&'static str> {
    let mut row = mounts
        .split(|&byte| byte == b'\n')
        .map(|line| line.split(|&byte| byte == b' '))
        .find_map(|mut row| (row.next()? == id).then_some(row))?;
    let root = row.nth(2)?;
    row.find(|&field| field == b"-")?;
    let kind = row.next()?;
    let source = row.next()?;
    let options = row.next()?;
    match kind {
        b"drvfs" => Some("drvfs"),
        b"9p"
            if options.split(|&byte| byte == b',').any(|option| {
                let Some(name) = option.strip_prefix(b"aname=drvfs;") else {
                    return false;
                };
                name.split(|&byte| byte == b';').any(|field| {
                    field
                        .strip_prefix(b"path=")
                        .is_some_and(|path| drive_path(path) || path.starts_with(br"UNC\"))
                })
            }) =>
        {
            Some("9p")
        }
        b"virtiofs" => {
            // WSL uses drive-letter tags and GUID tags. Aggregate shares have
            // the GUID in mountinfo's root, including on binds of subdirectories.
            let drive = [b"drvfsa".as_slice(), b"drvfs"].into_iter().any(|prefix| {
                matches!(source.strip_prefix(prefix), Some([letter]) if letter.is_ascii_uppercase())
            });
            let share = if matches!(source, b"drvfs" | b"drvfsa") {
                if root == b"/" {
                    return Some("virtiofs");
                }
                root.split(|&byte| byte == b'/').nth(1)?
            } else {
                source
            };
            (drive || (guid(share) && mapped_share(share))).then_some("virtiofs")
        }
        _ => None,
    }
}

#[cfg(feature = "unit-check")]
#[path = "wsl_mount_laws.rs"]
mod laws;
#[cfg(feature = "unit-check")]
pub use laws::check_mount_records;
