use super::{Owned, Usage, beside, gc_locked, identity, image_capacity, owned};
use super::{RECEIVED, temporary};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const BOOTSTRAP_CACHE: &str = "v1";

pub(super) fn bootstrap_cache(path: &Path) -> io::Result<bool> {
    if path.file_name().is_none_or(|name| name != BOOTSTRAP_CACHE) {
        return Ok(false);
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

pub(super) fn refuse_bootstrap_clean(root: &Path, trash: &Path) -> io::Result<()> {
    for directory in [root, trash] {
        let bootstrap = directory.join(BOOTSTRAP_CACHE);
        if bootstrap_cache(&bootstrap)? {
            return Err(io::Error::other(format!(
                "refusing to clean {}: {} is reserved for the Buck2 bootstrap cache; use hirsel cache gc instead",
                root.display(),
                bootstrap.display(),
            )));
        }
    }
    Ok(())
}

pub(super) fn bytes(path: &Path) -> io::Result<u64> {
    Ok(usage(path)?.bytes)
}

pub(super) fn allocated(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        meta => meta?,
    };
    let mut bytes = meta.blocks() * 512;
    if meta.is_dir() {
        let entries = match fs::read_dir(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            entries => entries?,
        };
        for entry in entries {
            bytes += allocated(&entry?.path())?;
        }
    }
    Ok(bytes)
}

pub fn usage(path: &Path) -> io::Result<Usage> {
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Usage::default()),
        meta => meta?,
    };
    if !meta.is_dir() {
        return Ok(Usage {
            entries: 1,
            bytes: meta.len(),
        });
    }
    fs::read_dir(path)?.try_fold(Usage::default(), |sum, entry| {
        let usage = usage(&entry?.path())?;
        Ok(Usage {
            entries: sum.entries + usage.entries,
            bytes: sum.bytes + usage.bytes,
        })
    })
}

pub(super) const SIZE: &str = "bytes";

const GC_LOCK: &str = "gc.lock";

pub fn pack_capacity(store_capacity: u64) -> u64 {
    store_capacity / 2
}

fn low_mark(capacity: u64) -> u64 {
    capacity - capacity / 10
}

fn read_size(file: &mut fs::File) -> io::Result<Option<u64>> {
    file.seek(SeekFrom::Start(0))?;
    let mut buf = [0u8; 8];
    match file.read_exact(&mut buf) {
        Ok(()) => Ok(Some(u64::from_le_bytes(buf))),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_size(file: &mut fs::File, bytes: u64) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&bytes.to_le_bytes())
}

fn add_size(root: &Path, delta: u64) -> io::Result<u64> {
    let mut file = identity(&root.join(SIZE))?;
    super::super::lock(&file, libc::LOCK_EX)?;
    // Seed from the true allocated size so pre-existing stores cannot grow past their cap.
    let next = match read_size(&mut file)? {
        Some(size) => size.saturating_add(delta),
        None => allocated(root)?,
    };
    write_size(&mut file, next)?;
    Ok(next)
}

pub(super) fn set_size(root: &Path, bytes: u64) -> io::Result<()> {
    let mut file = identity(&root.join(SIZE))?;
    super::super::lock(&file, libc::LOCK_EX)?;
    write_size(&mut file, bytes)
}

pub fn lock_gc(root: &Path) -> io::Result<fs::File> {
    let file = identity(&beside(root, GC_LOCK)?)?;
    super::super::lock(&file, libc::LOCK_EX)?;
    Ok(file)
}

fn try_lock_gc(root: &Path) -> io::Result<Option<fs::File>> {
    let file = identity(&beside(root, GC_LOCK)?)?;
    let locked = super::super::lock(&file, libc::LOCK_EX | libc::LOCK_NB)?;
    Ok(locked.then_some(file))
}

pub fn record_bytes(root: &Path, added: u64) -> io::Result<()> {
    if added == 0 {
        return Ok(());
    }
    let Owned::Claimed(cap) = owned(root)? else {
        return Ok(());
    };
    let total = add_size(root, added)?;
    if total <= cap {
        return Ok(());
    }
    let Some(_gc) = try_lock_gc(root)? else {
        return Ok(());
    };
    let _ = gc_locked(root, low_mark(cap), image_capacity()?)?;
    Ok(())
}

/// Callers must hold the entry pinned so a triggered trim cannot evict it.
pub fn commit_entry(entry_path: &Path) -> io::Result<()> {
    let Some(root) = store_root_of(entry_path) else {
        return Ok(());
    };
    let bytes = allocated(entry_path)?;
    record_bytes(root, bytes)
}

fn store_root_of(path: &Path) -> Option<&Path> {
    let parent = path.parent()?;
    let parent_name = parent.file_name()?.to_str()?;
    match parent_name {
        "images" | "products" | "slab" => parent.parent(),
        _ => {
            let received = parent.parent()?;
            let images = received.parent()?;
            if received.file_name()?.to_str()? == RECEIVED
                && images.file_name()?.to_str()? == "images"
            {
                images.parent()
            } else {
                None
            }
        }
    }
}

/// Hold `slab_dir` shared while staging a slab host's `.tmp*` file, so
/// [`sweep_slab`] never removes an in-flight temporary.
pub fn hold_slab_dir(slab_dir: &Path) -> io::Result<fs::File> {
    let mut builder = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(builder.recursive(true), 0o700);
    builder.create(slab_dir)?;
    let dir = fs::File::open(slab_dir)?;
    super::super::lock(&dir, libc::LOCK_SH)?;
    Ok(dir)
}

pub fn sweep_slab(root: &Path) -> io::Result<u64> {
    let slab = root.join("slab");
    let entries = match fs::read_dir(&slab) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    let mut has_temp = false;
    for entry in entries {
        if entry?.file_name().to_str().is_some_and(temporary) {
            has_temp = true;
            break;
        }
    }
    if !has_temp {
        return Ok(0);
    }
    let dir = match fs::File::open(&slab) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e),
    };
    if !super::super::lock(&dir, libc::LOCK_EX | libc::LOCK_NB)? {
        return Ok(0);
    }
    let mut freed = 0;
    for entry in fs::read_dir(&slab)? {
        let entry = entry?;
        if !entry.file_name().to_str().is_some_and(temporary) {
            continue;
        }
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if !meta.is_file() {
            continue;
        }
        let bytes = allocated(&path)?;
        match fs::remove_file(&path) {
            Ok(()) => freed += bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(freed)
}
