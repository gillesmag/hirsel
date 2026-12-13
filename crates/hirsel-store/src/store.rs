use hirsel_core_ids::{ContentHash, encoding};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use twox_hash::XxHash3_64;

#[path = "store/blob.rs"]
mod blob;
#[path = "store/check_records.rs"]
mod check_records;
#[path = "store/collect.rs"]
pub mod collect;
mod commit_work;
pub use commit_work::{CommitWork, enabled as commit_work_enabled, observe_commit};
pub mod hpack;
pub use packs::repro::compare_pack_stores;
#[path = "store/store_keyed.rs"]
mod keyed;
#[path = "store/layer.rs"]
mod layer;
pub use layer::LIBRARY_OBJECTS;
pub mod packs;
#[path = "store/read.rs"]
mod read;
#[path = "store/store_head.rs"]
mod store_head;
#[path = "store/store_io.rs"]
mod store_io;

pub use crate::bounded::{WRITE_CHUNK, write_bounded};

static DAMAGED_BODIES: AtomicU64 = AtomicU64::new(0);

pub fn body_damage_generation() -> u64 {
    DAMAGED_BODIES.load(Ordering::Acquire)
}

const RECORD: &str = "hirsel.store-record.v1";
const BODY: &str = "hirsel.store-body.v1";
const SELECTION: &str = "hirsel.store-selection.v1";
const IR: &str = "hirsel.core-ir.v1";
pub const VERSION: u32 = 53;
const PACKS: &str = "packs";

pub mod kind {
    pub const RECORD: u8 = 1;
    pub const HEAD: u8 = 2;
    pub const IR: u8 = 3;
    pub const SELECTION: u8 = 4;
    pub const BLOB: u8 = 5;
    pub const DEPOT: u8 = 6;
    pub const CODE: u8 = 7;
}
const TMP: &str = "tmp";
static NEXT: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-internals"))]
thread_local! {
    pub static WRITES: std::cell::RefCell<Vec<Durable>> = const { std::cell::RefCell::new(vec![]) };
}
#[cfg(any(test, feature = "test-internals"))]
pub static CRASH: std::sync::Mutex<Vec<(PathBuf, usize)>> = std::sync::Mutex::new(vec![]);
#[cfg(any(test, feature = "test-internals"))]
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
    static SWEEP_BEFORE_LOCK: std::cell::Cell<Option<Window>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Debug)]
enum Window {
    BeforeOpen,
    BeforeLock,
}
#[cfg(any(test, feature = "test-internals"))]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Durable {
    Record,
    Bare,
    Selection,
}
fn wrote(_what: &str) {
    #[cfg(any(test, feature = "test-internals"))]
    WRITES.with_borrow_mut(|w| {
        w.push(match _what {
            "record" => Durable::Record,
            "bare" => Durable::Bare,
            _ => Durable::Selection,
        })
    });
}
pub fn checksum(bytes: &[u8]) -> u64 {
    XxHash3_64::oneshot(bytes)
}
fn word(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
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
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Bare {
    pub address: ContentHash,
    pub check: u64,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct Record {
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
pub type Entry = packs::Entry;

pub struct Body {
    ir: Entry,
    pub ir_hash: ContentHash,
}
impl Body {
    pub fn ir(&self) -> &[u8] {
        self.ir.as_ref()
    }
}
pub struct Head {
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
pub enum Framed {
    Record(Vec<u8>),
    Body { head: Arc<[u8]>, ir: Arc<[u8]> },
}
pub struct ArchiveWriter {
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
        hirsel_core_ids::cost_scope!("non-check", "archive binary encoding");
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
    records: Option<Arc<check_records::Records>>,
    overlay: bool,
    own: Option<Arc<Shared>>,
    image: bool,
    shipped: Option<layer::Shipped>,
    origin: [u8; 32],
    /// Last field so it releases after `own`, whose last drop commits packs into the root.
    lock: Option<Arc<File>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Trust {
    Cache,
    Product,
}

type OpenPacks = rustc_hash::FxHashMap<(PathBuf, Trust), std::sync::Weak<Shared>>;

struct Shared {
    root: PathBuf,
    trust: Trust,
    packs: std::sync::Mutex<Option<packs::Packs>>,
    // A scratch check's records may outlive the image producer through a
    // retained check product or body. Keep the directory until the last handle.
    scratch: Option<tempfile::TempDir>,
}

impl Shared {
    fn of(root: PathBuf, trust: Trust) -> Arc<Self> {
        Self::acquire(root, trust, None)
    }

    fn acquire(root: PathBuf, trust: Trust, scratch: Option<tempfile::TempDir>) -> Arc<Self> {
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
            scratch,
        });
        open.insert(at, Arc::downgrade(&shared));
        shared
    }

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
                    collect::pack_capacity(collect::capacity(
                        self.root.parent().unwrap_or(&self.root),
                    )?),
                ),
                Trust::Product => packs::Packs::product(self.root.clone()),
            }),
        };
        use_packs(packs).map_err(|error| store_io::failed(&self.root, &self.root, error))
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if self.scratch.is_none()
            && let Some(packs) = self.packs.get_mut().unwrap()
        {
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
fn still_named(path: &Path, file: &File) -> io::Result<bool> {
    let held = file.metadata()?;
    Ok(match fs::symlink_metadata(path) {
        Ok(named) => named.ino() == held.ino() && named.dev() == held.dev(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    })
}
pub struct Scratch {
    path: PathBuf,
    _lock: File,
}
impl Scratch {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn lock_fd(&self) -> std::os::fd::RawFd {
        self._lock.as_raw_fd()
    }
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
    pub fn new(root: &Path) -> io::Result<Self> {
        Self::cas_artifact(root)
    }

    fn open(root: &Path, trust: Trust) -> io::Result<Self> {
        let mut store = Self::flat(root, Some(Shared::of(root.join(PACKS), trust)));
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

    pub fn product_within(&self, path: &Path) -> io::Result<Self> {
        let mut product = Self::new(path)?;
        product.lock = self.lock.clone();
        Ok(product)
    }

    fn flat(root: &Path, own: Option<Arc<Shared>>) -> Self {
        Self {
            root: root.to_owned(),
            records: own
                .is_none()
                .then(|| Arc::new(check_records::Records::new())),
            own,
            overlay: false,
            image: false,
            shipped: None,
            origin: hpack::LOCAL,
            lock: None,
        }
    }

    pub fn temporary_product() -> io::Result<Self> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path().to_owned();
        let packs = Shared::acquire(root.join(PACKS), Trust::Product, Some(scratch));
        Ok(Self::flat(&root, Some(packs)))
    }

    pub fn flat_reader(root: &Path) -> Self {
        Self::flat(root, Some(Shared::of(root.join(PACKS), Trust::Cache)))
    }

    pub fn for_package_check() -> Self {
        Self::flat(Path::new(""), None)
    }
    pub fn image(root: &Path) -> io::Result<Self> {
        let mut store = Self::pinned(root)?;
        store.image = true;
        Ok(store)
    }
    pub fn pinned(root: &Path) -> io::Result<Self> {
        let pin = collect::pin(root)?;
        let mut store = Self::cas_artifact(root)?;
        store.lock = Some(Arc::new(pin));
        Ok(store)
    }
    pub fn failed(&self, path: &Path, error: io::Error) -> io::Error {
        store_io::failed(&self.root, path, error)
    }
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
    /// `tmp` is created inside the root (never the root itself) so a removed
    /// root fails rather than recreating unclaimed.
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
    pub fn scratch(&self) -> io::Result<Scratch> {
        let (path, (), lock) =
            self.locked(|path| fs::create_dir(path), |path, ()| File::open(path))?;
        Ok(Scratch { path, _lock: lock })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// Publish this process's pending entries before releasing a caller's
    /// record lock or handing the store to another process.
    pub fn commit(&self) -> io::Result<()> {
        match &self.own {
            Some(own) if !self.overlay => own.with(packs::Packs::commit),
            _ => Ok(()),
        }
    }
    /// Packs index records and body heads apart from source text and IR for cold read-ahead.
    pub fn commit_image(&self, index: impl IntoIterator<Item = ContentHash>) -> io::Result<()> {
        if self.overlay {
            return Ok(());
        }
        let own = self
            .own
            .as_ref()
            .filter(|shared| shared.trust == Trust::Product)
            .ok_or_else(|| io::Error::other("indexed publication needs a product store"))?;
        let index: rustc_hash::FxHashSet<_> = index.into_iter().map(|key| key.0).collect();
        own.with(|packs| {
            packs.commit_product(|(kind, key)| {
                matches!(kind, kind::HEAD | kind::SELECTION)
                    || (kind == kind::RECORD && index.contains(&key))
            })
        })
    }
    pub fn put_entry(&self, of: u8, key: ContentHash, bytes: Arc<[u8]>) -> io::Result<()> {
        self.put_entry_with(of, key, bytes, false)
    }
    pub fn put_entry_mutable(&self, of: u8, key: ContentHash, bytes: Arc<[u8]>) -> io::Result<()> {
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
        #[cfg(any(test, feature = "test-internals"))]
        if crashed(&self.root) {
            return Err(io::Error::other("the test writer crashed"));
        }
        let own = self.own.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "signed package is read-only",
            )
        })?;
        own.with(|packs| {
            if mutable {
                packs.put_mutable((of, key.0), self.origin, bytes)
            } else {
                packs.put((of, key.0), self.origin, bytes)
            }
        })?;
        match of {
            kind::SELECTION => wrote("selection"),
            kind::IR | kind::BLOB => {}
            _ => wrote("record"),
        }
        Ok(())
    }
    pub fn put_keyed_file(&self, key: ContentHash, path: &Path) -> io::Result<()> {
        self.put_file(kind::RECORD, key, path)?;
        wrote("record");
        Ok(())
    }
    fn put_file(&self, of: u8, key: ContentHash, path: &Path) -> io::Result<()> {
        let _timing = crate::meter::law_report::store_write();
        if let Some(records) = &self.records {
            return records.write((of, key.0), Arc::from(fs::read(path)?));
        }
        #[cfg(any(test, feature = "test-internals"))]
        if crashed(&self.root) {
            return Err(io::Error::other("the test writer crashed"));
        }
        let own = self.own.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "signed package is read-only",
            )
        })?;
        own.with(|packs| packs.put_file((of, key.0), self.origin, path))
    }
    pub fn has_nonlocal_origin(&self) -> bool {
        self.origin != hpack::LOCAL
    }

    pub fn keys(&self, kind: u8) -> io::Result<Vec<ContentHash>> {
        let Some(own) = &self.own else {
            return Ok(Vec::new());
        };
        let names = own.with(|packs| packs.names(kind, self.origin))?;
        Ok(names.into_iter().map(ContentHash).collect())
    }
    pub fn record_keys(&self) -> io::Result<Vec<ContentHash>> {
        self.keys(kind::RECORD)
    }
    pub fn describe(&self, key: ContentHash) -> String {
        format!("{} record {key}", self.root.join(PACKS).display())
    }
    pub fn adopt(&self, from: &Store, key: ContentHash) -> io::Result<()> {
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
    pub fn archive(
        &self,
        emit: impl FnOnce(&mut ArchiveWriter) -> io::Result<()>,
    ) -> io::Result<ContentHash> {
        let mut writer = ArchiveWriter { buffer: Vec::new() };
        emit(&mut writer)?;
        let (hash, framed) = Self::frame_owned(writer.buffer);
        self.write_framed(hash, framed)?;
        Ok(hash)
    }
    pub fn frame(payload: &[u8]) -> (ContentHash, Framed) {
        Self::frame_owned(payload.to_vec())
    }
    pub fn frame_owned(payload: Vec<u8>) -> (ContentHash, Framed) {
        hirsel_core_ids::cost_scope!("non-check", "archive write and digest");
        let hash = ContentHash::of_parts(RECORD, [&payload[..]]);
        (hash, Framed::Record(payload))
    }
    pub fn origin(mut self, origin: ContentHash) -> Self {
        self.origin = origin.0;
        self
    }
    pub fn ir_hash(ir: &[u8]) -> ContentHash {
        hirsel_core_ids::cost_scope!("non-check", "archive write and digest");
        ContentHash::of_parts(IR, [ir])
    }
    pub fn frame_body_from_bufs(
        head: &mut Vec<u8>,
        ir_buf: &[u8],
        ir_len: usize,
    ) -> (ContentHash, ContentHash, Framed) {
        let ir_hash = Self::ir_hash(&ir_buf[..ir_len]);
        head.extend_from_slice(&ir_hash.0);
        hirsel_core_ids::cost_scope!("non-check", "archive write and digest");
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
    #[cfg(any(test, feature = "test-internals"))]
    pub fn frame_body(head: &[u8], ir: &[u8], rows: &[u8]) -> (ContentHash, ContentHash, Framed) {
        let mut head_buf = Vec::with_capacity(head.len() + 32);
        head_buf.extend_from_slice(head);
        let mut ir_buf = Vec::with_capacity(ir.len() + rows.len());
        ir_buf.extend_from_slice(ir);
        ir_buf.extend_from_slice(rows);
        Self::frame_body_from_bufs(&mut head_buf, &ir_buf, ir.len())
    }
    pub fn get_body(&self, key: ContentHash) -> io::Result<Option<Body>> {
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
    /// Writes and immediately commits an empty-head tombstone (packs are never rewritten in place).
    pub fn remove_damaged(&self, key: ContentHash) -> io::Result<()> {
        if let Some(records) = &self.records {
            if self.overlay {
                return records.retire_head((kind::HEAD, key.0));
            }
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
    pub fn write_framed(&self, hash: ContentHash, framed: Framed) -> io::Result<()> {
        match framed {
            Framed::Record(payload) => self.put_entry(kind::RECORD, hash, Arc::from(payload)),
            Framed::Body { head, ir } => {
                let _timing = crate::meter::law_report::store_write();
                if let Some(records) = &self.records {
                    records.write((kind::IR, hash.0), ir)?;
                    return records.write((kind::HEAD, hash.0), head);
                }
                #[cfg(any(test, feature = "test-internals"))]
                if crashed(&self.root) {
                    return Err(io::Error::other("the test writer crashed"));
                }
                let own = self.own.as_ref().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "signed package is read-only",
                    )
                })?;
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
    pub fn get_bounded(&self, key: ContentHash, payload_limit: u64) -> io::Result<Option<Vec<u8>>> {
        Ok(self
            .get_shared(key)?
            .filter(|bytes| bytes.as_ref().len() as u64 <= payload_limit)
            .map(|bytes| bytes.as_ref().to_vec()))
    }
    pub fn get_shared(&self, key: ContentHash) -> io::Result<Option<Entry>> {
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
    pub fn selection(&self, name: &str) -> io::Result<Option<ContentHash>> {
        let key = ContentHash::of_parts(SELECTION, [name.as_bytes()]);
        let Some(entry) = self.entry(kind::SELECTION, key)? else {
            return Ok(None);
        };
        Ok(<[u8; 32]>::try_from(entry.as_ref()).ok().map(ContentHash))
    }
    pub fn select(&self, name: &str, address: ContentHash) -> io::Result<()> {
        let key = ContentHash::of_parts(SELECTION, [name.as_bytes()]);
        self.put_entry_mutable(kind::SELECTION, key, Arc::from(&address.0[..]))
    }
}

/// Call before process exit, which may skip dropping `Shared` handles.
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
#[path = "store/store_test_ops.rs"]
mod test_ops;

#[cfg(test)]
mod tests;
