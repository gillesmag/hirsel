use crate::{Digest, Failure, Result};
use flate2::read::MultiGzDecoder;
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{AtFlags, Mode, OFlags, fchmod, mkdirat, openat, statat, symlinkat},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    cell::Cell,
    collections::BTreeMap,
    ffi::OsStr,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Component, Path, PathBuf},
};
use tar::{Archive, EntryType};

const RESERVED: [&str; 2] = [".install", "install-receipt.json"];
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
// At most one MiB of extended headers can describe one member. This also
// bounds the audited reader's allocation for GNU/PAX extension buffers.
const HEADERS_LIMIT: u64 = 1024 * 1024;
const BLOCK: u64 = 512;

#[derive(Clone, Copy)]
pub struct ArchiveLimits {
    pub compressed: u64,
    pub expanded: u64,
    pub member: u64,
    pub members: usize,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            compressed: 2 << 30,
            expanded: 8 << 30,
            member: 1 << 30,
            members: 500_000,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Member {
    pub path: PathBuf,
    #[serde(flatten)]
    pub kind: MemberKind,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MemberKind {
    Directory {
        #[serde(default, skip_serializing_if = "mode_is_zero")]
        group_other_write: u32,
    },
    File {
        executable: u32,
        sha256: Digest,
        #[serde(default, skip_serializing_if = "mode_is_zero")]
        group_other_write: u32,
    },
    Symlink {
        target: PathBuf,
    },
}

fn mode_is_zero(mode: &u32) -> bool {
    *mode == 0
}

pub fn verify_archive(file: &mut File, expected: Digest, limits: ArchiveLimits) -> Result<()> {
    let read_error = |error| Failure::filesystem("read compressed archive", error);
    let meta = file.metadata().map_err(read_error)?;
    if !meta.is_file() {
        return Err(Failure::integrity("archive must be a regular file"));
    }
    if meta.len() > limits.compressed {
        return Err(Failure::integrity(
            "compressed archive exceeds its byte limit",
        ));
    }
    file.rewind().map_err(read_error)?;
    let mut total = 0;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).map_err(read_error)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limits.compressed {
            return Err(Failure::integrity(
                "compressed archive exceeds its byte limit",
            ));
        }
        hash.update(&buffer[..n]);
    }
    if total != meta.len() || Digest::finish(hash) != expected {
        return Err(Failure::integrity("compressed archive checksum mismatch"));
    }
    file.rewind().map_err(read_error)
}

/// Verify the same private archive descriptor used for admission. Create a
/// fresh stage relative to the caller's protected directory descriptor. The
/// caller owns the stage name and any cleanup after failure.
pub fn extract(
    file: &mut File,
    expected: Digest,
    stage_parent: &impl AsFd,
    stage_name: &OsStr,
    limits: ArchiveLimits,
) -> Result<Vec<Member>> {
    if Path::new(stage_name).file_name() != Some(stage_name) {
        return Err(Failure::input(
            "stage",
            "stage name must be one directory component",
        ));
    }
    verify_archive(file, expected, limits)?;
    mkdirat(stage_parent, stage_name, Mode::from_bits_truncate(0o700)).map_err(stage_error)?;
    let root = openat(stage_parent, stage_name, DIR_FLAGS, Mode::empty()).map_err(stage_error)?;
    let position = Cell::new(0);
    let header_end = Cell::new(HEADERS_LIMIT);
    let mut archive = Archive::new(Expanded {
        decoder: MultiGzDecoder::new(file.take(limits.compressed.saturating_add(1))),
        position: &position,
        header_end: &header_end,
        limit: limits.expanded,
    });
    let mut tree = Tree {
        root,
        members: BTreeMap::new(),
        limit: limits.members,
        path_bytes: 0,
        path_limit: limits.expanded,
    };
    let mut root_entry = false;
    let mut entries = archive.entries().map_err(invalid_tar)?;
    loop {
        header_end.set(position.get().saturating_add(HEADERS_LIMIT));
        let Some(entry) = entries.next() else { break };
        header_end.set(u64::MAX);
        let mut entry = entry.map_err(invalid_tar)?;
        let path = normalize(&entry.path().map_err(invalid_tar)?)?;
        let kind = entry.header().entry_type();
        let size = entry.size();
        if !kind.is_file() && size != 0 {
            return Err(Failure::integrity("non-file archive member has a payload"));
        }
        if path.as_os_str().is_empty() {
            if kind != EntryType::Directory || std::mem::replace(&mut root_entry, true) {
                return Err(Failure::integrity(
                    "invalid or duplicate archive root member",
                ));
            }
            continue;
        }
        if size > limits.member {
            return Err(Failure::integrity("archive member exceeds its byte limit"));
        }
        if entry
            .pax_extensions()
            .map_err(invalid_tar)?
            .is_some_and(|mut extensions| {
                extensions.any(|field| {
                    field.map_or(true, |field| field.key_bytes().starts_with(b"GNU.sparse."))
                })
            })
        {
            return Err(Failure::integrity("invalid or sparse PAX member"));
        }
        let parent = tree.directory(path.parent().unwrap_or(Path::new("")))?;
        let name = path.file_name().expect("nonempty normalized member");
        let member = match kind {
            EntryType::Directory => {
                let kind = MemberKind::Directory {
                    group_other_write: entry.header().mode().map_err(invalid_tar)? & 0o022,
                };
                match tree.members.get_mut(&path) {
                    Some(record) if !record.explicit => {
                        record.kind = kind;
                        record.explicit = true;
                        continue;
                    }
                    Some(_) => return Err(collision()),
                    None => mkdirat(&parent, name, Mode::from_bits_truncate(0o755))
                        .map_err(member_error)?,
                }
                kind
            }
            EntryType::Regular => {
                let mode = entry.header().mode().map_err(invalid_tar)?;
                let executable = mode & 0o111;
                let fd = openat(
                    &parent,
                    name,
                    OFlags::WRONLY
                        | OFlags::CREATE
                        | OFlags::EXCL
                        | OFlags::NOFOLLOW
                        | OFlags::CLOEXEC,
                    Mode::from_bits_truncate(0o600),
                )
                .map_err(member_error)?;
                let sha256 = extract_file(&mut entry, File::from(fd), size, executable)?;
                MemberKind::File {
                    executable,
                    sha256,
                    group_other_write: mode & 0o022,
                }
            }
            EntryType::Symlink => {
                let target = entry
                    .link_name()
                    .map_err(invalid_tar)?
                    .ok_or_else(|| Failure::integrity("missing symbolic link target"))?
                    .into_owned();
                MemberKind::Symlink { target }
            }
            _ => return Err(Failure::integrity("unsupported archive member type")),
        };
        tree.insert(path, member, true)?;
    }
    header_end.set(u64::MAX);
    finish_tar(archive.into_inner(), &position)?;
    tree.finish()
}

fn invalid_tar(error: io::Error) -> Failure {
    Failure::integrity(format!("invalid toolchain archive: {error}"))
}

fn collision() -> Failure {
    Failure::integrity("duplicate or colliding archive member")
}

fn stage_error(error: Errno) -> Failure {
    Failure::filesystem("create or open extraction stage", error.into())
}

fn member_error(error: Errno) -> Failure {
    match error {
        Errno::EXIST | Errno::LOOP | Errno::NOTDIR => collision(),
        _ => Failure::filesystem("create archive member", error.into()),
    }
}

fn normalize(path: &Path) -> Result<PathBuf> {
    let text = path
        .to_str()
        .ok_or_else(|| Failure::integrity("non-UTF-8 archive path"))?;
    if text.is_empty() || text.contains('\0') {
        return Err(Failure::integrity("empty or invalid archive path"));
    }
    let mut output = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => output.push(name),
            Component::CurDir => {}
            _ => return Err(Failure::integrity("absolute or traversing archive path")),
        }
    }
    if output.iter().next().is_some_and(|first| {
        RESERVED
            .iter()
            .any(|reserved| first.eq_ignore_ascii_case(reserved))
    }) {
        return Err(Failure::integrity(
            "archive contains a reserved installer path",
        ));
    }
    Ok(output)
}

struct Expanded<'a, R> {
    decoder: MultiGzDecoder<R>,
    position: &'a Cell<u64>,
    header_end: &'a Cell<u64>,
    limit: u64,
}

impl<R: Read> Read for Expanded<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let start = self.position.get();
        let end = self.limit.min(self.header_end.get());
        let allowance = end.saturating_sub(start).saturating_add(1);
        let amount = buffer
            .len()
            .min(usize::try_from(allowance).unwrap_or(usize::MAX));
        let n = self.decoder.read(&mut buffer[..amount])?;
        let next = start + n as u64;
        if next > end {
            let message = if next > self.limit {
                "expanded archive exceeds its byte limit"
            } else {
                "archive member headers exceed their byte limit"
            };
            return Err(io::Error::new(io::ErrorKind::InvalidData, message));
        }
        self.position.set(next);
        Ok(n)
    }
}

fn finish_tar(mut source: impl Read, position: &Cell<u64>) -> Result<()> {
    let start = position.get();
    let mut buffer = [0; 8 * 1024];
    loop {
        let n = source.read(&mut buffer).map_err(invalid_tar)?;
        if n == 0 {
            break;
        }
        if buffer[..n].iter().any(|&byte| byte != 0) {
            return Err(Failure::integrity("unexpected data after tar end marker"));
        }
    }
    let padding = position.get() - start;
    if padding < BLOCK || !padding.is_multiple_of(BLOCK) {
        return Err(Failure::integrity("missing or truncated tar end marker"));
    }
    Ok(())
}

fn extract_file(
    mut entry: impl Read,
    mut file: File,
    size: u64,
    executable: u32,
) -> Result<Digest> {
    let mut buffer = [0; 64 * 1024];
    let mut hash = Sha256::new();
    let mut bytes = 0;
    loop {
        let n = entry.read(&mut buffer).map_err(invalid_tar)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        file.write_all(&buffer[..n])
            .map_err(|error| Failure::filesystem("write staged file", error))?;
        hash.update(&buffer[..n]);
    }
    if bytes != size {
        return Err(Failure::integrity("truncated archive member"));
    }
    fchmod(
        &file,
        Mode::from_raw_mode((0o644 | executable) as rustix::fs::RawMode),
    )
    .map_err(member_error)?;
    Ok(Digest::finish(hash))
}

struct Record {
    kind: MemberKind,
    explicit: bool,
}

struct Tree {
    root: OwnedFd,
    members: BTreeMap<PathBuf, Record>,
    limit: usize,
    path_bytes: u64,
    path_limit: u64,
}

impl Tree {
    fn insert(&mut self, path: PathBuf, kind: MemberKind, explicit: bool) -> Result<()> {
        if self.members.len() >= self.limit {
            return Err(Failure::integrity("archive exceeds its member count limit"));
        }
        // Charge implicit directories too: their full paths are repeated in the
        // inventory even when tar needs only one header for a deep member.
        let link_bytes = match &kind {
            MemberKind::Symlink { target } => target.as_os_str().len() as u64,
            _ => 0,
        };
        self.path_bytes = self
            .path_bytes
            .saturating_add(path.as_os_str().len() as u64)
            .saturating_add(link_bytes);
        if self.path_bytes > self.path_limit {
            return Err(Failure::integrity(
                "archive inventory paths exceed the expanded byte limit",
            ));
        }
        match self.members.entry(path) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(Record { kind, explicit });
                Ok(())
            }
            std::collections::btree_map::Entry::Occupied(_) => Err(collision()),
        }
    }

    fn directory(&mut self, path: &Path) -> Result<OwnedFd> {
        let mut directory = self
            .root
            .try_clone()
            .map_err(|error| Failure::filesystem("open stage directory", error))?;
        let mut relative = PathBuf::new();
        for part in path.iter() {
            relative.push(part);
            match self.members.get(&relative) {
                Some(Record {
                    kind: MemberKind::Directory { .. },
                    ..
                }) => {}
                Some(_) => return Err(collision()),
                None => {
                    mkdirat(&directory, part, Mode::from_bits_truncate(0o755))
                        .map_err(member_error)?;
                    self.insert(
                        relative.clone(),
                        MemberKind::Directory {
                            group_other_write: 0,
                        },
                        false,
                    )?;
                }
            }
            directory = openat(&directory, part, DIR_FLAGS, Mode::empty()).map_err(member_error)?;
        }
        Ok(directory)
    }

    fn finish(self) -> Result<Vec<Member>> {
        for (path, record) in &self.members {
            if let MemberKind::Symlink { target } = &record.kind {
                let mut parent = self
                    .root
                    .try_clone()
                    .map_err(|error| Failure::filesystem("open stage directory", error))?;
                let dir = path.parent().expect("admitted link has a parent");
                for component in dir.iter() {
                    parent = openat(&parent, component, DIR_FLAGS, Mode::empty())
                        .map_err(member_error)?;
                }
                self.resolve_link(dir, target)?;
                symlinkat(
                    target,
                    &parent,
                    path.file_name().expect("admitted link has a name"),
                )
                .map_err(member_error)?;
            }
        }
        // Detect filesystem aliases of reserved names on the actual volume.
        for name in RESERVED {
            match statat(&self.root, name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => {}
                Ok(_) => {
                    return Err(Failure::integrity(
                        "archive collides with a reserved installer path",
                    ));
                }
                Err(error) => return Err(member_error(error)),
            }
        }
        Ok(self
            .members
            .into_iter()
            .map(|(path, record)| Member {
                path,
                kind: record.kind,
            })
            .collect())
    }

    fn resolve_link(&self, parent: &Path, target: &Path) -> Result<()> {
        let invalid =
            || Failure::integrity("archive symlink does not resolve directly to an admitted file");
        let text = target
            .to_str()
            .filter(|text| !text.is_empty() && !text.contains('\0') && !text.starts_with('/'))
            .ok_or_else(invalid)?;
        let mut resolved = parent.to_owned();
        let mut steps = text.split('/').peekable();
        while let Some(step) = steps.next() {
            match step {
                "." | "" => {}
                ".." if resolved.pop() => {}
                ".." => return Err(invalid()),
                name => resolved.push(name),
            }
            let kind = self.members.get(&resolved).map(|record| &record.kind);
            if steps.peek().is_some() {
                if !resolved.as_os_str().is_empty()
                    && !matches!(kind, Some(MemberKind::Directory { .. }))
                {
                    return Err(invalid());
                }
            } else if !matches!(kind, Some(MemberKind::File { .. })) {
                return Err(invalid());
            }
        }
        Ok(())
    }
}
