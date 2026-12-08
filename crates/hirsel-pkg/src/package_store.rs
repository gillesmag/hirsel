use crate::package_content::{
    ARCHIVE_LIMIT, CONTENT_LIMIT, Content, Id, Library, PackageArchive, Root,
};
use crate::package_manifest::SourceLocation;

use crate::package_files::{FileId, open_directory};
use bytes::BytesMut;
use rustix::fs::{Mode, OFlags, mkdirat, openat};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once, OnceLock};

#[derive(Clone)]
pub struct PackageStore {
    path: PathBuf,
    read_only_cache: Option<PathBuf>,
}

pub enum Entry {
    Present(Library),
    Missing,
    Damaged,
}

/// Emit physical package work for an opted-in diagnostic run.
pub fn trace_work(work: impl FnOnce() -> serde_json::Value) {
    if std::env::var_os("HIRSEL_TRACE_PACKAGE_WORK").is_some_and(|value| value == "1") {
        eprintln!("hirsel-package-work {}", work());
    }
}

impl PackageStore {
    pub fn new(path: Option<PathBuf>) -> Result<Self, &'static str> {
        let path = match path {
            Some(path) => path,
            None => hirsel_config_schema::user_config::CacheDir::Packages
                .path()
                .map_err(|_| "package store needs an absolute XDG_CACHE_HOME or HOME, or pass --package-store DIR")?,
        };
        Ok(Self {
            path,
            read_only_cache: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read_only_cache(&self) -> Option<&Path> {
        self.read_only_cache.as_deref()
    }

    /// Keep a command's writes in a scratch store while retaining its normal
    /// package cache and prior authenticated registry checkpoints for reads.
    pub fn with_temporary_cache(mut self, scratch: PathBuf) -> Self {
        self.read_only_cache = Some(std::mem::replace(&mut self.path, scratch));
        self
    }

    pub fn read(&self, root: Root) -> io::Result<Entry> {
        self.read_batch(&[root])
            .remove(&root)
            .expect("requested entry")
    }

    /// Independent captures may finish out of order. The resolver consumes their results
    /// in graph order, including I/O and validation errors.
    pub fn read_batch(&self, roots: &[Root]) -> BTreeMap<Root, io::Result<Entry>> {
        let mut entries = self.read_batch_at(&self.path, roots);
        if let Some(cache) = &self.read_only_cache {
            let missing: Vec<_> = entries
                .iter()
                .filter_map(|(root, entry)| matches!(entry, Ok(Entry::Missing)).then_some(*root))
                .collect();
            entries.extend(self.read_batch_at(cache, &missing));
        }
        entries
    }

    fn read_batch_at(&self, path: &Path, roots: &[Root]) -> BTreeMap<Root, io::Result<Entry>> {
        let workers = if roots.len() < 4 {
            1
        } else {
            hirsel_guard::jobs().min(4)
        };
        let chunk = roots.len().div_ceil(workers).max(4);
        if roots.len() <= chunk {
            return read_entries(path, roots);
        }
        std::thread::scope(|scope| {
            let workers: Vec<_> = roots
                .chunks(chunk)
                .map(|roots| scope.spawn(|| read_entries(path, roots)))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("package store reader panicked"))
                .collect()
        })
    }

    pub fn install(&self, archive: &PackageArchive) -> io::Result<()> {
        for (root, library) in &archive.entries {
            self.install_entry(*root, &library.encoded)?;
        }
        Ok(())
    }

    pub fn install_entry(&self, root: Root, encoded: &[u8]) -> io::Result<bool> {
        fs::create_dir_all(&self.path)?;
        let directory = open_directory(&self.path)?;
        let path = entry_path(root);
        let shard = path.parent().unwrap();
        match mkdirat(&directory, shard, Mode::from_raw_mode(0o777)) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(error) => return Err(error.into()),
        }
        let shard = open_shard(&directory, shard)?;
        let name = path.file_name().unwrap();
        if let Ok(mut file) = open_entry(&shard, name)
            && file.metadata()?.is_file()
        {
            let mut buffer = [0; 16384];
            if file.metadata()?.len() == encoded.len() as u64
                && encoded.chunks(buffer.len()).all(|chunk| {
                    let bytes = &mut buffer[..chunk.len()];
                    file.read_exact(bytes).is_ok() && bytes == chunk
                })
            {
                return Ok(false);
            }
        }
        let path = hirsel_host_tools::fd_path(&shard)?.join(name);
        crate::fs::atomic_write(&path, encoded)?;
        directory.sync_all()?;
        Ok(true)
    }

    /// Whether a store or vendored entry answers a binding of `root` that declares `source`.
    /// A git source is answered only by the commit record its verified fetch wrote, in this
    /// store or the toolchain's vendored store (GIT-12): an entry some other locator supplied
    /// is not a hit for it.
    pub fn supplies(&self, source: Option<&SourceLocation>, root: Root) -> io::Result<bool> {
        let Some(source @ SourceLocation::Git(_)) = source else {
            return Ok(true);
        };
        let spelling = source.to_string();
        let digest = crate::package_content::archive_digest(spelling.as_bytes());
        if crate::package_content::vendored_record(digest) == Some(root) {
            return Ok(true);
        }
        let relative = commit_path(&spelling);
        let record = fs::read(self.path.join(&relative)).or_else(|error| {
            if let Some(cache) = &self.read_only_cache
                && error.kind() == io::ErrorKind::NotFound
            {
                return fs::read(cache.join(relative));
            }
            Err(error)
        });
        match record {
            Ok(bytes) => Ok(bytes == root.0),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Records that the git source spelled `spelling` packs to `root`, once that root's
    /// verified bundle is admitted. Other sources keep no record.
    pub fn record(&self, spelling: &str, root: Root) -> io::Result<()> {
        if !spelling.starts_with("git:") {
            return Ok(());
        }
        let path = self.path.join(commit_path(spelling));
        fs::create_dir_all(path.parent().unwrap())?;
        crate::fs::atomic_write(&path, &root.0)
    }

    pub fn output_alias(
        &self,
        parent: FileId,
        name: &std::ffi::OsStr,
        archive: &PackageArchive,
    ) -> bool {
        archive.entries.keys().any(|root| {
            let relative = entry_path(*root);
            relative.file_name() == Some(name)
                && self
                    .path
                    .join(relative.parent().unwrap())
                    .metadata()
                    .is_ok_and(|dir| FileId::of(&dir) == parent)
        })
    }

    pub fn identities_include(&self, id: FileId) -> io::Result<bool> {
        let files = match fs::read_dir(&self.path) {
            Ok(files) => files,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        for shard in files {
            let shard = shard?;
            if !shard.file_type()?.is_dir() || !hex_name(&shard.file_name(), 2) {
                continue;
            }
            for entry in fs::read_dir(shard.path())? {
                let entry = entry?;
                if hex_name(&entry.file_name(), 62)
                    && fs::metadata(entry.path()).is_ok_and(|meta| FileId::of(&meta) == id)
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

enum StoreFile {
    Readable(File, usize),
    Missing,
    Damaged,
}

fn open_store_file(path: &Path, directory: &mut Option<File>, root: Root) -> io::Result<StoreFile> {
    let directory = match directory {
        Some(file) => file,
        None => match open_directory(path) {
            Ok(file) => directory.insert(file),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(StoreFile::Missing),
            Err(error) => return Err(error),
        },
    };
    let path = entry_path(root);
    let file = match open_shard(directory, path.parent().unwrap())
        .and_then(|shard| open_entry(&shard, path.file_name().unwrap()))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(StoreFile::Missing),
        Err(error) if matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)) => {
            return Err(error);
        }
        Err(_) => return Ok(StoreFile::Damaged),
    };
    let metadata = file.metadata()?;
    if metadata.is_file() && metadata.len() <= CONTENT_LIMIT as u64 {
        Ok(StoreFile::Readable(file, metadata.len() as usize))
    } else {
        Ok(StoreFile::Damaged)
    }
}

fn read_entries(path: &Path, roots: &[Root]) -> BTreeMap<Root, io::Result<Entry>> {
    let mut results = BTreeMap::new();
    let mut directory = None;
    let mut files = Vec::new();
    let mut total = 0;
    for &root in roots {
        let mut opened = open_store_file(path, &mut directory, root);
        if opened
            .as_ref()
            .is_err_and(|error| matches!(error.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)))
            && !files.is_empty()
        {
            capture_entries(&mut files, total, &mut results);
            total = 0;
            opened = open_store_file(path, &mut directory, root);
        }
        let result = match opened {
            Ok(StoreFile::Readable(file, length)) => {
                if total + length + 1 > 8 << 20 {
                    capture_entries(&mut files, total, &mut results);
                    total = 0;
                }
                files.push((root, file, length));
                total += length + 1;
                continue;
            }
            Ok(StoreFile::Missing) => Ok(Entry::Missing),
            Ok(StoreFile::Damaged) => Ok(Entry::Damaged),
            Err(error) => Err(error),
        };
        results.insert(root, result);
    }
    capture_entries(&mut files, total, &mut results);
    results
}

fn capture_entries(
    files: &mut Vec<(Root, File, usize)>,
    total: usize,
    results: &mut BTreeMap<Root, io::Result<Entry>>,
) {
    if files.is_empty() {
        return;
    }
    let mut buffer = BytesMut::with_capacity(total);
    hirsel_host_tools::prefault_capture(&mut buffer.spare_capacity_mut()[..total]);
    for (root, file, length) in files.drain(..) {
        let tail = buffer.split_off(length + 1);
        results.insert(root, capture(file, length, root, buffer));
        buffer = tail;
    }
}

#[derive(Debug)]
pub struct UnsatisfiedMinimum {
    pub subject: Option<(Id, crate::package_manifest::name::Version)>,
    pub required: hirsel_core_ids::hirsel_version::Core,
    pub running: &'static hirsel_core_ids::hirsel_version::HirselVersion,
}

impl std::fmt::Display for UnsatisfiedMinimum {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "requires Hirsel {} or later; this is Hirsel {}",
            self.required, self.running
        )
    }
}

impl std::error::Error for UnsatisfiedMinimum {}

fn capture(file: File, length: usize, root: Root, mut buffer: BytesMut) -> io::Result<Entry> {
    let needed = length + 1;
    let spare = &mut buffer.spare_capacity_mut()[..needed];
    let mut read = 0;
    while read < needed {
        match rustix::io::read(&file, &mut spare[read..]) {
            Ok(([], _)) => break,
            Ok((filled, _)) => read += filled.len(),
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return Ok(Entry::Damaged),
        }
    }
    if read != length {
        return Ok(Entry::Damaged);
    }
    // SAFETY: read initialized exactly the first length bytes, leaving the EOF probe.
    unsafe { buffer.set_len(length) };
    let encoded = buffer.freeze();
    if Root::of(&encoded) != root {
        return Ok(Entry::Damaged);
    }
    let running = crate::installed::running_version()?;
    match Content::decode_for(&encoded, false, running) {
        Ok(content) => Ok(Entry::Present(Library { content, encoded })),
        Err(_) => match Content::unsatisfied_minimum(&encoded, running) {
            Some(required) => Err(io::Error::other(UnsatisfiedMinimum {
                subject: Content::minimum_subject(&encoded),
                required,
                running,
            })),
            None => Ok(Entry::Damaged),
        },
    }
}

/// Decodes and verifies a fetched archive's bytes (section 7 steps 1 to 3).
pub fn decode(id: &Id, pin: Root, source: &str, bytes: Vec<u8>) -> Result<PackageArchive, String> {
    let archive = PackageArchive::decode_as(bytes.into(), false)
        .map_err(|error| format!("{id}: {source} is not a package archive: {error}"))?;
    archive.expect_root(id, pin, source)?;
    Ok(archive)
}

fn open_shard(directory: &File, name: &Path) -> io::Result<File> {
    Ok(openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn open_entry(shard: &File, name: &std::ffi::OsStr) -> io::Result<File> {
    Ok(openat(
        shard,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

fn entry_path(root: Root) -> PathBuf {
    let hex = hirsel_core_ids::hex::encode(&root.0);
    Path::new(&hex[..2]).join(&hex[2..])
}

/// The commit record of a git source: `git/<64 hex>`, the SHA-256 of its source spelling.
fn commit_path(spelling: &str) -> PathBuf {
    let digest = crate::package_content::archive_digest(spelling.as_bytes());
    Path::new("git").join(hirsel_core_ids::hex::encode(&digest))
}

fn hex_name(name: &std::ffi::OsStr, len: usize) -> bool {
    name.as_encoded_bytes().len() == len
        && name
            .as_encoded_bytes()
            .iter()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// A request's authority to use HTTP and its lazy connection pool.
#[derive(Clone)]
pub struct Transport(Option<Arc<HttpPools>>);

#[derive(Default)]
struct HttpPools {
    url: OnceLock<Pool>,
    registry: OnceLock<Pool>,
    notice: Option<NetworkNotice>,
}

struct NetworkNotice {
    once: Once,
    start: Box<dyn Fn() + Send + Sync>,
}

impl HttpPools {
    fn notice(&self) {
        if let Some(notice) = &self.notice {
            notice.once.call_once(&notice.start);
        }
    }
}

type Pool = Result<ureq::Agent, hirsel_http::NoTrustRoots>;

impl Transport {
    pub fn offline() -> Self {
        Self(None)
    }

    pub fn online() -> Self {
        Self(Some(Arc::default()))
    }

    /// Run `start` before the first network request, shared by all clones and both HTTP pools.
    pub fn online_with_notice(start: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(HttpPools {
            notice: Some(NetworkNotice {
                once: Once::new(),
                start: Box::new(start),
            }),
            ..HttpPools::default()
        })))
    }

    pub fn with_agent(agent: ureq::Agent) -> Self {
        Self(Some(Arc::new(HttpPools {
            url: OnceLock::from(Ok(agent.clone())),
            registry: OnceLock::from(Ok(agent)),
            notice: None,
        })))
    }

    pub fn is_offline(&self) -> bool {
        self.0.is_none()
    }

    /// `Ok(None)` offline; an error when the host has no usable TLS trust roots.
    pub fn agent(&self) -> Result<Option<&ureq::Agent>, hirsel_http::NoTrustRoots> {
        let Some(pools) = &self.0 else {
            return Ok(None);
        };
        match pools.url.get_or_init(|| http_agent(None)) {
            Ok(agent) => {
                pools.notice();
                Ok(Some(agent))
            }
            Err(error) => Err(error.clone()),
        }
    }

    pub fn registry_agent(
        &self,
        workers: usize,
    ) -> Result<Option<&ureq::Agent>, hirsel_http::NoTrustRoots> {
        let Some(pools) = &self.0 else {
            return Ok(None);
        };
        match pools.registry.get_or_init(|| http_agent(Some(workers))) {
            Ok(agent) => {
                pools.notice();
                Ok(Some(agent))
            }
            Err(error) => Err(error.clone()),
        }
    }
}

/// The host's roots, the proxy from the environment, and the package source stall bound.
fn http_agent(workers: Option<usize>) -> Pool {
    let per_host =
        workers.unwrap_or(hirsel_config_schema::launch::FETCH_WORKERS.default.unwrap() as usize);
    hirsel_http::package_agent(per_host, workers)
}

/// One GET of a URL source, following only HTTPS redirects. The archive reader
/// inflates and hashes each entry directly from the bounded response body.
pub fn fetch_https(
    transport: &Transport,
    url: &str,
    receive: &mut dyn FnMut(usize) -> Result<(), String>,
    who: &str,
) -> Result<(PackageArchive, usize), String> {
    let agent = transport
        .agent()
        .map_err(|error| format!("{who}fetching {url} failed: {error}"))?
        .ok_or("--offline does not fetch")?;
    let mut response = hirsel_http::package_archive_request(agent.get(url))
        .call()
        .map_err(|error| {
            let reason = if matches!(error, ureq::Error::Timeout(_)) {
                "the server sent nothing for 60 s".to_owned()
            } else {
                error.to_string()
            };
            format!("{who}fetching {url} failed: {reason}")
        })?;
    if response
        .body()
        .content_length()
        .is_some_and(|len| len > ARCHIVE_LIMIT as u64)
    {
        return Err(format!(
            "{who}fetching {url} failed: over the limit of {ARCHIVE_LIMIT} bytes"
        ));
    }

    let mut reader = response.body_mut().as_reader();
    let mut failure = None;
    let body = CountedBody {
        reader: &mut reader,
        receive,
        failure: &mut failure,
    };
    let archive = PackageArchive::read(body, false);
    match failure {
        Some(error) => Err(format!("{who}fetching {url} failed: {error}")),
        None => {
            archive.map_err(|error| format!("{who}url:{url} is not a package archive: {error}"))
        }
    }
}

struct CountedBody<'a, R> {
    reader: R,
    receive: &'a mut dyn FnMut(usize) -> Result<(), String>,
    failure: &'a mut Option<String>,
}

impl<R: Read> Read for CountedBody<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let result = self.reader.read(bytes).and_then(|n| {
            (self.receive)(n).map_err(io::Error::other)?;
            Ok(n)
        });
        if let Err(error) = &result
            && error.kind() != io::ErrorKind::Interrupted
        {
            let message = error.to_string();
            *self.failure = Some(
                if error.kind() == io::ErrorKind::TimedOut
                    || message.contains("timeout")
                    || message.contains("timed out")
                {
                    "the server sent nothing for 60 s".into()
                } else {
                    message
                },
            );
        }
        result
    }
}

pub type Libraries = BTreeMap<Root, Library>;
