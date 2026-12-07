//! A repository on this machine as a git source (GIT-1 `file://`): objects are read from its
//! object database, loose or packed, as the snapshot asks for them. Every object is hashed and
//! must have the id it was read by, as GIT-9 checks a fetched pack. No program runs and nothing
//! in the repository is written (GIT-4).

use super::Failure;
use super::hash::{Format, Oid, object_id};
use super::pack::{DEPTH_LIMIT, Kind, OBJECT_LIMIT, Objects, apply};
use std::collections::HashMap;
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const CACHE_LIMIT: usize = 64 << 20;

fn cause(text: impl Into<String>) -> Failure {
    Failure::Fetch(text.into())
}

fn read_failed(path: &Path, error: std::io::Error) -> Failure {
    cause(format!("cannot read {}: {error}", path.display()))
}

/// The repository a path is in: the top of its work tree (or the bare repository itself) and
/// the path below that top, `None` at the top.
pub fn locate(path: &Path) -> Result<(PathBuf, Option<String>), String> {
    let path = fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !path.is_dir() {
        return Err(format!("{} is not a directory", path.display()));
    }
    let mut top = path.as_path();
    loop {
        if git_dir(top).is_some() {
            break;
        }
        top = top
            .parent()
            .ok_or_else(|| format!("{} is not in a git repository", path.display()))?;
    }
    let below = path.strip_prefix(top).expect("an ancestor");
    let dir = (!below.as_os_str().is_empty())
        .then(|| {
            below
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{} is not UTF-8", below.display()))
        })
        .transpose()?;
    Ok((top.to_owned(), dir))
}

/// The git directory of the repository at `top`: `top/.git`, the directory a `.git` file names,
/// or `top` itself when it is a bare repository.
fn git_dir(top: &Path) -> Option<PathBuf> {
    let dot = top.join(".git");
    let metadata = fs::symlink_metadata(&dot).ok();
    match metadata {
        Some(metadata) if metadata.is_dir() => Some(dot),
        Some(metadata) if metadata.is_file() => {
            let text = fs::read_to_string(&dot).ok()?;
            let named = text.strip_prefix("gitdir:")?.trim();
            Some(top.join(named))
        }
        _ => (top.join("objects").is_dir() && top.join("HEAD").is_file()).then(|| top.to_owned()),
    }
}

/// The object directories of the repository at `top`: its own, then each alternate.
fn object_dirs(top: &Path) -> Result<Vec<PathBuf>, Failure> {
    let git =
        git_dir(top).ok_or_else(|| cause(format!("{} is not a git repository", top.display())))?;
    let common = match fs::read_to_string(git.join("commondir")) {
        Ok(text) => git.join(text.trim()),
        Err(_) => git,
    };
    let objects = common.join("objects");
    let mut dirs = vec![objects.clone()];
    if let Ok(text) = fs::read_to_string(objects.join("info/alternates")) {
        for line in text.lines().map(str::trim) {
            if !line.is_empty() && !line.starts_with('#') {
                dirs.push(objects.join(line));
            }
        }
    }
    Ok(dirs)
}

/// One pack of the repository: its file, and its index's sorted ids and entry offsets.
struct LocalPack {
    path: PathBuf,
    file: File,
    /// The end of the last entry: the file's length less its trailing checksum.
    end: u64,
    ids: Vec<u8>,
    offsets: Vec<u64>,
    /// Every entry offset, ascending, to bound an entry's compressed bytes.
    sorted: Vec<u64>,
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

impl LocalPack {
    /// Reads index version 2 at `idx` for the pack beside it.
    fn open(idx: &Path, format: Format) -> Result<Self, Failure> {
        let bad = || {
            cause(format!(
                "{} is not a pack index of version 2",
                idx.display()
            ))
        };
        let bytes = fs::read(idx).map_err(|error| read_failed(idx, error))?;
        if bytes.get(..8) != Some(b"\xfftOc\0\0\0\x02") {
            return Err(bad());
        }
        let count = be32(&bytes, 8 + 255 * 4).ok_or_else(bad)? as usize;
        let len = format.len();
        let ids_at = 8 + 256 * 4;
        let offsets_at = ids_at + count * (len + 4);
        let large_at = offsets_at + count * 4;
        let ids = bytes.get(ids_at..ids_at + count * len).ok_or_else(bad)?;
        let mut offsets = Vec::with_capacity(count);
        for index in 0..count {
            let small = be32(&bytes, offsets_at + index * 4).ok_or_else(bad)?;
            offsets.push(if small & 0x8000_0000 == 0 {
                u64::from(small)
            } else {
                let at = large_at + (small & 0x7fff_ffff) as usize * 8;
                u64::from_be_bytes(bytes.get(at..at + 8).ok_or_else(bad)?.try_into().unwrap())
            });
        }
        let path = idx.with_extension("pack");
        let file = File::open(&path).map_err(|error| read_failed(&path, error))?;
        let size = file
            .metadata()
            .map_err(|error| read_failed(&path, error))?
            .len();
        let end = size.checked_sub(len as u64).ok_or_else(bad)?;
        let mut sorted = offsets.clone();
        sorted.sort_unstable();
        Ok(Self {
            path,
            file,
            end,
            ids: ids.to_vec(),
            offsets,
            sorted,
        })
    }

    fn find(&self, id: &Oid) -> Option<u64> {
        let len = id.as_bytes().len();
        let count = self.offsets.len();
        let (mut low, mut high) = (0, count);
        while low < high {
            let mid = (low + high) / 2;
            match self.ids[mid * len..(mid + 1) * len].cmp(id.as_bytes()) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => return Some(self.offsets[mid]),
            }
        }
        None
    }

    /// The bytes of the entry at `offset`, up to the next entry.
    fn entry(&self, offset: u64) -> Result<Vec<u8>, Failure> {
        let bad = || cause(format!("{} has no entry at {offset}", self.path.display()));
        let next = match self.sorted.binary_search(&offset) {
            Ok(index) => self.sorted.get(index + 1).copied().unwrap_or(self.end),
            Err(_) => return Err(bad()),
        };
        let len = next.checked_sub(offset).ok_or_else(bad)?;
        if len > OBJECT_LIMIT * 2 + 64 {
            return Err(cause(format!(
                "{} has an entry larger than an object may be",
                self.path.display()
            )));
        }
        let mut bytes = vec![0; len as usize];
        self.file
            .read_exact_at(&mut bytes, offset)
            .map_err(|error| read_failed(&self.path, error))?;
        Ok(bytes)
    }
}

/// A repository on this machine, read object by object.
pub struct Local {
    top: PathBuf,
    format: Format,
    dirs: Vec<PathBuf>,
    packs: Vec<LocalPack>,
    cache: Mutex<(HashMap<Oid, (Kind, Arc<Vec<u8>>)>, usize)>,
}

fn kind_of(code: u8) -> Option<Kind> {
    Some(match code {
        1 => Kind::Commit,
        2 => Kind::Tree,
        3 => Kind::Blob,
        4 => Kind::Tag,
        _ => return None,
    })
}

fn inflate(data: &[u8], size: u64, what: &dyn Fn() -> String) -> Result<Vec<u8>, Failure> {
    if size > OBJECT_LIMIT {
        return Err(cause(format!("{} is over the object size limit", what())));
    }
    let out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, size as usize)
        .map_err(|_| cause(format!("{} does not inflate", what())))?;
    if out.len() as u64 != size {
        return Err(cause(format!(
            "{} inflates to {} bytes, not {size}",
            what(),
            out.len()
        )));
    }
    Ok(out)
}

impl Local {
    /// Opens the repository whose work tree (or bare directory) is `top`, for ids of `format`.
    pub fn open(top: &Path, format: Format) -> Result<Self, Failure> {
        let dirs = object_dirs(top)?;
        let mut packs = Vec::new();
        for dir in &dirs {
            let pack_dir = dir.join("pack");
            let Ok(listing) = fs::read_dir(&pack_dir) else {
                continue;
            };
            let mut names: Vec<PathBuf> = listing
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "idx"))
                .collect();
            names.sort();
            for idx in names {
                packs.push(LocalPack::open(&idx, format)?);
            }
        }
        Ok(Self {
            top: top.to_owned(),
            format,
            dirs,
            packs,
            cache: Mutex::new((HashMap::new(), 0)),
        })
    }

    /// Object `id` and its kind, hashed against `id`; `None` when the repository lacks it.
    fn object(&self, id: &Oid, depth: u32) -> Result<Option<(Kind, Arc<Vec<u8>>)>, Failure> {
        if let Some(found) = self.cache.lock().unwrap().0.get(id) {
            return Ok(Some(found.clone()));
        }
        let mut found = None;
        for pack in &self.packs {
            if let Some(offset) = pack.find(id) {
                found = Some(self.packed(pack, offset, depth)?);
                break;
            }
        }
        if found.is_none() {
            found = self.loose(id)?;
        }
        let Some((kind, bytes)) = found else {
            return Ok(None);
        };
        let computed = object_id(self.format, kind.name(), &bytes).map_err(|collision| {
            cause(format!(
                "object {} is a SHA-1 collision attack",
                collision.0
            ))
        })?;
        if computed != *id {
            return Err(cause(format!(
                "object {id} in {} hashes to {computed}",
                self.top.display()
            )));
        }
        let bytes = Arc::new(bytes);
        let mut cache = self.cache.lock().unwrap();
        if cache.1 + bytes.len() <= CACHE_LIMIT {
            cache.1 += bytes.len();
            cache.0.insert(*id, (kind, bytes.clone()));
        }
        Ok(Some((kind, bytes)))
    }

    fn loose(&self, id: &Oid) -> Result<Option<(Kind, Vec<u8>)>, Failure> {
        let hex = id.to_string();
        for dir in &self.dirs {
            let path = dir.join(&hex[..2]).join(&hex[2..]);
            let data = match fs::read(&path) {
                Ok(data) => data,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(read_failed(&path, error)),
            };
            let what = || format!("loose object {}", path.display());
            let whole = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(
                &data,
                OBJECT_LIMIT as usize + 64,
            )
            .map_err(|_| cause(format!("{} does not inflate", what())))?;
            let nul = whole
                .iter()
                .position(|b| *b == 0)
                .ok_or_else(|| cause(format!("{} has no header", what())))?;
            let header = std::str::from_utf8(&whole[..nul]).unwrap_or("");
            let (name, size) = header
                .split_once(' ')
                .ok_or_else(|| cause(format!("{} has no header", what())))?;
            let kind = [Kind::Commit, Kind::Tree, Kind::Blob, Kind::Tag]
                .into_iter()
                .find(|kind| kind.name() == name)
                .ok_or_else(|| cause(format!("{} has an unknown type", what())))?;
            let body = whole[nul + 1..].to_vec();
            if size.parse::<usize>().ok() != Some(body.len()) {
                return Err(cause(format!("{} has a wrong size", what())));
            }
            return Ok(Some((kind, body)));
        }
        Ok(None)
    }

    fn packed(
        &self,
        pack: &LocalPack,
        offset: u64,
        depth: u32,
    ) -> Result<(Kind, Vec<u8>), Failure> {
        if depth > DEPTH_LIMIT {
            return Err(cause(format!(
                "{} is over the limit of {DEPTH_LIMIT} delta links",
                pack.path.display()
            )));
        }
        let bytes = pack.entry(offset)?;
        let what = || format!("{} entry at {offset}", pack.path.display());
        let truncated = || cause(format!("{} is truncated", what()));
        let mut pos = 0;
        let mut byte = *bytes.first().ok_or_else(truncated)?;
        let code = (byte >> 4) & 7;
        let mut size = u64::from(byte & 15);
        let mut shift = 4;
        while byte & 0x80 != 0 {
            pos += 1;
            byte = *bytes.get(pos).ok_or_else(truncated)?;
            if shift > 57 {
                return Err(cause(format!("{} is over the object size limit", what())));
            }
            size |= u64::from(byte & 0x7f) << shift;
            shift += 7;
        }
        pos += 1;
        if let Some(kind) = kind_of(code) {
            return Ok((kind, inflate(&bytes[pos..], size, &what)?));
        }
        let (kind, base) = match code {
            6 => {
                let mut byte = *bytes.get(pos).ok_or_else(truncated)?;
                let mut distance = u64::from(byte & 0x7f);
                while byte & 0x80 != 0 {
                    pos += 1;
                    byte = *bytes.get(pos).ok_or_else(truncated)?;
                    distance = distance
                        .checked_add(1)
                        .and_then(|d| d.checked_mul(128))
                        .map(|d| d | u64::from(byte & 0x7f))
                        .ok_or_else(truncated)?;
                }
                pos += 1;
                let at = offset
                    .checked_sub(distance)
                    .filter(|_| distance != 0)
                    .ok_or_else(|| cause(format!("{} has no earlier base", what())))?;
                let (kind, base) = self.packed(pack, at, depth + 1)?;
                (kind, Arc::new(base))
            }
            7 => {
                let len = self.format.len();
                let id = Oid::from_bytes(bytes.get(pos..pos + len).ok_or_else(truncated)?);
                pos += len;
                self.object(&id, depth + 1)?.ok_or_else(|| {
                    cause(format!(
                        "{}: delta base {id} is not in the repository",
                        what()
                    ))
                })?
            }
            _ => return Err(cause(format!("{} has an unknown type", what()))),
        };
        let delta = inflate(&bytes[pos..], size, &what)?;
        let mut out = Vec::new();
        apply(&base, &delta, offset as usize, |slice| {
            out.extend_from_slice(slice)
        })?;
        Ok((kind, out))
    }

    /// Refuses a repository without commit `id`, before the snapshot reads it.
    pub fn require(&self, id: &Oid) -> Result<(), Failure> {
        match self.object(id, 0)? {
            Some((Kind::Commit, _)) => Ok(()),
            Some((kind, _)) => Err(cause(format!("{id} is a {}, not a commit", kind.name()))),
            None => Err(cause(format!("{} has no commit {id}", self.top.display()))),
        }
    }
}

impl Objects for Local {
    fn format(&self) -> Format {
        self.format
    }

    fn header(&self, id: &Oid) -> Option<(Kind, u64)> {
        let (kind, bytes) = self.object(id, 0).ok()??;
        Some((kind, bytes.len() as u64))
    }

    fn read(&self, id: &Oid, kind: Kind) -> Result<Arc<Vec<u8>>, Failure> {
        let (found, bytes) = self
            .object(id, 0)?
            .ok_or_else(|| cause(format!("object {id} is not in the repository")))?;
        if found != kind {
            return Err(cause(format!(
                "object {id} is a {}, not a {}",
                found.name(),
                kind.name()
            )));
        }
        Ok(bytes)
    }
}
