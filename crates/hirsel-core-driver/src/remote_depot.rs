//! A depot as a session reads it: its endpoint, every listed builder's
//! catalog and pack indexes, and the entries a lookup fetches.
//!
//! An endpoint is an HTTP(S) server or a `file://` directory. A server
//! answers a ranged `GET` with 206, tags a catalog with an `ETag`, answers
//! `If-None-Match` with 304, and refuses with 412 a `PUT` whose
//! `If-None-Match: *` or `If-Match` does not hold. A directory is read by
//! `pread`; its tag is the SHA-256 of the file, and a write holds the
//! directory's `.lock` while it checks its condition and renames its file
//! in.
use super::{Builder, Kind, Policy, Remote, Root, blob_names};
use crate::store::hpack::{self, Pack};
use crate::store::{Bare, Store, checksum, kind};
use hirsel_core_ids::ContentHash;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Instant;

pub(super) fn http_uri(url: &str) -> Result<ureq::http::Uri, String> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| "invalid depot URL")?;
    if !matches!(uri.scheme_str(), Some("http" | "https"))
        || uri.host().is_none_or(str::is_empty)
        || uri
            .authority()
            .is_some_and(|authority| authority.as_str().contains('@'))
        || uri.query().is_some()
    {
        return Err("depot URL requires HTTP(S) or file:///absolute/path and cannot contain credentials or a query".into());
    }
    Ok(uri)
}

fn bearer(
    auth: Option<&hirsel_config_schema::user_v1::DepotAuth>,
) -> Result<Option<ureq::http::HeaderValue>, String> {
    use hirsel_config_schema::user_v1::{Binding, DepotAuth};
    let Some(DepotAuth::Bearer(source)) = auth else {
        return Ok(None);
    };
    let token = match source {
        Binding::Environment(name) => {
            if name.is_empty() || name.contains(['=', '\0']) {
                return Err("invalid depot token environment name".into());
            }
            std::env::var(name).map_err(|_| "depot token environment variable unavailable")?
        }
        Binding::Sealed(_) => {
            return Err("sealed depot tokens are not supported; use env or file binding".into());
        }
        Binding::File(path) => {
            fs::read_to_string(path).map_err(|_| "depot token file unavailable")?
        }
    };
    let token = token
        .strip_suffix("\r\n")
        .or_else(|| token.strip_suffix('\n'))
        .unwrap_or(&token);
    let value = token.trim_end_matches('=');
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
    {
        return Err("invalid depot Bearer token".into());
    }
    let mut header = ureq::http::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "invalid depot Bearer token")?;
    header.set_sensitive(true);
    Ok(Some(header))
}

/// Two entries of one pack closer than this are fetched by one range.
const GAP: u64 = 16 << 10;

/// The directory of a `file://` endpoint `url`.
pub(super) fn directory(url: &str) -> Option<&Path> {
    let path = Path::new(url.strip_prefix("file://")?);
    (path.is_absolute() && path.file_name().is_some()).then_some(path)
}

/// Where the pack named `name` lives in `root`.
pub(super) fn pack_path(root: &Root, name: [u8; 32]) -> String {
    format!("{}p/{}", root.prefix, ContentHash(name))
}

/// Where `builder`'s catalog under `root` lives.
pub(super) fn catalog_path(remote: &Remote, root: &Root, builder: &Builder) -> String {
    let scope = remote.catalog_scope(root, builder);
    format!("{}c/{}/{scope}", root.prefix, builder.id)
}

/// The name a catalog is kept under, in the builder's origin.
fn kept_catalog(scope: ContentHash) -> ContentHash {
    ContentHash::of_parts("hirsel.depot-catalog.v1", [&scope.0[..]])
}

/// What a remote failed, by URL, for every session of the process.
static HEALTH: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// The requests in flight to one remote, bounded by `host.remote.requests`.
struct Slots {
    limit: usize,
    busy: Mutex<usize>,
    freed: Condvar,
}

impl Slots {
    fn take(&self) -> Slot<'_> {
        let mut busy = (self.freed)
            .wait_while(self.busy.lock().unwrap(), |busy| *busy >= self.limit)
            .unwrap();
        *busy += 1;
        Slot(self)
    }
}

struct Slot<'a>(&'a Slots);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.busy.lock().unwrap() -= 1;
        self.0.freed.notify_one();
    }
}

#[derive(Clone)]
enum At {
    Http(ureq::Agent),
    File(PathBuf),
}

/// A depot's endpoint, shared by a session and its uploads.
#[derive(Clone)]
pub(super) struct Endpoint {
    url: String,
    at: At,
    read_auth: Option<ureq::http::HeaderValue>,
    write_auth: Option<ureq::http::HeaderValue>,
    policy: Policy,
    slots: Arc<Slots>,
    /// False once the remote refused a write as unauthorized.
    writes: Arc<AtomicBool>,
    touched: Arc<Mutex<std::collections::HashSet<String>>>,
}

/// A `GET`'s answer.
pub(super) enum Got {
    /// The bytes, with their tag when the remote gave one.
    Body(Vec<u8>, Option<String>),
    /// The bytes are still those of the tag asked with.
    Unchanged,
    Missing,
    /// Anything else: a failure, a refusal or a body over its bound.
    Failed,
}

/// What a `PUT` requires of the name it writes.
#[derive(Clone, Copy)]
pub(super) enum Condition<'a> {
    Absent,
    Matches(&'a str),
}

/// A `PUT`'s answer.
pub(super) enum Wrote {
    Stored,
    /// The condition did not hold.
    Conflict,
    Refused,
}

impl Endpoint {
    pub(super) fn new(
        url: String,
        agent: Option<ureq::Agent>,
        policy: Policy,
        config: &super::Config,
    ) -> Result<Self, String> {
        let authenticated = config.read_auth.is_some() || config.write_auth.is_some();
        let at = if let Some(dir) = directory(&url) {
            if authenticated {
                return Err("Bearer authentication requires an HTTP endpoint".into());
            }
            At::File(dir.to_owned())
        } else {
            let uri = http_uri(&url)?;
            if authenticated && uri.scheme_str() != Some("https") {
                let host = uri.host().expect("validated authority");
                let local = host.eq_ignore_ascii_case("localhost")
                    || host
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback());
                if !local {
                    return Err("Bearer authentication requires HTTPS or loopback HTTP".into());
                }
            }
            At::Http(agent.expect("an online request has an HTTP client"))
        };
        let read_auth = bearer(config.read_auth.as_ref())?;
        let write_auth = bearer(config.write_auth.as_ref())?;
        Ok(Self {
            read_auth,
            write_auth,
            url,
            at,
            policy,
            slots: Arc::new(Slots {
                limit: policy.requests,
                busy: Mutex::new(0),
                freed: Condvar::new(),
            }),
            touched: Default::default(),
            writes: Arc::new(AtomicBool::new(true)),
        })
    }

    /// Whether a write may still succeed: the remote refused none as
    /// unauthorized.
    pub(super) fn writable(&self) -> bool {
        self.writes.load(Ordering::Relaxed)
    }

    fn request<B>(
        &self,
        request: ureq::RequestBuilder<B>,
        auth: Option<&ureq::http::HeaderValue>,
    ) -> ureq::RequestBuilder<B> {
        let request = match auth {
            Some(value) => request.header(ureq::http::header::AUTHORIZATION, value.clone()),
            None => request,
        };
        let request = request.config();
        let request = if self.read_auth.is_some() || self.write_auth.is_some() {
            request.max_redirects(0)
        } else {
            request
        };
        request
            .http_status_as_error(false)
            .timeout_connect(Some(self.policy.connect))
            .timeout_per_read(Some(self.policy.read))
            .build()
    }

    fn down(&self) -> bool {
        let health = HEALTH.lock().unwrap();
        (health.as_ref().and_then(|h| h.get(&self.url)))
            .is_some_and(|at| at.elapsed() < self.policy.down)
    }

    fn trip(&self) {
        let mut health = HEALTH.lock().unwrap();
        (health.get_or_insert_with(HashMap::new)).insert(self.url.clone(), Instant::now());
    }

    fn body_error(&self, error: ureq::Error) {
        if !matches!(error, ureq::Error::BodyExceedsLimit(_)) {
            self.trip();
        }
    }

    /// The status of `response`, a failure or 5xx tripping the remote.
    fn status<B>(&self, response: &Result<ureq::http::Response<B>, ureq::Error>) -> u16 {
        let status = response.as_ref().map_or(0, |r| r.status().as_u16());
        if status == 0 || status >= 500 {
            self.trip();
        }
        status
    }

    /// `path`, at most `limit` bytes, unless its tag is still `etag`.
    pub(super) fn get(&self, path: &str, limit: u64, etag: Option<&str>) -> Got {
        let agent = match &self.at {
            At::File(dir) => return file_get(&dir.join(path), limit, etag),
            At::Http(agent) => agent,
        };
        if self.down() {
            return Got::Failed;
        }
        let _slot = self.slots.take();
        let mut request = self.request(
            agent.get(format!("{}/{path}", self.url)),
            self.read_auth.as_ref(),
        );
        if let Some(etag) = etag {
            request = request.header("If-None-Match", etag);
        }
        let mut response = request.call();
        match self.status(&response) {
            200 => {
                let response = response.as_mut().expect("a status");
                let etag = (response.headers().get("etag"))
                    .and_then(|tag| tag.to_str().ok())
                    .map(str::to_owned);
                match response.body_mut().with_config().limit(limit).read_to_vec() {
                    Ok(bytes) => Got::Body(bytes, etag),
                    Err(error) => {
                        self.body_error(error);
                        Got::Failed
                    }
                }
            }
            304 => Got::Unchanged,
            404 => Got::Missing,
            _ => Got::Failed,
        }
    }

    /// The bytes of `path` from `start` to `end`.
    pub(super) fn range(&self, path: &str, start: u64, end: u64) -> Option<Vec<u8>> {
        let len = end - start;
        if len == 0 {
            return Some(Vec::new());
        }
        let agent = match &self.at {
            At::File(dir) => {
                let file = open_file(&dir.join(path)).ok()?;
                if self.touched.lock().unwrap().insert(path.to_owned()) {
                    let _ = file.set_modified(std::time::SystemTime::now());
                }
                let mut bytes = vec![0; usize::try_from(len).ok()?];
                return file.read_exact_at(&mut bytes, start).ok().map(|()| bytes);
            }
            At::Http(agent) => agent,
        };
        if self.down() {
            return None;
        }
        let _slot = self.slots.take();
        let mut response = self
            .request(
                agent.get(format!("{}/{path}", self.url)),
                self.read_auth.as_ref(),
            )
            .header("Range", format!("bytes={start}-{}", end - 1))
            .call();
        if self.status(&response) != 206 {
            return None;
        }
        let response = response.as_mut().expect("a status");
        match response.body_mut().with_config().limit(len).read_to_vec() {
            Ok(bytes) => (bytes.len() as u64 == len).then_some(bytes),
            Err(error) => {
                self.body_error(error);
                None
            }
        }
    }

    /// Write `bytes` to `path` when `condition` holds.
    pub(super) fn put(&self, path: &str, bytes: &[u8], condition: Condition<'_>) -> Wrote {
        if !self.writable() {
            return Wrote::Refused;
        }
        let agent = match &self.at {
            At::File(dir) => {
                return file_put(dir, path, bytes, condition).unwrap_or(Wrote::Refused);
            }
            At::Http(agent) => agent,
        };
        if self.down() {
            return Wrote::Refused;
        }
        let _slot = self.slots.take();
        let request = self.request(
            agent.put(format!("{}/{path}", self.url)),
            self.write_auth.as_ref(),
        );
        let request = match condition {
            Condition::Absent => request.header("If-None-Match", "*"),
            Condition::Matches(etag) => request.header("If-Match", etag),
        };
        match self.status(&request.send(bytes)) {
            200..300 => Wrote::Stored,
            412 => Wrote::Conflict,
            401 | 403 => {
                self.writes.store(false, Ordering::Relaxed);
                Wrote::Refused
            }
            _ => Wrote::Refused,
        }
    }
}

/// Open `path` for reading: a regular file, not through a symlink.
pub(super) fn open_file(path: &Path) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("a depot entry must be a regular file"));
    }
    Ok(file)
}

fn etag_of(bytes: &[u8]) -> String {
    ContentHash(Sha256::digest(bytes).into()).to_string()
}

fn file_get(path: &Path, limit: u64, etag: Option<&str>) -> Got {
    let mut file = match open_file(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Got::Missing,
        Err(_) => return Got::Failed,
    };
    let mut bytes = Vec::new();
    match file.metadata() {
        Ok(meta) if meta.len() <= limit => {}
        _ => return Got::Failed,
    }
    if file.read_to_end(&mut bytes).is_err() || bytes.len() as u64 > limit {
        return Got::Failed;
    }
    let tag = etag_of(&bytes);
    match etag == Some(tag.as_str()) {
        true => Got::Unchanged,
        false => Got::Body(bytes, Some(tag)),
    }
}

fn file_put(dir: &Path, path: &str, bytes: &[u8], condition: Condition<'_>) -> io::Result<Wrote> {
    let target = dir.join(path);
    let parent = target.parent().expect("a depot entry has a directory");
    fs::create_dir_all(parent)?;
    let lock = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(dir.join(".lock"))?;
    // SAFETY: `lock` is an open descriptor for the call's duration.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let holds = match condition {
        Condition::Absent => !fs::exists(&target)?,
        Condition::Matches(etag) => match fs::read(&target) {
            Ok(current) => etag_of(&current) == etag,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        },
    };
    if !holds {
        return Ok(Wrote::Conflict);
    }
    // Entries are signed public content: readable as the writer's umask allows,
    // like the directories above them, so other accounts can read the depot.
    let mut file = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o644))
        .tempfile_in(parent)?;
    file.write_all(bytes)?;
    let (_, staged) = file.into_parts();
    hirsel_durable_publish::durable_publish(&staged, &target)?;
    staged.keep()?;
    Ok(Wrote::Stored)
}

/// A pack a catalog lists: its name, length, and where its index starts.
pub(super) type Listing = ([u8; 32], u64, u64);

/// The packs `builder`'s catalog `bytes` lists, when `builder` signed it.
pub(super) fn read_catalog(bytes: Vec<u8>, builder: &Builder) -> Option<Vec<Listing>> {
    let catalog = Pack::signed(bytes, &[hpack::Verifier::Ed25519(&builder.public)])?;
    let word = |bytes: &[u8], at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
    (0..catalog.rows())
        .map(|at| {
            let row = catalog.row(at);
            let entry = catalog.entry(at)?;
            let entry = entry.as_ref();
            if row.kind != kind::DEPOT || catalog.origin(at) != hpack::LOCAL || entry.len() != 16 {
                return None;
            }
            let len = word(entry, 0);
            let start = word(entry, 8);
            hpack::valid_index_range(start, len).then_some((row.name, len, start))
        })
        .collect()
}

/// The condition under which a session may extend a builder's listing.
#[derive(Clone, Default)]
pub(super) enum CatalogBase {
    Missing,
    Verified(String),
    /// A failed verification, failed request, or response without an ETag
    /// provides no authority to replace the catalog.
    #[default]
    Unavailable,
}

#[derive(Clone, Default)]
pub(super) struct Catalog {
    pub(super) base: CatalogBase,
    pub(super) packs: Vec<Listing>,
}

/// One of a builder's packs, by its path and its index.
struct Listed {
    path: String,
    pack: Pack,
}

/// The listed builders' catalogs and packs, as a session opened them.
pub(super) struct Depot {
    catalogs: HashMap<ContentHash, Catalog>,
    packs: HashMap<ContentHash, Vec<Listed>>,
}

type Want<'a> = (&'a Listed, usize);

/// One range of a pack, and the wanted entries in it.
struct Span<'a> {
    listed: &'a Listed,
    start: u64,
    end: u64,
    members: Vec<usize>,
}

impl Depot {
    /// The depot as `builders` list it: each one's catalog, asked for at
    /// once against the copy kept, and the index of each pack it lists,
    /// kept or fetched.
    pub(super) fn open(remote: &Remote, builders: &[Builder]) -> io::Result<Self> {
        Self::open_roots(remote, &remote.roots, builders)
    }

    /// Only the namespace `remote` writes (`remote.root()`), so uploads never
    /// omit blobs that exist only in `m/` when publishing to `e/<ns>/`.
    pub(super) fn open_write_root(remote: &Remote, builders: &[Builder]) -> io::Result<Self> {
        Self::open_roots(remote, std::slice::from_ref(remote.root()), builders)
    }

    fn open_roots(remote: &Remote, roots: &[Root], builders: &[Builder]) -> io::Result<Self> {
        let keep = if remote.persist_cache {
            Some(Store::cas(&remote.cache)?)
        } else if remote.cache.is_dir() {
            Some(Store::flat_reader(&remote.cache))
        } else {
            None
        };
        let pairs: Vec<(&Root, &Builder)> = roots
            .iter()
            .flat_map(|root| builders.iter().map(move |builder| (root, builder)))
            .collect();
        let catalogs = remote.fan(&pairs, |(root, builder)| {
            catalog(remote, keep.as_ref(), root, builder)
        });
        let mut depot = Self {
            catalogs: HashMap::new(),
            packs: HashMap::new(),
        };
        let mut wanted = Vec::new();
        for ((root, builder), catalog) in pairs.into_iter().zip(catalogs) {
            let catalog = catalog?;
            wanted.extend(
                catalog
                    .packs
                    .iter()
                    .map(|listing| (root, builder, *listing)),
            );
            if std::ptr::eq(root, remote.root()) {
                depot.catalogs.insert(builder.id, catalog);
            }
        }
        let indexes = remote.fan(&wanted, |(root, builder, listing)| {
            index(remote, keep.as_ref(), root, builder, *listing)
        });
        for ((root, builder, (name, ..)), pack) in wanted.into_iter().zip(indexes) {
            if let Some(pack) = pack? {
                let path = pack_path(root, name);
                (depot.packs.entry(builder.id).or_default()).push(Listed { path, pack });
            }
        }
        Ok(depot)
    }

    /// `builder`'s catalog in the namespace this session writes, as this
    /// depot opened it.
    pub(super) fn catalog(&self, builder: &Builder) -> Catalog {
        self.catalogs.get(&builder.id).cloned().unwrap_or_default()
    }

    /// The first of `builder`'s packs holding the `kind` entry `name` of an
    /// origin `admit` takes, with its row.
    fn find(
        &self,
        builder: &Builder,
        kind: u8,
        name: ContentHash,
        admit: impl Fn(&[u8; 32]) -> bool + Copy,
    ) -> Option<Want<'_>> {
        let packs = self.packs.get(&builder.id)?;
        packs
            .iter()
            .find_map(|listed| Some((listed, listed.pack.find(kind, &name.0, admit)?)))
    }

    /// Whether one of `builder`'s packs holds the `kind` entry `name` of an
    /// origin `admit` takes.
    pub(super) fn holds(
        &self,
        builder: &Builder,
        kind: u8,
        name: ContentHash,
        admit: impl Fn(&[u8; 32]) -> bool + Copy,
    ) -> bool {
        self.find(builder, kind, name, admit).is_some()
    }

    /// `builder`'s record of `kind` under `key`, received with every blob it
    /// names that `store` lacks: the blobs kept in `store`'s own origin,
    /// then the record in the builder's.
    pub(super) fn record(
        &self,
        remote: &Remote,
        store: &Store,
        kind: Kind,
        builder: &Builder,
        key: ContentHash,
    ) -> io::Result<Option<Vec<u8>>> {
        let Some(row) = self.find(builder, kind::RECORD, key, |o| *o == hpack::LOCAL) else {
            return Ok(None);
        };
        let size = |&(listed, at): &Want<'_>| {
            let row = listed.pack.row(at);
            (row.kind, u64::from(row.stored))
        };
        if !remote.policy.allows([size(&row)]) {
            return Ok(None);
        }
        let Some(payload) = fetch(remote, &[row]).and_then(|mut bytes| bytes.pop()) else {
            return Ok(None);
        };
        let Some(names) = blob_names(remote, kind, &payload) else {
            return Ok(None);
        };
        let mut wanted = Vec::new();
        let blobs_store = kind.blobs(store, builder);
        for name in names {
            if blobs_store.has_blob(name)? {
                continue;
            }
            match self.find(builder, kind::BLOB, name, |_| true) {
                Some(blob) => wanted.push(blob),
                None => return Ok(None),
            }
        }
        if !(remote.policy).allows([size(&row)].into_iter().chain(wanted.iter().map(size))) {
            return Ok(None);
        }
        let Some(blobs) = fetch(remote, &wanted) else {
            return Ok(None);
        };
        for (&(listed, at), bytes) in wanted.iter().zip(blobs) {
            let address = ContentHash(listed.pack.row(at).name);
            let check = checksum(&bytes);
            blobs_store.write_blob(Bare { address, check }, &bytes)?;
        }
        let origin = if kind == Kind::TestVerdict {
            super::verdict::origin(builder.id)
        } else {
            builder.id
        };
        store.clone().origin(origin).put_keyed(key, &payload)?;
        Ok(Some(payload))
    }

    /// `builder`'s admitted verdict under `key`, verified against `remote`'s
    /// tier and trust policy *before* fetching blobs or persisting anything.
    /// When `persist` is false (or `store` is absent), fetched blobs are
    /// returned in memory and nothing is written to disk.
    pub(super) fn verdict(
        &self,
        remote: &Remote,
        store: Option<&Store>,
        builder: &Builder,
        key: ContentHash,
        persist: bool,
    ) -> io::Result<
        Option<(
            super::verdict::Record,
            std::collections::BTreeMap<ContentHash, Vec<u8>>,
        )>,
    > {
        let Some(packs) = self.packs.get(&builder.id) else {
            return Ok(None);
        };
        let size = |&(listed, at): &Want<'_>| {
            let row = listed.pack.row(at);
            (row.kind, u64::from(row.stored))
        };
        for listed in packs {
            let Some(at) = listed
                .pack
                .find(kind::RECORD, &key.0, |o| *o == hpack::LOCAL)
            else {
                continue;
            };
            let row = (listed, at);
            if !remote.policy.allows([size(&row)]) {
                continue;
            }
            let Some(payload) = fetch(remote, &[row]).and_then(|mut bytes| bytes.pop()) else {
                continue;
            };
            let Some(record) = super::verdict::Record::parse(&payload)
                .filter(|record| super::verdict::admitted(remote, builder, key, record))
            else {
                continue;
            };
            let mut names = record.evidence.names();
            names.sort();
            names.dedup();
            let mut wanted = Vec::new();
            let mut complete = true;
            for name in names {
                if store.is_some_and(|store| store.has_blob(name).unwrap_or(false)) {
                    continue;
                }
                match self.find(builder, kind::BLOB, name, |_| true) {
                    Some(blob) => wanted.push(blob),
                    None => {
                        complete = false;
                        break;
                    }
                }
            }
            if !complete
                || !(remote.policy).allows([size(&row)].into_iter().chain(wanted.iter().map(size)))
            {
                continue;
            }
            let Some(blobs) = fetch(remote, &wanted) else {
                continue;
            };
            if persist && let Some(store) = store {
                for (&(listed, at), bytes) in wanted.iter().zip(blobs) {
                    let address = ContentHash(listed.pack.row(at).name);
                    let check = checksum(&bytes);
                    store.write_blob(Bare { address, check }, &bytes)?;
                }
                store
                    .clone()
                    .origin(super::verdict::origin(builder.id))
                    .put_keyed(key, &payload)?;
                store.commit()?;
                return Ok(Some((record, std::collections::BTreeMap::new())));
            }
            let mut mem = std::collections::BTreeMap::new();
            for (&(listed, at), bytes) in wanted.iter().zip(blobs) {
                mem.insert(ContentHash(listed.pack.row(at).name), bytes);
            }
            return Ok(Some((record, mem)));
        }
        Ok(None)
    }

    /// Receive `builder`'s std side under `key` into `side`: every entry of
    /// the side's origin in the pack holding its record, the record last.
    /// Whether it was received.
    pub(super) fn side(
        &self,
        remote: &Remote,
        side: &Store,
        builder: &Builder,
        key: ContentHash,
    ) -> io::Result<bool> {
        let Some((listed, _)) = self.find(builder, kind::RECORD, key, |o| *o == key.0) else {
            return Ok(false);
        };
        let wanted: Vec<Want<'_>> = (0..listed.pack.rows())
            .filter(|&at| listed.pack.origin(at) == key.0)
            .map(|at| (listed, at))
            .collect();
        let row = |&(listed, at): &Want<'_>| listed.pack.row(at);
        let sizes = wanted
            .iter()
            .map(|want| (row(want).kind, u64::from(row(want).stored)));
        if !remote.policy.allows(sizes) {
            return Ok(false);
        }
        let Some(entries) = fetch(remote, &wanted) else {
            return Ok(false);
        };
        let mut record = None;
        for (want, bytes) in wanted.iter().zip(entries) {
            let (kind, name) = (row(want).kind, ContentHash(row(want).name));
            match kind {
                kind::BLOB => {
                    let check = checksum(&bytes);
                    side.write_blob(
                        Bare {
                            address: name,
                            check,
                        },
                        &bytes,
                    )?
                }
                _ if name == key => record = Some(bytes),
                _ => side.put_keyed(name, &bytes)?,
            }
        }
        match record {
            Some(record) => side.put_keyed(key, &record).map(|()| true),
            None => Ok(false),
        }
    }
}

/// The bytes of every `wanted` entry, in order, each checked against its
/// signed SHA-256: the entries of one pack close together are fetched by one
/// range, and the ranges at once.
fn fetch(remote: &Remote, wanted: &[Want<'_>]) -> Option<Vec<Vec<u8>>> {
    let mut order: Vec<usize> = (0..wanted.len()).collect();
    let place = |i: usize| {
        (
            wanted[i].0.path.as_str(),
            wanted[i].0.pack.row(wanted[i].1).offset,
        )
    };
    order.sort_by_key(|&i| place(i));
    let mut spans: Vec<Span<'_>> = Vec::new();
    for i in order {
        let (listed, at) = wanted[i];
        let row = listed.pack.row(at);
        let (start, end) = (row.offset, row.offset + u64::from(row.stored));
        match spans.last_mut() {
            Some(span) if std::ptr::eq(span.listed, listed) && start <= span.end + GAP => {
                span.end = span.end.max(end);
                span.members.push(i);
            }
            _ => spans.push(Span {
                listed,
                start,
                end,
                members: vec![i],
            }),
        }
    }
    let bodies = remote.fan(&spans, |span| {
        (remote.endpoint).range(&span.listed.path, span.start, span.end)
    });
    let mut out = vec![Vec::new(); wanted.len()];
    for (span, body) in spans.iter().zip(bodies) {
        let body = body?;
        for &i in &span.members {
            let (listed, at) = wanted[i];
            let row = listed.pack.row(at);
            let from = (row.offset - span.start) as usize;
            let bytes = &body[from..from + row.stored as usize];
            if !listed.pack.checks(at, bytes) {
                return None;
            }
            out[i] = bytes.to_vec();
        }
    }
    Some(out)
}

/// `builder`'s catalog under `root`: asked for against the copy kept in
/// `keep`, a new one kept; the kept one when the remote fails; none when it
/// has none.
pub(super) fn catalog(
    remote: &Remote,
    keep: Option<&Store>,
    root: &Root,
    builder: &Builder,
) -> io::Result<Catalog> {
    let store = keep.map(|keep| keep.clone().origin(builder.id));
    let name = kept_catalog(remote.catalog_scope(root, builder));
    let kept = match &store {
        Some(store) => store.entry(kind::DEPOT, name)?.and_then(|entry| {
            let len = usize::from(u16::from_le_bytes(entry.get(..2)?.try_into().ok()?));
            let etag = std::str::from_utf8(entry.get(2..2 + len)?).ok()?.to_owned();
            let packs = read_catalog(entry.get(2 + len..)?.to_vec(), builder)?;
            Some((etag, packs))
        }),
        None => None,
    };
    let path = catalog_path(remote, root, builder);
    let tag = kept.as_ref().map(|(etag, _)| etag.as_str());
    let response = remote.endpoint.get(&path, remote.policy.work_bytes, tag);
    match response {
        Got::Body(bytes, etag) => {
            if let Some(packs) = read_catalog(bytes.clone(), builder) {
                if remote.persist_cache
                    && let Some(store) = &store
                    && let Some(etag) = &etag
                    && let Ok(len) = u16::try_from(etag.len())
                {
                    let entry = [&len.to_le_bytes()[..], etag.as_bytes(), &bytes].concat();
                    store.put_entry_mutable(kind::DEPOT, name, entry.into())?;
                }
                return Ok(Catalog {
                    base: etag.map_or(CatalogBase::Unavailable, CatalogBase::Verified),
                    packs,
                });
            }
        }
        Got::Missing => {
            return Ok(Catalog {
                base: CatalogBase::Missing,
                packs: Vec::new(),
            });
        }
        Got::Unchanged => {
            return Ok(kept
                .map(|(etag, packs)| Catalog {
                    base: CatalogBase::Verified(etag),
                    packs,
                })
                .unwrap_or_default());
        }
        Got::Failed => {}
    }
    // Previously verified packs remain readable. A failed refresh never authorizes a PUT.
    Ok(Catalog {
        base: CatalogBase::Unavailable,
        packs: kept.map(|(_, packs)| packs).unwrap_or_default(),
    })
}

/// The index of `builder`'s pack `listing` under `root`, kept in `keep` or
/// fetched by its range and kept: `None` when it is not a depot pack
/// `builder` signed, whose every entry is a record or a blob named by its
/// SHA-256.
fn index(
    remote: &Remote,
    keep: Option<&Store>,
    root: &Root,
    builder: &Builder,
    (name, len, index_at): Listing,
) -> io::Result<Option<Pack>> {
    let kept_store = keep.map(|keep| keep.clone().origin(builder.id));
    let opened = |index: Vec<u8>| {
        let pack = Pack::signed_index(index, len, &[hpack::Verifier::Ed25519(&builder.public)])?;
        valid_entries(&pack).then_some(pack)
    };
    if let Some(store) = &kept_store
        && let Some(entry) = store.entry(kind::DEPOT, ContentHash(name))?
        && let Some(pack) = opened(entry.to_vec())
    {
        return Ok(Some(pack));
    }
    if index_at > len || len - index_at > remote.policy.work_bytes {
        return Ok(None);
    }
    let Some(index) = remote.endpoint.range(&pack_path(root, name), index_at, len) else {
        return Ok(None);
    };
    let Some(pack) = opened(index.clone()) else {
        return Ok(None);
    };
    if remote.persist_cache
        && let Some(store) = &kept_store
    {
        store.put_entry(kind::DEPOT, ContentHash(name), index.into())?;
    }
    Ok(Some(pack))
}

pub(super) fn valid_entries(pack: &Pack) -> bool {
    (0..pack.rows()).all(|at| {
        let row = pack.row(at);
        match row.kind {
            kind::RECORD => true,
            kind::BLOB => pack.hash(at) == Some(row.name),
            _ => false,
        }
    })
}

#[cfg(test)]
#[path = "remote_depot_tests.rs"]
mod remote_depot_tests;
