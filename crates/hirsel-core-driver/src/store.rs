//! Content-addressed records, kept as entries of a store's packs
//! (`packs`, `hpack`) under `<root>/packs`. Disk bytes are external input;
//! a damaged entry is a cache miss.
//!
//! An entry is named by its kind (`kind`) and a 32-byte key: a record's
//! key is the digest of its payload or one its caller derives from the
//! payload's inputs; a body is a head entry and an IR entry under the
//! body's address; a selection is the address selected under a name's
//! digest. Every entry carries its origin, the principal whose mapping it
//! is: this machine's are `LOCAL`, and a reader takes no other.
//!
//! A content store (`Store::cas`, the per-user compiler cache and an
//! image's library objects) also keeps blobs under `o/<sha256>`, in a
//! two-hex shard: a blob is named by the SHA-256 of its own bytes, so equal
//! bytes are stored once whichever key made them, and its xxh3-64 read check
//! sits beside its name in the record that names it (`Bare`).
//!
//! A cache's packs are vouched for by the user's store key, a product's by
//! the public product key (`Trust`). What a process puts is held and
//! committed as one pack (`Shared`); nothing is synced, so a pack torn by a
//! power loss fails its Mac and is a miss.
use hirsel_core_ids::{ContentHash, encoding};
use std::fs::{self, File};
use std::io::{self, IoSlice, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use twox_hash::XxHash3_64;

#[path = "blob.rs"]
mod blob;
#[path = "check_records.rs"]
mod check_records;
#[path = "collect.rs"]
pub mod collect;
mod commit_work;
pub use commit_work::{CommitWork, enabled as commit_work_enabled, observe_commit};
pub(crate) mod hpack;
pub use packs::repro::compare_pack_stores;
#[path = "store_keyed.rs"]
mod keyed;
#[path = "layer.rs"]
mod layer;
pub(crate) mod packs;
#[path = "remote.rs"]
pub mod remote;
#[path = "store_head.rs"]
mod store_head;
#[path = "store_io.rs"]
mod store_io;

/// The most bytes one `write` hands the page cache. The kernel sizes the
/// folios it allocates for a buffered write to the write's length, so one
/// multi-megabyte write asks for 2 MiB folios. On a host whose free memory is
/// fragmented, each of those allocations compacts memory and drains every
/// CPU's free page lists under the zone lock: writing a 50 MB executable that
/// way took from 50 ms to over a second (edit-loop-d-2432). Writes of at most
/// this size take smaller folios from the per-CPU lists.
pub(crate) const WRITE_CHUNK: usize = 256 << 10;

static DAMAGED_BODIES: AtomicU64 = AtomicU64::new(0);

pub(crate) fn body_damage_generation() -> u64 {
    DAMAGED_BODIES.load(Ordering::Acquire)
}

/// Write `parts` in order, as one stream, in writes of at most
/// [`WRITE_CHUNK`] bytes, without copying them into one buffer.
pub(crate) fn write_bounded(out: &mut impl Write, parts: &[&[u8]]) -> io::Result<()> {
    let mut rest = parts.to_vec();
    let mut first = 0;
    loop {
        while rest.get(first).is_some_and(|part| part.is_empty()) {
            first += 1;
        }
        if first == rest.len() {
            return Ok(());
        }
        let mut budget = WRITE_CHUNK;
        let window: Vec<IoSlice<'_>> = rest[first..]
            .iter()
            .map_while(|part| {
                let take = part.len().min(budget);
                budget -= take;
                (take > 0).then(|| IoSlice::new(&part[..take]))
            })
            .collect();
        let mut written = match out.write_vectored(&window) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => written,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        while written > 0 {
            let take = rest[first].len().min(written);
            rest[first] = &rest[first][take..];
            written -= take;
            if rest[first].is_empty() {
                first += 1;
            }
        }
    }
}

/// The domain of a record's address: its payload, framed as one part.
const RECORD: &str = "hirsel.store-record.v1";
/// The domain of a body's address: its head and its module's hash.
const BODY: &str = "hirsel.store-body.v1";
/// The domain of a selection's key: its name.
const SELECTION: &str = "hirsel.store-selection.v1";
/// The domain of a core module's hash: exactly its canonical serialization,
/// framed as one part. A body's IR entry starts with it, and a module no
/// body carries is hashed by it too.
const IR: &str = "hirsel.core-ir.v1";
/// The format of what the store's entries hold, which a depot's catalogs are
/// scoped by (`remote`).
pub(crate) const VERSION: u32 = 50;
/// A store's packs, beside its blobs and temporaries.
const PACKS: &str = "packs";

/// The kinds of a store's entries.
pub(crate) mod kind {
    /// A record: a payload under a key or its own address.
    pub(crate) const RECORD: u8 = 1;
    /// A body's head and its module's hash, under the body's address.
    pub(crate) const HEAD: u8 = 2;
    /// A body's module and debug rows, under the body's address.
    pub(crate) const IR: u8 = 3;
    /// A selection: the address selected under a name.
    pub(crate) const SELECTION: u8 = 4;
    /// A blob: bytes under their SHA-256, checked by the record naming them.
    pub(crate) const BLOB: u8 = 5;
    /// Depot metadata (`remote`): in a depot catalog, a row naming one of
    /// the builder's packs; in a local store, under the builder's origin, a
    /// catalog or a pack's index as received.
    pub(crate) const DEPOT: u8 = 6;
    /// Checked code object kinds start here (ObjectKind::code).
    pub(crate) const CODE: u8 = 7;
}
/// Temporaries, beside the records on the same filesystem (`Store::new`).
const TMP: &str = "tmp";
static NEXT: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
thread_local! {
    /// Every file this thread published: each is a create, write and rename.
    pub(crate) static WRITES: std::cell::RefCell<Vec<Durable>> = const { std::cell::RefCell::new(vec![]) };
}
/// Test crash points: a store root whose writer dies after its next `n`
/// renames. Every later publish into it fails before its rename and leaves
/// its temporary, as a killed writer's would.
#[cfg(test)]
pub(crate) static CRASH: std::sync::Mutex<Vec<(PathBuf, usize)>> = std::sync::Mutex::new(vec![]);
#[cfg(test)]
fn crashed(root: &Path) -> bool {
    let mut crash = CRASH.lock().unwrap();
    match crash.iter_mut().find(|(r, _)| r == root) {
        Some((_, 0)) => true,
        Some((_, n)) => {
            *n -= 1;
            false
        }
        None => false,
    }
}
#[cfg(test)]
thread_local! {
    /// Sweep the store once inside this thread's next temporary's create and
    /// lock, where another opener's sweep can fall: before the writer opens
    /// what it locks, or between that open and the lock.
    static SWEEP_BEFORE_LOCK: std::cell::Cell<Option<Window>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Debug)]
enum Window {
    BeforeOpen,
    BeforeLock,
}
#[cfg(test)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Durable {
    Record,
    Bare,
    Selection,
}
fn wrote(_what: &str) {
    #[cfg(test)]
    WRITES.with_borrow_mut(|w| {
        w.push(match _what {
            "record" => Durable::Record,
            "bare" => Durable::Bare,
            _ => Durable::Selection,
        })
    });
}
/// The read check of every stored byte.
pub(crate) fn checksum(bytes: &[u8]) -> u64 {
    XxHash3_64::oneshot(bytes)
}
fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
/// A record naming one blob: its address and read check.
fn encode_bare(bare: Bare) -> [u8; 40] {
    let mut bytes = [0; 40];
    bytes[..32].copy_from_slice(&bare.address.0);
    bytes[32..].copy_from_slice(&bare.check.to_le_bytes());
    bytes
}
fn decode_bare(bytes: &[u8]) -> Option<Bare> {
    (bytes.len() == 40).then(|| Bare {
        address: ContentHash(bytes[..32].try_into().unwrap()),
        check: word(bytes, 32),
    })
}
/// A bare object's name and the checksum a read verifies: the record that
/// names the object carries both, so the object's own bytes stay the plain
/// file a linker reads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Bare {
    pub address: ContentHash,
    pub check: u64,
}

/// Position in an archive payload, independent of its file envelope.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Record {
    pub start: u64,
    pub len: u64,
}
impl Record {
    pub fn bytes(self, archive: &[u8]) -> Option<&[u8]> {
        let start = usize::try_from(self.start).ok()?;
        let len = usize::try_from(self.len).ok()?;
        archive.get(start..start.checked_add(len)?)
    }
}
/// An entry's bytes, read from a store's packs or its package check's
/// spool.
pub(crate) type Entry = packs::Entry;

/// A body record read back whole: its IR entry and the module's hash its
/// head carries. The head is read by `Store::get_body_head`.
pub(crate) struct Body {
    ir: Entry,
    pub ir_hash: ContentHash,
}
impl Body {
    /// The module and then its debug rows.
    pub fn ir(&self) -> &[u8] {
        self.ir.as_ref()
    }
}
/// A body record's head, read without its IR (`Store::get_body_head`): the
/// head entry, which ends with the module's hash.
pub(crate) struct Head {
    entry: Entry,
    pub ir_hash: ContentHash,
}
impl Head {
    fn of(entry: Entry) -> Option<Self> {
        let at = entry.as_ref().len().checked_sub(32)?;
        let ir_hash = ContentHash(entry.as_ref()[at..].try_into().unwrap());
        Some(Self { entry, ir_hash })
    }
    pub fn head(&self) -> &[u8] {
        let bytes = self.entry.as_ref();
        &bytes[..bytes.len() - 32]
    }
}
/// What `Store::frame` and `Store::frame_body` make of a record, for
/// `Store::write_framed`.
pub(crate) enum Framed {
    Record(Vec<u8>),
    /// A body's head entry (the head and the module's hash) and its IR
    /// entry (the module and its debug rows).
    Body {
        head: Arc<[u8]>,
        ir: Arc<[u8]>,
    },
}
pub(crate) struct ArchiveWriter {
    // The binary output arena is appended once and written as one request batch.
    buffer: Vec<u8>,
}
impl Write for ArchiveWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl ArchiveWriter {
    pub fn record<T: serde::Serialize>(&mut self, row: &T) -> io::Result<Record> {
        hirsel_core_front::cost_scope!("non-check", "archive binary encoding");
        let start = self.buffer.len() as u64;
        encoding::write_fixed(&mut self.buffer, row)?;
        Ok(Record {
            start,
            len: self.buffer.len() as u64 - start,
        })
    }
}

#[derive(Clone)]
pub struct Store {
    root: PathBuf,
    /// A package check's request-local spool, which takes every entry in
    /// place of packs.
    records: Option<Arc<check_records::Records>>,
    /// The store's own packs (`Shared`); `None` with a spool.
    own: Option<Arc<Shared>>,
    image: bool,
    /// The read-only layer reads try first (`layer`): the packs of an
    /// image's shipped objects.
    shipped: Option<Arc<Shared>>,
    /// The principal whose mappings this store's entries carry: `LOCAL`, or
    /// the key id of the builder a std side was received from.
    origin: [u8; 32],
    /// The shared lock that keeps this store's root in place while it is
    /// open: a content store's identity lock (`collect::hold`), which keeps
    /// `cache clean` from renaming the root, or a package image's lock on its
    /// own directory (`collect::pin`), which keeps `gc` from evicting it. It
    /// is the last field so it is released after `own`, whose last drop
    /// commits packs into the root.
    lock: Option<Arc<File>>,
}

/// Whose key vouches for a store's packs.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Trust {
    /// A cache: the user's store key, which no copy of the cache carries.
    Cache,
    /// A product, made to be copied and installed: the public product key,
    /// so its trust is its filesystem's (`hpack::Key::product`).
    Product,
}

type OpenPacks = rustc_hash::FxHashMap<(PathBuf, Trust), std::sync::Weak<Shared>>;

/// One pack directory as this process uses it: every handle on the
/// directory shares it, so an entry one handle puts is one every other
/// reads. What was put is committed as one pack when the last handle drops
/// (or at `Store::commit`).
struct Shared {
    root: PathBuf,
    trust: Trust,
    packs: std::sync::Mutex<Option<packs::Packs>>,
}

impl Shared {
    /// The pack directory `root`, shared with every handle on it open in
    /// this process.
    fn of(root: PathBuf, trust: Trust) -> Arc<Self> {
        let mut open = Self::open().lock().unwrap();
        let at = (root, trust);
        if let Some(shared) = open.get(&at).and_then(std::sync::Weak::upgrade) {
            return shared;
        }
        open.retain(|_, shared| shared.strong_count() > 0);
        let shared = Arc::new(Self {
            root: at.0.clone(),
            trust,
            packs: Default::default(),
        });
        open.insert(at, Arc::downgrade(&shared));
        shared
    }

    /// Every pack directory open in this process, by root and trust.
    fn open() -> &'static std::sync::Mutex<OpenPacks> {
        static OPEN: std::sync::LazyLock<std::sync::Mutex<OpenPacks>> =
            std::sync::LazyLock::new(Default::default);
        &OPEN
    }

    fn with<T>(&self, use_packs: impl FnOnce(&mut packs::Packs) -> io::Result<T>) -> io::Result<T> {
        let mut packs = self.packs.lock().unwrap();
        let packs = match &mut *packs {
            Some(packs) => packs,
            None => packs.insert(match self.trust {
                Trust::Cache => packs::Packs::new(
                    self.root.clone(),
                    hpack::Key::user()?,
                    collect::pack_capacity(collect::capacity()?),
                ),
                Trust::Product => packs::Packs::product(self.root.clone()),
            }),
        };
        use_packs(packs).map_err(|error| store_io::failed(&self.root, &self.root, error))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // A cache's commit is best effort; a product's writer commits
        // (`Store::commit`) and sees its error.
        if let Some(packs) = self.packs.get_mut().unwrap() {
            let _ = packs.commit();
        }
    }
}

fn lock(file: &File, flags: libc::c_int) -> io::Result<bool> {
    loop {
        // SAFETY: `file` owns an open descriptor for the whole call.
        if unsafe { libc::flock(file.as_raw_fd(), flags) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EWOULDBLOCK) => return Ok(false),
            _ => return Err(error),
        }
    }
}
/// True when `path` still names the inode `file` holds: a store opened
/// between a temporary's create and its lock may have removed it.
fn still_named(path: &Path, file: &File) -> io::Result<bool> {
    let held = file.metadata()?;
    Ok(match fs::symlink_metadata(path) {
        Ok(named) => named.ino() == held.ino() && named.dev() == held.dev(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    })
}
/// A scratch directory in `<store>/tmp`, exclusively locked from its
/// create and removed with everything in it when dropped. Opening a store
/// removes every temporary it can lock without blocking, so a crashed
/// writer's leftovers go and a live writer's stay.
pub struct Scratch {
    path: PathBuf,
    _lock: File,
}
impl Scratch {
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// The descriptor of its lock, which a resident compiler's next image
    /// inherits with the path ([`Self::inherited`]).
    pub fn lock_fd(&self) -> std::os::fd::RawFd {
        self._lock.as_raw_fd()
    }
    /// The scratch directory a previous image of this process held at
    /// `path` under the lock descriptor `lock` it left open.
    pub fn inherited(path: PathBuf, lock: std::os::fd::OwnedFd) -> Self {
        Self {
            path,
            _lock: File::from(lock),
        }
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
impl Store {
    /// The flat store at `root`, a product's (`Trust::Product`).
    pub fn new(root: &Path) -> io::Result<Self> {
        Self::cas_artifact(root)
    }

    /// Open the store at `root`, creating it. A content store first takes
    /// its identity lock shared (`collect::hold`), then claims the root
    /// (`collect::claim`): `cache clean`, which takes the lock exclusive,
    /// never runs while it is open.
    fn open(root: &Path, trust: Trust) -> io::Result<Self> {
        let mut store = Self::flat(root, None, trust);
        let mut directories = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(directories.recursive(true), 0o700);
        if trust == Trust::Cache {
            if let Some(parent) = root.parent() {
                directories
                    .create(parent)
                    .map_err(|e| store.failed(parent, e))?;
            }
            store.lock = Some(Arc::new(collect::hold(root)?));
        }
        directories
            .create(root)
            .map_err(|e| store.failed(root, e))?;
        #[cfg(test)]
        collect::step()?;
        if trust == Trust::Cache {
            collect::claim(&store)?;
        }
        store.sweep()?;
        Ok(store)
    }

    /// The product store at `path` inside this content store's root
    /// (`products`), holding this store's identity lock while it is open.
    pub fn product_within(&self, path: &Path) -> io::Result<Self> {
        let mut product = Self::new(path)?;
        product.lock = self.lock.clone();
        Ok(product)
    }

    fn flat(root: &Path, records: Option<Arc<check_records::Records>>, trust: Trust) -> Self {
        Self {
            root: root.to_owned(),
            own: records
                .is_none()
                .then(|| Shared::of(root.join(PACKS), trust)),
            records,
            image: false,
            shipped: None,
            origin: hpack::LOCAL,
            lock: None,
        }
    }

    /// Open a flat record directory without creating it.
    pub fn flat_reader(root: &Path) -> Self {
        Self::flat(root, None, Trust::Cache)
    }

    pub(super) fn for_package_check() -> Self {
        Self::flat(
            Path::new(""),
            Some(Arc::new(check_records::Records::new())),
            Trust::Product,
        )
    }
    pub(crate) fn image(root: &Path) -> io::Result<Self> {
        let mut store = Self::pinned(root)?;
        store.image = true;
        Ok(store)
    }
    /// A package image's store at `root`, held open (`collect::pin`) so
    /// `gc` never evicts it while this store or a clone of it lives; its
    /// producer writes through one, its readers read through `image`.
    pub(crate) fn pinned(root: &Path) -> io::Result<Self> {
        let pin = collect::pin(root)?;
        let mut store = Self::cas_artifact(root)?;
        store.lock = Some(Arc::new(pin));
        Ok(store)
    }
    /// The `io::Error` for `error` on `path`, a file of this store: it names
    /// the path and, on a full filesystem, what ran out (`store_io`).
    pub(crate) fn failed(&self, path: &Path, error: io::Error) -> io::Error {
        store_io::failed(&self.root, path, error)
    }
    /// Remove each temporary no live writer holds. `tmp` is normally empty or
    /// absent, so this is one directory read.
    fn sweep(&self) -> io::Result<()> {
        collect::sweep_slab(&self.root)?;
        if self.own.as_ref().is_some_and(|s| s.trust == Trust::Product) {
            packs::Packs::sweep_product_tmp(&self.root.join(PACKS))
                .map_err(|e| self.failed(&self.root.join(PACKS).join(TMP), e))?;
        }
        let tmp = self.root.join(TMP);
        let entries = match fs::read_dir(&tmp) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(self.failed(&tmp, e)),
        };
        for entry in entries {
            let path = entry.map_err(|e| self.failed(&tmp, e))?.path();
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let at = |e| self.failed(&path, e);
            if !lock(&file, libc::LOCK_EX | libc::LOCK_NB).map_err(at)?
                || !still_named(&path, &file).map_err(at)?
            {
                continue;
            }
            let removed = if file.metadata().map_err(at)?.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match removed {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(at(e)),
                _ => {}
            }
        }
        Ok(())
    }
    fn tmp_name(&self) -> PathBuf {
        self.root.join(TMP).join(format!(
            "{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }
    /// Create `make(path)` under `tmp` and lock what `open(path)` returns,
    /// retrying when a concurrent sweep removed it before the lock: a sweep
    /// may remove it before `open` finds it, or before the lock holds it.
    /// `tmp` is made inside the root and never the root itself, so a store
    /// whose root is gone fails here rather than recreating it unclaimed.
    fn locked<T>(
        &self,
        make: impl Fn(&Path) -> io::Result<T>,
        open: impl Fn(&Path, &T) -> io::Result<File>,
    ) -> io::Result<(PathBuf, T, File)> {
        let tmp = self.root.join(TMP);
        match fs::create_dir(&tmp) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                return Err(self.failed(&tmp, e));
            }
            _ => {}
        }
        loop {
            let path = self.tmp_name();
            let at = |e| self.failed(&path, e);
            let made = make(&path).map_err(at)?;
            #[cfg(test)]
            let window = SWEEP_BEFORE_LOCK.take();
            #[cfg(test)]
            if window == Some(Window::BeforeOpen) {
                self.sweep()?;
            }
            let file = match open(&path, &made) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                file => file.map_err(at)?,
            };
            #[cfg(test)]
            if window == Some(Window::BeforeLock) {
                self.sweep()?;
            }
            lock(&file, libc::LOCK_EX).map_err(at)?;
            if still_named(&path, &file).map_err(at)? {
                return Ok((path, made, file));
            }
        }
    }
    /// A locked scratch directory under `tmp`, removed when dropped.
    pub fn scratch(&self) -> io::Result<Scratch> {
        let (path, (), lock) =
            self.locked(|path| fs::create_dir(path), |path, ()| File::open(path))?;
        Ok(Scratch { path, _lock: lock })
    }
    /// The store's directory.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
    /// Publish this process's pending entries before releasing a caller's
    /// record lock or handing the store to another process.
    pub fn commit(&self) -> io::Result<()> {
        match &self.own {
            Some(own) => own.with(packs::Packs::commit),
            None => Ok(()),
        }
    }
    /// The `kind` entry under `key` of this store's origin: the shipped
    /// layer's, else its own.
    fn entry(&self, kind: u8, key: ContentHash) -> io::Result<Option<Entry>> {
        if let Some(records) = &self.records {
            return Ok(records.read((kind, key.0))?.map(Entry::Pending));
        }
        // A shipped image writes its entries at the product's local origin.
        // Only the user's side is namespaced by the image identity.
        for (shared, origin) in [(&self.shipped, hpack::LOCAL), (&self.own, self.origin)] {
            if let Some(shared) = shared
                && let Some(entry) = shared.with(|packs| packs.get((kind, key.0), origin))?
            {
                crate::meter::count(crate::meter::Count::FilesOpened, 1);
                return Ok(Some(entry));
            }
        }
        Ok(None)
    }
    /// Whether the `kind` entry under `key` is present in memory or in any pack
    /// index (without reading or checksumming its payload bytes).
    pub(crate) fn has_entry(&self, kind: u8, key: ContentHash) -> io::Result<bool> {
        if let Some(records) = &self.records {
            return Ok(records.read((kind, key.0))?.is_some());
        }
        for (shared, origin) in [(&self.shipped, hpack::LOCAL), (&self.own, self.origin)] {
            if let Some(shared) = shared
                && shared.with(|packs| packs.has_entry((kind, key.0), origin))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// Put `bytes` as the `of` entry under `key`, replacing any.
    fn put_entry(&self, of: u8, key: ContentHash, bytes: Arc<[u8]>) -> io::Result<()> {
        self.put_entry_with(of, key, bytes, false)
    }
    /// Put `bytes` as a mutable `of` entry under `key`, assigning a store-local
    /// logical write revision in bounded caches.
    pub(crate) fn put_entry_mutable(
        &self,
        of: u8,
        key: ContentHash,
        bytes: Arc<[u8]>,
    ) -> io::Result<()> {
        self.put_entry_with(of, key, bytes, true)
    }
    fn put_entry_with(
        &self,
        of: u8,
        key: ContentHash,
        bytes: Arc<[u8]>,
        mutable: bool,
    ) -> io::Result<()> {
        let _timing = crate::meter::law_report::store_write();
        if let Some(records) = &self.records {
            return records.write((of, key.0), bytes);
        }
        #[cfg(test)]
        if crashed(&self.root) {
            return Err(io::Error::other("the test writer crashed"));
        }
        let own = self.own.as_ref().expect("a store with packs");
        own.with(|packs| {
            if mutable {
                packs.put_mutable((of, key.0), self.origin, bytes)
            } else {
                packs.put((of, key.0), self.origin, bytes)
            }
        })?;
        // A body is one record: its head entry counts it.
        match of {
            kind::SELECTION => wrote("selection"),
            kind::IR | kind::BLOB => {}
            _ => wrote("record"),
        }
        Ok(())
    }
    /// Put an immutable file's bytes as a keyed record without copying it onto the heap.
    pub(crate) fn put_keyed_file(&self, key: ContentHash, path: &Path) -> io::Result<()> {
        let _timing = crate::meter::law_report::store_write();
        if let Some(records) = &self.records {
            return records.write((kind::RECORD, key.0), Arc::from(fs::read(path)?));
        }
        #[cfg(test)]
        if crashed(&self.root) {
            return Err(io::Error::other("the test writer crashed"));
        }
        let own = self.own.as_ref().expect("a store with packs");
        own.with(|packs| packs.put_file((kind::RECORD, key.0), self.origin, path))?;
        wrote("record");
        Ok(())
    }
    /// The keys of every record this store holds of its origin.
    pub(crate) fn record_keys(&self) -> io::Result<Vec<ContentHash>> {
        let Some(own) = &self.own else {
            return Ok(Vec::new());
        };
        let names = own.with(|packs| packs.names(kind::RECORD, self.origin))?;
        Ok(names.into_iter().map(ContentHash).collect())
    }
    /// Where the record under `key` lives, for a message.
    pub fn describe(&self, key: ContentHash) -> String {
        format!("{} record {key}", self.root.join(PACKS).display())
    }
    /// Copy the record under `key` from `from`, if `from` holds it: a body's
    /// head and IR, or a plain record.
    pub(crate) fn adopt(&self, from: &Store, key: ContentHash) -> io::Result<()> {
        if let Some(entry) = from.entry(kind::RECORD, key)? {
            self.put_entry(kind::RECORD, key, Arc::from(entry.as_ref()))?;
        }
        if let (Some(head), Some(ir)) = (from.entry(kind::HEAD, key)?, from.entry(kind::IR, key)?) {
            self.write_framed(
                key,
                Framed::Body {
                    head: Arc::from(head.as_ref()),
                    ir: Arc::from(ir.as_ref()),
                },
            )?;
        }
        Ok(())
    }
    pub fn put(&self, bytes: &[u8]) -> io::Result<ContentHash> {
        let (hash, framed) = Self::frame(bytes);
        self.write_framed(hash, framed)?;
        Ok(hash)
    }
    pub(crate) fn archive(
        &self,
        emit: impl FnOnce(&mut ArchiveWriter) -> io::Result<()>,
    ) -> io::Result<ContentHash> {
        let mut writer = ArchiveWriter { buffer: Vec::new() };
        emit(&mut writer)?;
        let (hash, framed) = Self::frame_owned(writer.buffer);
        self.write_framed(hash, framed)?;
        Ok(hash)
    }
    /// A record of one payload and its address, the payload's digest.
    pub(crate) fn frame(payload: &[u8]) -> (ContentHash, Framed) {
        Self::frame_owned(payload.to_vec())
    }
    pub(crate) fn frame_owned(payload: Vec<u8>) -> (ContentHash, Framed) {
        hirsel_core_front::cost_scope!("non-check", "archive write and digest");
        let hash = ContentHash::of_parts(RECORD, [&payload[..]]);
        (hash, Framed::Record(payload))
    }
    /// This store with its entries carrying `origin`: a listed builder's key
    /// id for what was received from it (`remote`).
    pub(crate) fn origin(mut self, origin: ContentHash) -> Self {
        self.origin = origin.0;
        self
    }
    /// The hash of exactly a module's serialization (`IR`).
    pub(crate) fn ir_hash(ir: &[u8]) -> ContentHash {
        hirsel_core_front::cost_scope!("non-check", "archive write and digest");
        ContentHash::of_parts(IR, [ir])
    }
    /// A body record: `head` (whose buffer receives the trailing 32-byte module
    /// hash), then `ir_buf` holding `ir_len` bytes of encoded module followed by
    /// its encoded debug rows. Returns its address, the module's hash and the
    /// entries without copying the buffers a second time.
    pub(crate) fn frame_body_from_bufs(
        head: &mut Vec<u8>,
        ir_buf: &[u8],
        ir_len: usize,
    ) -> (ContentHash, ContentHash, Framed) {
        let ir_hash = Self::ir_hash(&ir_buf[..ir_len]);
        head.extend_from_slice(&ir_hash.0);
        hirsel_core_front::cost_scope!("non-check", "archive write and digest");
        let address = ContentHash::of_parts(BODY, [&head[..]]);
        (
            address,
            ir_hash,
            Framed::Body {
                head: Arc::from(head.as_slice()),
                ir: Arc::from(ir_buf),
            },
        )
    }
    #[cfg(test)]
    pub(crate) fn frame_body(
        head: &[u8],
        ir: &[u8],
        rows: &[u8],
    ) -> (ContentHash, ContentHash, Framed) {
        let mut head_buf = Vec::with_capacity(head.len() + 32);
        head_buf.extend_from_slice(head);
        let mut ir_buf = Vec::with_capacity(ir.len() + rows.len());
        ir_buf.extend_from_slice(ir);
        ir_buf.extend_from_slice(rows);
        Self::frame_body_from_bufs(&mut head_buf, &ir_buf, ir.len())
    }
    /// A body record read back under its address: its IR entry and the
    /// module's hash its head entry carries. Either missing or damaged is
    /// `None`.
    pub(crate) fn get_body(&self, key: ContentHash) -> io::Result<Option<Body>> {
        crate::meter::count(crate::meter::Count::BodyRecordsRead, 1);
        crate::meter::law_report::store_read(|| {
            let image = crate::meter::ImageRead::start(self.image);
            let Some(head) = self.get_body_head(key)? else {
                return Ok(None);
            };
            let Some(ir) = self.entry(kind::IR, key)? else {
                return Ok(None);
            };
            if let Some(image) = &image {
                image.opened();
                image.bytes(ir.as_ref().len());
            }
            if self.image {
                crate::meter::count(
                    crate::meter::Count::ImageBodyBytes,
                    ir.as_ref().len() as u64,
                );
            }
            Ok(Some(Body {
                ir,
                ir_hash: head.ir_hash,
            }))
        })
    }
    /// Retire a body whose IR failed its check behind a valid head, so the
    /// next request misses it and checks the body again: pack entries are
    /// never rewritten in place, so an empty head, which no read takes,
    /// replaces its head and is committed immediately so an error exit or
    /// crash cannot leave the damaged body alive.
    pub(crate) fn remove_damaged(&self, key: ContentHash) -> io::Result<()> {
        if let Some(records) = &self.records {
            records.remove((kind::HEAD, key.0));
        } else {
            self.put_entry_mutable(kind::HEAD, key, Arc::from(&[][..]))?;
            match self.commit() {
                Ok(()) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
                    ) => {}
                Err(error) => return Err(error),
            }
        }
        DAMAGED_BODIES.fetch_add(1, Ordering::Release);
        Ok(())
    }
    /// Put one framed record under its address.
    pub(crate) fn write_framed(&self, hash: ContentHash, framed: Framed) -> io::Result<()> {
        match framed {
            Framed::Record(payload) => self.put_entry(kind::RECORD, hash, Arc::from(payload)),
            Framed::Body { head, ir } => {
                let _timing = crate::meter::law_report::store_write();
                if let Some(records) = &self.records {
                    records.write((kind::IR, hash.0), ir)?;
                    return records.write((kind::HEAD, hash.0), head);
                }
                #[cfg(test)]
                if crashed(&self.root) {
                    return Err(io::Error::other("the test writer crashed"));
                }
                let own = self.own.as_ref().expect("a store with packs");
                own.with(|packs| {
                    packs.put_pair(
                        self.origin,
                        ((kind::IR, hash.0), ir, false),
                        ((kind::HEAD, hash.0), head, true),
                    )
                })?;
                wrote("record");
                Ok(())
            }
        }
    }
    pub fn get(&self, key: ContentHash) -> io::Result<Option<Vec<u8>>> {
        Ok(self.get_shared(key)?.map(|bytes| bytes.as_ref().to_vec()))
    }
    /// Read a record whose payload fits the supplied byte limit.
    pub fn get_bounded(&self, key: ContentHash, payload_limit: u64) -> io::Result<Option<Vec<u8>>> {
        Ok(self
            .get_shared(key)?
            .filter(|bytes| bytes.as_ref().len() as u64 <= payload_limit)
            .map(|bytes| bytes.as_ref().to_vec()))
    }
    /// Read a mutable record under the current pack inventory. A pack that
    /// this process still maps after another writer retired it cannot answer.
    pub fn get_current_bounded(
        &self,
        key: ContentHash,
        payload_limit: u64,
    ) -> io::Result<Option<Vec<u8>>> {
        let Some(own) = &self.own else {
            return self.get_bounded(key, payload_limit);
        };
        Ok(own
            .with(|packs| packs.get_current((kind::RECORD, key.0), self.origin))?
            .filter(|bytes| bytes.as_ref().len() as u64 <= payload_limit)
            .map(|bytes| bytes.as_ref().to_vec()))
    }
    /// A record's payload, read in place from its pack.
    pub(crate) fn get_shared(&self, key: ContentHash) -> io::Result<Option<Entry>> {
        crate::meter::law_report::store_read(|| {
            let image = crate::meter::ImageRead::start(self.image);
            let entry = self.entry(kind::RECORD, key)?;
            if let (Some(image), Some(entry)) = (&image, &entry) {
                image.opened();
                image.bytes(entry.as_ref().len());
            }
            Ok(entry)
        })
    }
    pub(crate) fn selection(&self, name: &str) -> io::Result<Option<ContentHash>> {
        let key = ContentHash::of_parts(SELECTION, [name.as_bytes()]);
        let Some(entry) = self.entry(kind::SELECTION, key)? else {
            return Ok(None);
        };
        Ok(<[u8; 32]>::try_from(entry.as_ref()).ok().map(ContentHash))
    }
    /// Select `address` under `name`: the entry's key is the name's digest,
    /// so a selection is found only under its own name.
    pub(crate) fn select(&self, name: &str, address: ContentHash) -> io::Result<()> {
        let key = ContentHash::of_parts(SELECTION, [name.as_bytes()]);
        self.put_entry_mutable(kind::SELECTION, key, Arc::from(&address.0[..]))
    }
}

/// Commit every store's packs this process holds (`Shared`): a request
/// does as it concludes, since a process may exit without dropping them.
pub fn commit_all() -> io::Result<()> {
    let open: Vec<_> = Shared::open()
        .lock()
        .unwrap()
        .values()
        .filter_map(std::sync::Weak::upgrade)
        .collect();
    let mut result = Ok(());
    for shared in open {
        if let Err(error) = shared.with(packs::Packs::commit)
            && result.is_ok()
        {
            result = Err(error);
        }
    }
    result
}

#[cfg(any(test, feature = "native-test-fixtures"))]
#[path = "store_test_ops.rs"]
mod test_ops;

#[cfg(test)]
mod tests;
