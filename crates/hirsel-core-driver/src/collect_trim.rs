//! Trim-on-write accounting, GC locking, and stray slab temporary sweeping.
//!
//! Walking the whole store (`allocated(root)`) on every commit is too slow, so
//! each commit that adds bytes (packs, package images, library products, slab
//! hosts) adds its allocated size to `<root>/bytes` under a short exclusive
//! flock; the first commit into a store whose counter was never written seeds
//! it from a full walk. When the counter passes `capacity()`, the committer try-locks
//! `<root>.gc.lock` without waiting and runs `gc_locked` down to 90% of
//! capacity; `gc_locked`'s full walk resets `<root>/bytes` to the true
//! allocated size on disk. If `<root>.gc.lock` is held, the committer skips
//! the trim and returns immediately.
use super::{Owned, Usage, beside, capacity, gc_locked, identity, image_capacity, owned};
use super::{RECEIVED, temporary};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// The bytes of the files under `path`; none when it is absent.
pub(super) fn bytes(path: &Path) -> io::Result<u64> {
    Ok(usage(path)?.bytes)
}

/// The bytes the filesystem allocates to `path` and everything under it,
/// directories included, as `du` counts them; none when it is absent.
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

/// The files under `path` and their bytes, which `stats` reports for a
/// cache directory; none when it is absent.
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

/// The store's running byte counter, inside the store root (listed in
/// `ENTRIES`). Eight little-endian bytes holding a `u64`; an empty file is
/// unseeded. Named `bytes`: the first counter, `size`, started at zero on an
/// existing store, and as a name outside `ENTRIES` it is now shed as dead.
pub(super) const SIZE: &str = "bytes";

/// The store's collection lock, beside its root (like `LOCK` and `TRASH`):
/// `gc` holds it exclusive, and trim-on-write try-locks it without waiting.
const GC_LOCK: &str = "gc.lock";

/// Pack capacity derived from the whole-store capacity: half of it, so packs
/// never fill the store alone and evict every image, product and slab host.
pub(crate) fn pack_capacity(store_capacity: u64) -> u64 {
    store_capacity / 2
}

/// Low water mark for trim-on-write: 90% of `capacity`, avoiding overflow.
fn low_mark(capacity: u64) -> u64 {
    capacity - capacity / 10
}

/// The counter's value, or none when it was never seeded (an empty file).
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
    // An unseeded counter starts from the store's true allocated size, which
    // already includes the bytes just committed; counting from zero would let
    // a store that existed before the counter grow past its cap unchecked.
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

/// Take the store's collection lock exclusive (blocking), for explicit `gc`.
pub(crate) fn lock_gc(root: &Path) -> io::Result<fs::File> {
    let file = identity(&beside(root, GC_LOCK)?)?;
    super::super::lock(&file, libc::LOCK_EX)?;
    Ok(file)
}

/// Try to take the store's collection lock exclusive without waiting.
fn try_lock_gc(root: &Path) -> io::Result<Option<fs::File>> {
    let file = identity(&beside(root, GC_LOCK)?)?;
    let locked = super::super::lock(&file, libc::LOCK_EX | libc::LOCK_NB)?;
    Ok(locked.then_some(file))
}

/// Add `added` committed bytes to the claimed store at `root`, and trim down
/// to 90% of `capacity()` if the counter passes it and no collection is
/// already running.
pub(crate) fn record_bytes(root: &Path, added: u64) -> io::Result<()> {
    if added == 0 || !matches!(owned(root)?, Owned::Claimed) {
        return Ok(());
    }
    let total = add_size(root, added)?;
    let cap = capacity()?;
    if total <= cap {
        return Ok(());
    }
    let Some(_gc) = try_lock_gc(root)? else {
        return Ok(());
    };
    let _ = gc_locked(root, low_mark(cap), image_capacity()?)?;
    Ok(())
}

/// Record a committed `images/`, `products/` or `slab/` entry against its
/// enclosing store root. Callers hold the entry pinned while this runs so a
/// triggered trim never evicts what was just committed.
pub(crate) fn commit_entry(entry_path: &Path) -> io::Result<()> {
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
pub(crate) fn hold_slab_dir(slab_dir: &Path) -> io::Result<fs::File> {
    let mut builder = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(builder.recursive(true), 0o700);
    builder.create(slab_dir)?;
    let dir = fs::File::open(slab_dir)?;
    super::super::lock(&dir, libc::LOCK_SH)?;
    Ok(dir)
}

/// Remove stray `slab/.tmp*` files left by killed slab-host writers, returning
/// the allocated bytes freed. Fast-paths without locking when none are present,
/// and skips without waiting if a live writer holds `slab/` shared.
pub(crate) fn sweep_slab(root: &Path) -> io::Result<u64> {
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

#[cfg(test)]
thread_local! {
    static TEST_CAPACITY: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(super) fn test_capacity() -> Option<u64> {
    TEST_CAPACITY.get()
}

#[cfg(test)]
pub(crate) fn with_test_capacity<T>(cap: u64, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<u64>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_CAPACITY.set(self.0);
        }
    }
    let _reset = Reset(TEST_CAPACITY.replace(Some(cap)));
    f()
}
