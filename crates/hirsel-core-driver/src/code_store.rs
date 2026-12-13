//! Immutable code objects, named by kind and SHA-256.
//!
//! A durable store (`new`) holds loose objects, `<kind directory>/<name>`,
//! each synced and named atomically ("Durable publication" in
//! docs/spec/launch.md): host, publish and supplied stores. A cache store
//! (`cache`) is a pack directory beside the per-user content store
//! (`store::packs`): it holds what `put` gives it until `commit` writes one
//! unsynced pack, and a lost or damaged object is a miss that the next build
//! writes again.

use crate::store::{hpack, packs};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::release_recipe::ObjectRef;
use hirsel_durable_publish::{durable_publish_new, sync_dir};
use rustc_hash::FxHashMap;
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Durable store `(root, kind)` objects confirmed present and freshly touched
/// during the current dev build session, with their byte lengths. Avoids
/// tens of thousands of redundant `open`+`flock`+`futimens` syscalls per warm
/// edit on prepared-covered library objects.
pub(crate) struct DurableFresh {
    touched_at: Instant,
    objects: FxHashMap<ContentHash, u64>,
}

const DURABLE_FRESH_TTL: Duration = Duration::from_secs(30);

pub(crate) static DURABLE_FRESH: crate::working_sets::WorkingMemo<
    (PathBuf, u8),
    Arc<Mutex<DurableFresh>>,
> = crate::working_sets::WorkingMemo::for_dev_capped(16)
    .shed(crate::working_sets::Shed::FRONTEND_AND_RECIPES);

fn hex_cstr(hash: ContentHash) -> [u8; 65] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 65];
    for (i, &byte) in hash.0.iter().enumerate() {
        buf[2 * i] = HEX[(byte >> 4) as usize];
        buf[2 * i + 1] = HEX[(byte & 0x0f) as usize];
    }
    buf[64] = 0;
    buf
}

fn touch_at(dir_fd: libc::c_int, hash: ContentHash) -> io::Result<bool> {
    let name = hex_cstr(hash);
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_NOW,
        },
    ];
    // SAFETY: `name` is a NUL-terminated 64-byte hex filename, `dir_fd` is an open
    // directory descriptor, and `times` is a valid 2-element timespec array.
    let rc = unsafe {
        libc::utimensat(
            dir_fd,
            name.as_ptr().cast(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::NotFound {
        Ok(false)
    } else {
        Err(err)
    }
}

fn stat_and_touch_at(dir_fd: libc::c_int, hash: ContentHash) -> io::Result<Option<u64>> {
    let name = hex_cstr(hash);
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is NUL-terminated and `stat` is valid writable memory.
    let rc = unsafe {
        libc::fstatat(
            dir_fd,
            name.as_ptr().cast(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(err)
        };
    }
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_NOW,
        },
    ];
    // SAFETY: `name` is NUL-terminated, `dir_fd` is open, `times` is valid.
    let rc = unsafe {
        libc::utimensat(
            dir_fd,
            name.as_ptr().cast(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(err)
        };
    }
    Ok(Some(stat.st_size as u64))
}

pub(crate) static PACKS: crate::working_sets::Memo<PathBuf, Arc<Mutex<packs::Packs>>> =
    crate::working_sets::Memo::for_dev_and_link_batch().shed(
        crate::working_sets::Shed::FRONTEND_AND_RECIPES | crate::working_sets::Shed::LINK_BATCH,
    );

pub(crate) fn settle_packs() {
    PACKS.each(|packs| packs.lock().unwrap().settle());
}

/// Mid-request: drop resident pages and clean page cache of each cache store's
/// packs without unmapping unlinked packs ([`packs::Packs::release_resident`]).
pub(crate) fn release_resident_packs() {
    PACKS.each(|packs| packs.lock().unwrap().release_resident());
}

/// A launcher publish writes its recipe here until the compiling process exits.
pub const PUBLISH_RECIPE_STAGE: &str = "HIRSEL_PUBLISH_RECIPE_STAGE";

/// A Hub template's receipt directory: the launcher writes the public publish body to
/// `PUBLISH_BODY` and the class's exact package roots to `PUBLISH_APPROVALS`.
/// The compiler writes the build's `RootEvidence` to
/// `PUBLISH_RECEIPT` (launch.md "Published source").
pub const PUBLISH_EVIDENCE: &str = "HIRSEL_PUBLISH_EVIDENCE";
pub const PUBLISH_BODY: &str = "body";
pub const PUBLISH_APPROVALS: &str = "approvals";
/// The exact staged roots admitted to the build's sealed package view.
pub const PUBLISH_SUPPLIED: &str = "supplied";
pub const PUBLISH_RECEIPT: &str = "evidence";

pub use hirsel_code_admission::ObjectKind;

fn directory(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Body => "bodies",
        ObjectKind::Annex => "annexes",
        ObjectKind::Group => "groups",
        ObjectKind::Recipe => "recipes",
        ObjectKind::ForeignArchive => "archives",
        ObjectKind::Value => "values",
    }
}

/// One object's bytes as a store holds them: a loose file, or a checked
/// pack entry read in place from its pack's mapping.
pub struct Object {
    len: u64,
    source: Source,
    loose_key: Option<(u8, ContentHash)>,
}

enum Source {
    File(File),
    Packed(io::Cursor<packs::Entry>),
}

impl Object {
    pub(crate) fn file(file: File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "code object is not a regular file",
            ));
        }
        Ok(Self {
            len: metadata.len(),
            source: Source::File(file),
            loose_key: None,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }
}

impl Read for Object {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.source {
            Source::File(file) => {
                if !buf.is_empty()
                    && let Some((kind, hash)) = self.loose_key.take()
                {
                    crate::meter::trace::code_object(kind, hash);
                }
                file.read(buf)
            }
            Source::Packed(bytes) => bytes.read(buf),
        }
    }
}

#[derive(Clone)]
pub struct CodeStore {
    root: PathBuf,
    packs: Option<Arc<Mutex<packs::Packs>>>,
    recipe_stage: Option<PathBuf>,
    // A queued test reads its protected request packs and publishes to the ordinary cache.
    batch: Option<Arc<Batch>>,
}

struct Batch {
    _scratch: crate::store::Scratch,
    cache: CodeStore,
}

impl CodeStore {
    /// A durable store at `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            packs: None,
            recipe_stage: None,
            batch: None,
        }
    }

    /// The cache store `name` beside the content store at `cas`, under the
    /// user's store key. A resident compiler is one process: its requests
    /// share the store's packs, so a row is checked once per process.
    pub fn cache(cas: &Path) -> io::Result<Self> {
        Self::keyed(cas, "packs", hpack::Key::user()?)
    }

    /// One shared, non-collecting pack store for the lifetime of a queued batch.
    /// Its writes also publish to the caller's ordinary, capacity-limited cache.
    pub fn test_batch(cas: &Path) -> io::Result<Self> {
        let scratch = crate::store::Store::cas(cas)?.scratch()?;
        let root = scratch.path().join("recipes");
        Ok(Self {
            packs: Some(Arc::new(Mutex::new(packs::Packs::product(root.clone())))),
            root,
            recipe_stage: None,
            batch: Some(Arc::new(Batch {
                _scratch: scratch,
                cache: Self::cache(cas)?,
            })),
        })
    }

    fn keyed(cas: &Path, name: &str, key: hpack::Key) -> io::Result<Self> {
        let root = cas.join(name);
        let packs = PACKS.get_or(Some(root.clone()), || {
            // Claimed (or rebuilt) first, so the packs read the capacity the
            // root records, never the default of a root not yet claimed.
            drop(crate::store::Store::cas(cas)?);
            Ok::<_, io::Error>(Arc::new(Mutex::new(packs::Packs::new(
                root.clone(),
                key,
                crate::store::collect::pack_capacity(crate::store::collect::capacity(cas)?),
            ))))
        })?;
        // Another process may have committed, merged or flipped since the
        // last request.
        packs.lock().unwrap().relist();
        Ok(Self {
            root,
            packs: Some(packs),
            recipe_stage: None,
            batch: None,
        })
    }

    pub fn for_request(
        command: &str,
        emit_recipe: bool,
        path: Option<PathBuf>,
        compiler: &Path,
    ) -> io::Result<Self> {
        let mut code = match path {
            Some(path) => Self::new(path),
            None if command == "build" => Self::cache(compiler)?,
            None => Self::new(compiler.join("code-store")),
        };
        if emit_recipe {
            code.recipe_stage = std::env::var_os(PUBLISH_RECIPE_STAGE).map(PathBuf::from);
        }
        Ok(code)
    }

    pub(crate) fn is_cache(&self) -> bool {
        self.packs.is_some()
    }

    pub fn path(&self, kind: ObjectKind, hash: ContentHash) -> PathBuf {
        self.root
            .join(directory(kind))
            .join(crate::native::selection(hash))
    }

    /// The `kind` object named `hash`: a cache store's whole pack entry, a
    /// durable store's loose file. A damaged entry is not found.
    pub fn open(&self, kind: ObjectKind, hash: ContentHash) -> io::Result<Object> {
        crate::meter::law_report::lookup(
            || -> io::Result<Object> {
                if let Some(packs) = &self.packs {
                    let Some(entry) = packs.lock().unwrap().get(
                        (super::store::kind::CODE + kind.code(), hash.0),
                        hpack::LOCAL,
                    )?
                    else {
                        return Err(io::ErrorKind::NotFound.into());
                    };
                    crate::meter::trace::code_object(kind.code(), hash);
                    return Ok(Object {
                        len: entry.as_ref().len() as u64,
                        source: Source::Packed(io::Cursor::new(entry)),
                        loose_key: None,
                    });
                }
                let mut object = Object::file(
                    OpenOptions::new()
                        .read(true)
                        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                        .open(self.path(kind, hash))?,
                )?;
                object.loose_key = Some((kind.code(), hash));
                Ok(object)
            },
            |result| match result {
                Ok(_) => Some(true),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Some(false),
                Err(_) => None,
            },
        )
    }

    /// Whether the store holds `object`: a whole pack entry of its length in
    /// a cache store, a loose file of its name in a durable one.
    pub(crate) fn contains(&self, kind: ObjectKind, object: ObjectRef) -> io::Result<bool> {
        match &self.packs {
            Some(packs) => Ok(packs
                .lock()
                .unwrap()
                .get(
                    (super::store::kind::CODE + kind.code(), object.hash.0),
                    hpack::LOCAL,
                )?
                .is_some_and(|entry| entry.as_ref().len() as u64 == object.len)),
            None => self.path(kind, object.hash).try_exists(),
        }
    }

    /// Write a cache store's pending objects, and those it copies forward,
    /// as one pack. A durable store's objects are written by `put`.
    pub(crate) fn commit(&self) -> io::Result<()> {
        let _timing = crate::meter::law_report::store_write();
        if let Some(batch) = &self.batch {
            batch.cache.commit()?;
        }
        match &self.packs {
            Some(packs) => packs.lock().unwrap().commit(),
            None => Ok(()),
        }
    }

    /// Make a private, already verified admission file durable and visible.
    pub(crate) fn publish_staged(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        staged: &Path,
    ) -> io::Result<()> {
        let path = self.path(kind, hash);
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent)?;
        let fence = File::open(parent)?;
        fence.lock_shared()?;
        let file = File::open(staged)?;
        file.set_permissions(Permissions::from_mode(0o400))?;
        file.sync_all()?;
        #[expect(
            clippy::disallowed_methods,
            reason = "durable_publish_new by hand: a hard link keeps the staged name for the caller; the file is synced above and both directories below"
        )]
        match fs::hard_link(staged, &path) {
            Ok(()) => (),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                File::open(&path)?.set_modified(std::time::SystemTime::now())?;
            }
            Err(error) => return Err(error),
        }
        sync_dir(parent)?;
        sync_dir(&self.root)
    }

    /// Remove every object `keep` refuses that was not published within `fresh`; answer
    /// how many. `put` refreshes an object it finds present, so a publication's whole
    /// closure stays at least `fresh` after it was published, until an admission roots it.
    pub fn collect(
        &self,
        mut keep: impl FnMut(ObjectKind, ContentHash) -> bool,
        fresh: std::time::Duration,
    ) -> io::Result<u64> {
        let floor = std::time::SystemTime::now()
            .checked_sub(fresh)
            .unwrap_or(std::time::UNIX_EPOCH);
        let mut removed = 0;
        for kind in [
            ObjectKind::Recipe,
            ObjectKind::Group,
            ObjectKind::Body,
            ObjectKind::Annex,
            ObjectKind::ForeignArchive,
            ObjectKind::Value,
        ] {
            let directory = self.root.join(directory(kind));
            let fence = match File::open(&directory) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            fence.lock()?;
            for row in fs::read_dir(&directory)? {
                let row = row?;
                if let Some(name) = row.file_name().to_str()
                    && let Ok(hash) = crate::native::recipe_build::parse_root(name)
                    && !keep(kind, hash)
                    && row.metadata()?.modified()? < floor
                {
                    fs::remove_file(row.path())?;
                    removed += 1;
                }
            }
            sync_dir(&directory)?;
        }
        Ok(removed)
    }

    /// Publish one checked object: a durable store's with an atomic,
    /// non-replacing name, a cache store's at its next commit.
    pub fn put(&self, kind: ObjectKind, bytes: &[u8]) -> io::Result<ObjectRef> {
        let hash = kind.hash(bytes);
        if kind == ObjectKind::Recipe
            && let Some(stage) = &self.recipe_stage
        {
            return Self::new(stage).put_addressed(kind, hash, bytes);
        }
        self.put_addressed(kind, hash, bytes)
    }

    pub(crate) fn put_addressed(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: &[u8],
    ) -> io::Result<ObjectRef> {
        self.put_addressed_with(kind, hash, bytes, || Arc::from(bytes))
    }

    pub(crate) fn put_shared(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: &Arc<[u8]>,
    ) -> io::Result<ObjectRef> {
        self.put_addressed_with(kind, hash, bytes, || Arc::clone(bytes))
    }

    /// Publish `object` again without its bytes, as `put` of the same bytes
    /// would: a durable store refreshes the object it finds present, a cache
    /// store copies the entry it finds forward, and both answer true. Absent,
    /// it answers false and the caller puts the bytes.
    pub(crate) fn republish(&self, kind: ObjectKind, object: ObjectRef) -> io::Result<bool> {
        if self.packs.is_some() {
            return self.contains(kind, object);
        }
        let path = self.path(kind, object.hash);
        let parent = path.parent().expect("objects have a kind directory");
        // Collection checks age and unlinks under the exclusive side of this lock.
        let fence = match File::open(parent) {
            Ok(fence) => fence,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        fence.lock_shared()?;
        touch_at(fence.as_raw_fd(), object.hash)
    }

    /// Batched [`Self::republish`] for many objects of one kind under a single
    /// directory lock (or a single cache pack lock). In a resident dev session,
    /// objects confirmed fresh in this durable store within `DURABLE_FRESH_TTL`
    /// are answered without re-touching disk.
    pub(crate) fn republish_batch(
        &self,
        kind: ObjectKind,
        objects: &[ObjectRef],
    ) -> io::Result<Vec<bool>> {
        if objects.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(packs) = &self.packs {
            let mut guard = packs.lock().unwrap();
            let code = super::store::kind::CODE + kind.code();
            let mut out = Vec::with_capacity(objects.len());
            for object in objects {
                let hit = guard
                    .get((code, object.hash.0), hpack::LOCAL)?
                    .is_some_and(|entry| entry.as_ref().len() as u64 == object.len);
                out.push(hit);
            }
            return Ok(out);
        }
        let dev = crate::working_sets::building_dev();
        let fresh_slot = if dev {
            Some(
                DURABLE_FRESH.get_or(Some((self.root.clone(), kind.code())), || {
                    Ok::<_, io::Error>(Arc::new(Mutex::new(DurableFresh {
                        touched_at: Instant::now(),
                        objects: FxHashMap::default(),
                    })))
                })?,
            )
        } else {
            None
        };
        let mut out = vec![false; objects.len()];
        let mut to_check = Vec::new();
        if let Some(slot) = &fresh_slot {
            let mut guard = slot.lock().unwrap();
            if guard.touched_at.elapsed() >= DURABLE_FRESH_TTL {
                guard.objects.clear();
                guard.touched_at = Instant::now();
            }
            for (i, object) in objects.iter().enumerate() {
                if guard.objects.get(&object.hash) == Some(&object.len) {
                    out[i] = true;
                } else {
                    to_check.push(i);
                }
            }
        } else {
            to_check.extend(0..objects.len());
        }
        if to_check.is_empty() {
            return Ok(out);
        }
        let parent = self.root.join(directory(kind));
        let fence = match File::open(&parent) {
            Ok(fence) => fence,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(error) => return Err(error),
        };
        fence.lock_shared()?;
        let dir_fd = fence.as_raw_fd();
        let mut newly_fresh = Vec::new();
        for idx in to_check {
            let object = objects[idx];
            if touch_at(dir_fd, object.hash)? {
                out[idx] = true;
                if fresh_slot.is_some() {
                    newly_fresh.push((object.hash, object.len));
                }
            }
        }
        drop(fence);
        if let Some(slot) = fresh_slot
            && !newly_fresh.is_empty()
        {
            let mut guard = slot.lock().unwrap();
            guard.objects.extend(newly_fresh);
        }
        Ok(out)
    }

    /// Batched presence check and refresh for group objects whose encoded lengths
    /// are not yet known, returning `Some(len)` for each group already stored.
    pub(crate) fn republish_groups_batch(
        &self,
        hashes: &[ContentHash],
    ) -> io::Result<Vec<Option<u64>>> {
        if hashes.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(packs) = &self.packs {
            let mut guard = packs.lock().unwrap();
            let code = super::store::kind::CODE + ObjectKind::Group.code();
            let mut out = Vec::with_capacity(hashes.len());
            for &hash in hashes {
                let len = guard
                    .get((code, hash.0), hpack::LOCAL)?
                    .map(|entry| entry.as_ref().len() as u64);
                out.push(len);
            }
            return Ok(out);
        }
        let dev = crate::working_sets::building_dev();
        let fresh_slot = if dev {
            Some(DURABLE_FRESH.get_or(
                Some((self.root.clone(), ObjectKind::Group.code())),
                || {
                    Ok::<_, io::Error>(Arc::new(Mutex::new(DurableFresh {
                        touched_at: Instant::now(),
                        objects: FxHashMap::default(),
                    })))
                },
            )?)
        } else {
            None
        };
        let mut out = vec![None; hashes.len()];
        let mut to_check = Vec::new();
        if let Some(slot) = &fresh_slot {
            let mut guard = slot.lock().unwrap();
            if guard.touched_at.elapsed() >= DURABLE_FRESH_TTL {
                guard.objects.clear();
                guard.touched_at = Instant::now();
            }
            for (i, &hash) in hashes.iter().enumerate() {
                if let Some(&len) = guard.objects.get(&hash) {
                    out[i] = Some(len);
                } else {
                    to_check.push(i);
                }
            }
        } else {
            to_check.extend(0..hashes.len());
        }
        if to_check.is_empty() {
            return Ok(out);
        }
        let parent = self.root.join(directory(ObjectKind::Group));
        let fence = match File::open(&parent) {
            Ok(fence) => fence,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(out),
            Err(error) => return Err(error),
        };
        fence.lock_shared()?;
        let dir_fd = fence.as_raw_fd();
        let mut newly_fresh = Vec::new();
        for idx in to_check {
            let hash = hashes[idx];
            if let Some(len) = stat_and_touch_at(dir_fd, hash)? {
                out[idx] = Some(len);
                if fresh_slot.is_some() {
                    newly_fresh.push((hash, len));
                }
            }
        }
        drop(fence);
        if let Some(slot) = fresh_slot
            && !newly_fresh.is_empty()
        {
            let mut guard = slot.lock().unwrap();
            guard.objects.extend(newly_fresh);
        }
        Ok(out)
    }

    fn record_durable_fresh(&self, kind: ObjectKind, object: ObjectRef) {
        if self.packs.is_some() || !crate::working_sets::building_dev() {
            return;
        }
        if let Ok(slot) = DURABLE_FRESH.get_or(Some((self.root.clone(), kind.code())), || {
            Ok::<_, io::Error>(Arc::new(Mutex::new(DurableFresh {
                touched_at: Instant::now(),
                objects: FxHashMap::default(),
            })))
        }) {
            let mut guard = slot.lock().unwrap();
            guard.objects.insert(object.hash, object.len);
        }
    }

    fn put_addressed_with(
        &self,
        kind: ObjectKind,
        hash: ContentHash,
        bytes: &[u8],
        shared: impl FnOnce() -> Arc<[u8]>,
    ) -> io::Result<ObjectRef> {
        let object = ObjectRef {
            hash,
            len: bytes.len() as u64,
        };
        if let Some(packs) = &self.packs {
            let payload = std::cell::LazyCell::new(shared);
            if let Some(batch) = &self.batch {
                batch.cache.put_shared(kind, hash, &payload)?;
            }
            if !self.contains(kind, object)? {
                packs.lock().unwrap().put(
                    (super::store::kind::CODE + kind.code(), object.hash.0),
                    hpack::LOCAL,
                    Arc::clone(&payload),
                )?;
            }
            return Ok(object);
        }
        let path = self.path(kind, object.hash);
        let parent = path.parent().expect("objects have a kind directory");
        fs::create_dir_all(parent)?;
        // Collection checks age and unlinks under the exclusive side of this lock.
        let fence = File::open(parent)?;
        fence.lock_shared()?;
        if path.try_exists()? {
            // Published again: refresh it, so collection keeps it as long as a new object.
            File::open(&path)?.set_modified(std::time::SystemTime::now())?;
            self.record_durable_fresh(kind, object);
            return Ok(object);
        }
        let mut staged = tempfile::NamedTempFile::new_in(parent)?;
        staged.write_all(bytes)?;
        staged
            .as_file()
            .set_permissions(Permissions::from_mode(0o444))?;
        let (_, staged) = staged.into_parts();
        match durable_publish_new(&staged, &path) {
            Ok(()) => {
                staged.keep()?;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        sync_dir(&self.root)?;
        self.record_durable_fresh(kind, object);
        Ok(object)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug)]
    enum Damage {
        Cut(usize),
        Zeroed(usize),
        Payload(usize),
        Forged(usize),
        Foreign,
    }

    #[test]
    fn a_damaged_or_forged_pack_is_a_miss_and_is_rebuilt() {
        let dir = tempfile::tempdir().unwrap();
        let key = hpack::Key::of(&[7; 32]);
        let objects: Vec<(ObjectKind, Vec<u8>)> = vec![
            (ObjectKind::Body, b"body one".to_vec()),
            (ObjectKind::Body, vec![7; 5000]),
            (ObjectKind::Annex, b"annex".to_vec()),
            (ObjectKind::Group, (0..=255).collect()),
            (ObjectKind::Recipe, b"recipe".to_vec()),
            (ObjectKind::ForeignArchive, b"!<arch>\n".to_vec()),
        ];
        let put_all = |store: &CodeStore| {
            let refs = objects
                .iter()
                .map(|(kind, bytes)| store.put(*kind, bytes).unwrap())
                .collect::<Vec<_>>();
            store.commit().unwrap();
            refs
        };
        let written_root = dir.path().join("written");
        let written = CodeStore::keyed(&written_root, "code", key.clone()).unwrap();
        let refs = put_all(&written);
        let [pack] = fs::read_dir(written_root.join("code/g0"))
            .unwrap()
            .map(|row| row.unwrap().path())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let bytes = fs::read(&pack).unwrap();
        let cuts = hpack::tests::boundaries(&bytes);
        let payloads = refs
            .iter()
            .zip(&objects)
            .map(|(object, (_, content))| {
                let at = bytes
                    .windows(content.len())
                    .position(|w| w == content.as_slice())
                    .unwrap();
                assert_eq!(object.len, content.len() as u64);
                at..at + content.len()
            })
            .collect::<Vec<_>>();
        let damages = cuts
            .iter()
            .flat_map(|&cut| [Damage::Cut(cut), Damage::Zeroed(cut)])
            .chain((0..payloads.len()).map(Damage::Payload))
            .chain((0..payloads.len()).map(Damage::Forged))
            .chain([Damage::Foreign]);
        for (case, damage) in damages.enumerate() {
            let mut damaged = bytes.clone();
            let mut reader = key.clone();
            match damage {
                Damage::Cut(cut) => damaged.truncate(cut),
                Damage::Zeroed(cut) => damaged[cut..].fill(0),
                Damage::Payload(at) => damaged[payloads[at].clone()].fill(0),
                Damage::Forged(at) => {
                    let range = payloads[at].clone();
                    let forged = damaged[range.clone()]
                        .iter()
                        .map(|b| !b)
                        .collect::<Vec<_>>();
                    hpack::tests::forge(&mut damaged, range.start, &forged);
                }
                Damage::Foreign => reader = hpack::Key::of(&[8; 32]),
            }
            let driver = dir.path().join(format!("case-{case}"));
            let to = driver.join(pack.strip_prefix(&written_root).unwrap());
            fs::create_dir_all(to.parent().unwrap()).unwrap();
            fs::write(&to, &damaged).unwrap();
            let store = CodeStore::keyed(&driver, "code", reader.clone()).unwrap();
            let mut served = 0;
            for ((kind, content), object) in objects.iter().zip(&refs) {
                let held = store.contains(*kind, *object).unwrap();
                match store.open(*kind, object.hash) {
                    Ok(mut read) => {
                        let mut got = Vec::new();
                        read.read_to_end(&mut got).unwrap();
                        assert_eq!(&got, content, "{damage:?}: {kind:?} served other bytes");
                        assert!(held, "{damage:?}: {kind:?} read but not held");
                        served += 1;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        assert!(!held, "{damage:?}: {kind:?} held but not read");
                    }
                    Err(error) => panic!("{damage:?}: {kind:?}: {error}"),
                }
            }
            match damage {
                Damage::Forged(_) | Damage::Foreign => {
                    assert_eq!(served, 0, "{damage:?}: the pack is refused")
                }
                _ if damaged == bytes => {
                    assert_eq!(served, objects.len(), "{damage:?}: the whole pack")
                }
                _ => {}
            }
            assert_eq!(put_all(&store), refs);
            let rebuilt = CodeStore::keyed(&driver, "code", reader).unwrap();
            for ((kind, content), object) in objects.iter().zip(&refs) {
                let mut got = Vec::new();
                rebuilt
                    .open(*kind, object.hash)
                    .unwrap_or_else(|error| panic!("{damage:?}: {kind:?} after rebuild: {error}"))
                    .read_to_end(&mut got)
                    .unwrap();
                assert_eq!(&got, content, "{damage:?}: {kind:?} after rebuild");
            }
        }
    }
}
