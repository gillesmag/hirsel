//! The remote object cache (CAS S5, ruling G1 = B): a plain HTTP store of
//! `o/<sha256>` blobs and `r/<keyid>/<key>` signed records, configured by
//! `[cache.remote]` in `$XDG_CONFIG_HOME/hirsel/config.hcfg` (docs/spec/cli.md,
//! "Remote cache").
//!
//! A blob is used only when its bytes hash to the name it was fetched under;
//! a record only when a listed builder key signed it (`store::signed`), and
//! only for the kinds that travel: release std sides, object records
//! (release parts and development unit objects), development instances and
//! package images. A package image record is admitted only by
//! `trusted_checkers`, a separate list: its signer and every contributor
//! must be in it ([`Remote::package_image`]). A fetched record is never written to the store's
//! packs, so the launcher and runner host, which read only the packs and open no session, reuse
//! nothing this host did not produce (launch.md, "a cached mapping"). A link
//! over remote content is keyed apart ([`bind`]).
//!
//! A session is opened by a build or test request (`request::run`) after the
//! launcher, host and operator commands have returned. At most
//! `host.remote.requests` requests are in flight to a remote at once
//! ([`Slots`]): a record's blobs and every listed builder's record are asked
//! for together ([`Remote::fan`]). A dead remote costs one timeout: a
//! transport failure or a 5xx stops every request to it for the configured
//! backoff, a 401 or 403 on a write stops the session's writes and nothing
//! else, and a missing name is not asked for again until its negative cache
//! entry expires (at most [`MISSING_NAMES`] per remote). Uploads run on a
//! bounded pool of background threads, once per name per session; a request
//! that exits waits for them up to `host.remote.drain_s`
//! ([`Remote::finish_uploads`]), and a served request never waits.
#[path = "remote_image.rs"]
mod image;
#[path = "portable_cache.rs"]
pub mod portable;
#[path = "remote_upload.rs"]
mod upload;
use upload::{Offer, Queue, Uploads};

use super::signed::{self, Builder, Kind, Signed};
use super::{Bare, Store};
use crate::instances::{Location, Records};
use crate::native_object::{self, Instance};
use hirsel_config_schema::launch::{self as settings, Assignments, Number};
use hirsel_config_schema::user_v1::Remote as Config;
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::source::NativeObject;
use hirsel_pkg::package_store::Transport;
use sha2::Digest;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const STD_MANIFEST_SCHEMA: u32 = 1;

#[derive(Clone, Copy)]
struct Policy {
    down: Duration,
    missing: Duration,
    connect: Duration,
    read: Duration,
    record_bytes: u64,
    blob_bytes: u64,
    work_bytes: u64,
    requests: usize,
    drain: Duration,
}

impl Policy {
    fn resolve(config: &Config, mut cli: Assignments) -> Result<Self, String> {
        let file = config.settings.as_ref();
        let mut number = |field: Number, value| {
            let selected = settings::merge(field.key, cli.number(field)?, value)?
                .or(field.default)
                .ok_or_else(|| format!("{} is required for a configured remote", field.key))?;
            field.check(selected)
        };
        let policy = Self {
            down: Duration::from_secs(number(
                settings::REMOTE_DOWN_S,
                file.and_then(|s| s.down_s),
            )?),
            missing: Duration::from_secs(number(
                settings::REMOTE_MISSING_S,
                file.and_then(|s| s.missing_s),
            )?),
            connect: Duration::from_secs(number(
                settings::REMOTE_CONNECT_S,
                file.and_then(|s| s.connect_s),
            )?),
            read: Duration::from_secs(number(
                settings::REMOTE_READ_S,
                file.and_then(|s| s.read_s),
            )?),
            record_bytes: number(
                settings::REMOTE_RECORD_BYTES,
                file.and_then(|s| s.record_bytes),
            )?,
            blob_bytes: number(settings::REMOTE_BLOB_BYTES, file.and_then(|s| s.blob_bytes))?,
            work_bytes: number(settings::REMOTE_WORK_BYTES, file.and_then(|s| s.work_bytes))?,
            requests: number(settings::REMOTE_REQUESTS, file.and_then(|s| s.requests))? as usize,
            drain: Duration::from_secs(number(
                settings::REMOTE_DRAIN_S,
                file.and_then(|s| s.drain_s),
            )?),
        };
        cli.finish()?;
        if policy.blob_bytes > policy.work_bytes {
            return Err("host.remote.work_bytes must cover host.remote.blob_bytes".into());
        }
        Ok(policy)
    }

    fn allows_blobs(self, sizes: impl IntoIterator<Item = u64>) -> bool {
        let mut remaining = self.work_bytes;
        for size in sizes {
            if size > self.blob_bytes || size > remaining {
                return false;
            }
            remaining -= size;
        }
        true
    }

    fn allows_record(self, count: usize, payload_bytes: u64) -> bool {
        signed::envelope_len(count, payload_bytes).is_some_and(|len| len <= self.record_bytes)
    }
}

/// The signing key this host uploads with.
#[derive(Clone)]
struct Signer {
    pkcs8: Vec<u8>,
    builder: Builder,
}

/// The most missing names a remote's negative cache holds: past it, the
/// expired entries go, then the oldest.
const MISSING_NAMES: usize = 4096;

/// What a remote failed or lacked, by URL, for every session of the process.
#[derive(Default)]
struct Health {
    failed_at: Option<Instant>,
    missing: HashMap<String, Instant>,
}
static HEALTH: Mutex<Option<HashMap<String, Health>>> = Mutex::new(None);

impl Health {
    /// Whether `path` was missing less than `ttl` ago; an expired entry goes.
    fn lacks(&mut self, path: &str, ttl: Duration) -> bool {
        match self.missing.get(path) {
            Some(at) if at.elapsed() < ttl => true,
            Some(_) => {
                self.missing.remove(path);
                false
            }
            None => false,
        }
    }

    fn miss(&mut self, path: &str, ttl: Duration) {
        if self.missing.len() >= MISSING_NAMES && !self.missing.contains_key(path) {
            self.missing.retain(|_, at| at.elapsed() < ttl);
            if self.missing.len() >= MISSING_NAMES
                && let Some(oldest) = (self.missing.iter())
                    .min_by_key(|&(_, at)| *at)
                    .map(|(name, _)| name.clone())
            {
                self.missing.remove(&oldest);
            }
        }
        self.missing.insert(path.to_owned(), Instant::now());
    }
}

/// How a remote answered a request, as the session acts on it.
enum Answer {
    /// The status, for any but those below.
    Status(u16),
    /// A write the remote's credentials do not allow: the session stops
    /// writing and keeps reading.
    Denied,
    /// A transport failure or a 5xx: every request to the remote waits out
    /// `host.remote.down_s`.
    Failed,
}

impl Answer {
    fn of<B>(
        response: Result<ureq::http::Response<B>, ureq::Error>,
    ) -> (Self, Option<ureq::http::Response<B>>) {
        match response {
            Ok(response) => match response.status().as_u16() {
                401 | 403 => (Self::Denied, None),
                status if status >= 500 => (Self::Failed, None),
                status => (Self::Status(status), Some(response)),
            },
            Err(_) => (Self::Failed, None),
        }
    }
}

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

/// A remote cache, as one request reads and writes it.
pub struct Remote {
    url: String,
    trusted: Vec<Builder>,
    /// The builders whose package images this host uses (`trusted_checkers`).
    checkers: Vec<Builder>,
    signer: Option<Signer>,
    /// The HTTP client; an offline request's `file://` endpoint has none.
    agent: Option<ureq::Agent>,
    policy: Policy,
    /// The builders and checkers whose records this session used.
    used: Mutex<Basis>,
    slots: Arc<Slots>,
    /// False once the remote refused a write as unauthorized.
    writes: AtomicBool,
    /// The blobs this session found on the remote or put there.
    sent: Mutex<HashSet<ContentHash>>,
    /// The session's upload pool, when it has a signing key.
    uploads: Option<Arc<Uploads>>,
}

/// Open this request's remote cache when it has transport permission.
pub fn for_request(
    transport: &Transport,
    config: Option<Config>,
    cli: Assignments,
) -> Result<Option<Arc<Remote>>, String> {
    match config {
        Some(config) => Remote::new(config, transport, cli).map(|remote| remote.map(Arc::new)),
        None => {
            cli.finish()?;
            Ok(None)
        }
    }
}

/// The session a build reads and writes, when it has one: none for a
/// coverage build or an FFI-8 program, whose records never travel.
pub(crate) fn for_build(options: &crate::native::NativeOptions) -> Option<Arc<Remote>> {
    if options.coverage.is_some() || !options.foreign_grants.is_empty() {
        return None;
    }
    options.remote.clone()
}

/// `key`, a link's key, kept apart from every link over no remote content
/// when this session used a listed builder's records: a release link's key
/// names no object, so the host would otherwise run an executable linked
/// over content it did not produce.
pub(crate) fn bind(options: &crate::native::NativeOptions, key: ContentHash) -> ContentHash {
    let used = match options.remote.as_ref() {
        Some(remote) => remote.basis().ids(),
        None => return key,
    };
    if used.is_empty() {
        return key;
    }
    let ids: Vec<&[u8]> = used.iter().map(|id| &id.0[..]).collect();
    ContentHash::of_parts("hirsel.remote-link.v1", [&key.0[..]].into_iter().chain(ids))
}

/// The object under `key` in `store` ([`native_object::load_shared`]), else
/// a listed builder's, which the resident compiler's object cache never
/// holds: a later request with no remote must not reuse it unbound.
pub(crate) fn load_shared(
    store: &Store,
    options: &crate::native::NativeOptions,
    key: ContentHash,
) -> io::Result<Option<native_object::Shared>> {
    if let Some(found) = native_object::load_shared(store, key)? {
        return Ok(Some(found));
    }
    let Some(remote) = for_build(options) else {
        return Ok(None);
    };
    match remote.signed(store, Kind::Object, key)? {
        Some(signed) => native_object::shared_payload(store, &signed.payload),
        None => Ok(None),
    }
}

/// Publish an emitted object ([`native_object::publish`]) and offer it to
/// the build's remote.
pub(crate) fn publish(
    store: &Store,
    options: &crate::native::NativeOptions,
    key: ContentHash,
    object: &NativeObject,
    definitions: crate::native::glue::Definitions,
) -> io::Result<Bare> {
    let bare = native_object::publish_with(store, key, object, definitions)?;
    if let Some(remote) = for_build(options) {
        remote.offer(Kind::Object, store, key);
    }
    Ok(bare)
}

/// The remote keys a result rests on: the `trusted` builders whose records
/// it used and the `trusted_checkers` whose package images it used. A local
/// result is served only while every one is still listed in its own list.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Basis {
    builders: BTreeSet<ContentHash>,
    checkers: BTreeSet<ContentHash>,
}

impl Basis {
    pub fn is_empty(&self) -> bool {
        self.builders.is_empty() && self.checkers.is_empty()
    }
    /// Every key, in order, as a link key is bound over them.
    fn ids(&self) -> BTreeSet<ContentHash> {
        self.builders.union(&self.checkers).copied().collect()
    }
}

/// Whether `session` still trusts every key `basis` rests on: an empty basis
/// rests on nothing; any other needs a session that lists each builder in
/// `trusted` and each checker in `trusted_checkers`. With no session (none
/// configured, or an `--offline` request skipping an HTTP endpoint) nothing
/// remote is trusted.
pub(crate) fn trusts(session: Option<&Remote>, basis: &Basis) -> bool {
    if basis.is_empty() {
        return true;
    }
    let Some(remote) = session else {
        return false;
    };
    let listed = |list: &[Builder], id: &ContentHash| list.iter().any(|b| b.id == *id);
    basis.builders.iter().all(|id| listed(&remote.trusted, id))
        && basis.checkers.iter().all(|id| listed(&remote.checkers, id))
}

fn public_key(hex: &str) -> Result<[u8; 32], String> {
    let bad = || format!("trusted key `{hex}` is not 64 hex digits");
    if hex.len() != 64 {
        return Err(bad());
    }
    let mut key = [0; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(hex.get(2 * i..2 * i + 2).ok_or_else(bad)?, 16)
            .map_err(|_| bad())?;
    }
    Ok(key)
}

/// A session that ends releases its std sides to its upload pool; outside
/// `hirsel serve` it also waits for the pool up to `host.remote.drain_s`.
impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(uploads) = &self.uploads {
            match crate::working_sets::serving() {
                true => uploads.release(),
                false => uploads.drain(self.policy.drain),
            }
        }
    }
}

impl Remote {
    /// The keys this session's results rest on so far.
    pub(crate) fn basis(&self) -> Basis {
        self.used.lock().unwrap().clone()
    }

    /// The remote `config` describes, or none when it would read nothing
    /// and write nothing.
    pub(crate) fn new(
        config: Config,
        transport: &Transport,
        cli: Assignments,
    ) -> Result<Option<Self>, String> {
        // An offline request opens a `file://` endpoint, which makes no connection, and skips an
        // HTTP one as if none were configured.
        if transport.is_offline() && portable::directory(config.url.trim_end_matches('/')).is_none()
        {
            return Ok(None);
        }
        let policy = Policy::resolve(&config, cli)?;
        let keys = |list: &[String]| {
            list.iter()
                .map(|hex| public_key(hex).map(Builder::new))
                .collect::<Result<Vec<_>, _>>()
        };
        let trusted = keys(&config.trusted)?;
        let checkers = keys(&config.trusted_checkers)?;
        let signer = match &config.signing_key {
            Some(path) => {
                let pkcs8 =
                    fs::read(path).map_err(|e| format!("{}: {e}", Path::new(path).display()))?;
                let public = hirsel_core_net::key_wrap::ed25519_public(&pkcs8).map_err(|_| {
                    format!("{}: not a PKCS#8 Ed25519 key", Path::new(path).display())
                })?;
                Some(Signer {
                    pkcs8,
                    builder: Builder::new(public),
                })
            }
            None => None,
        };
        if trusted.is_empty() && checkers.is_empty() && signer.is_none() {
            return Ok(None);
        }
        let url = config.url.trim_end_matches('/').to_owned();
        if portable::directory(&url).is_none()
            && !(url.starts_with("http://") || url.starts_with("https://"))
        {
            return Err(format!(
                "cache.remote url `{url}` requires HTTP(S) or file:///absolute/path"
            ));
        }
        let agent = transport.agent().cloned();
        let slots = Arc::new(Slots {
            limit: policy.requests,
            busy: Mutex::new(0),
            freed: Condvar::new(),
        });
        let session = |trusted, checkers, uploads| Self {
            url: url.clone(),
            trusted,
            checkers,
            signer: signer.clone(),
            agent: agent.clone(),
            policy,
            used: Mutex::new(Basis::default()),
            slots: Arc::clone(&slots),
            writes: AtomicBool::new(true),
            sent: Mutex::new(HashSet::new()),
            uploads,
        };
        let uploads = signer.is_some().then(|| {
            Arc::new(Uploads {
                remote: session(Vec::new(), Vec::new(), None),
                workers: (policy.requests / 2).max(1),
                queue: Mutex::new(Queue::default()),
                idle: Condvar::new(),
            })
        });
        Ok(Some(session(trusted, checkers, uploads)))
    }

    /// `each` of `items`, run on up to `host.remote.requests` threads at
    /// once, in `items`' order.
    fn fan<T: Sync, R: Send>(&self, items: &[T], each: impl Fn(&T) -> R + Sync) -> Vec<R> {
        let threads = self.policy.requests.min(items.len());
        if threads <= 1 {
            return items.iter().map(each).collect();
        }
        let next = AtomicUsize::new(0);
        let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            break;
                        };
                        *results[index].lock().unwrap() = Some(each(item));
                    }
                });
            }
        });
        results
            .into_iter()
            .map(|result| result.into_inner().unwrap().expect("every item ran"))
            .collect()
    }

    fn request<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        request
            .config()
            .http_status_as_error(false)
            .timeout_connect(Some(self.policy.connect))
            .timeout_per_read(Some(self.policy.read))
            .build()
    }

    /// The object record under `key`, read from `store` or received.
    pub(crate) fn object(
        &self,
        store: &Store,
        key: ContentHash,
    ) -> io::Result<Option<(Bare, NativeObject)>> {
        match self.signed(store, Kind::Object, key)? {
            Some(signed) => native_object::load_payload(store, &signed.payload),
            None => Ok(None),
        }
    }

    /// The record of `kind` under `key` signed by a listed builder, kept in
    /// `store`'s `r/` or received, with every blob it names in `store`'s
    /// own `o/`.
    pub(crate) fn signed(
        &self,
        store: &Store,
        kind: Kind,
        key: ContentHash,
    ) -> io::Result<Option<Signed>> {
        self.first(
            &self.trusted,
            kind,
            key,
            |_| store,
            |builder, signed| {
                if !self.blobs(store, &signed)? {
                    return Ok(None);
                }
                self.used.lock().unwrap().builders.insert(builder.id);
                Ok(Some(signed))
            },
        )
    }

    /// What `accept` makes of the first of `builders`' records of `kind`
    /// under `key` it accepts, each in the store `at` gives for it: the kept
    /// records in `builders`' order, then those received, every builder's
    /// asked for at once.
    fn first<'s, T>(
        &self,
        builders: &[Builder],
        kind: Kind,
        key: ContentHash,
        at: impl Fn(usize) -> &'s Store + Sync,
        mut accept: impl FnMut(&Builder, Signed) -> io::Result<Option<T>>,
    ) -> io::Result<Option<T>> {
        let mut asked = Vec::new();
        for (index, builder) in builders.iter().enumerate() {
            let listed = std::slice::from_ref(builder);
            match at(index).signed(kind, key, listed, self.policy.record_bytes)? {
                Some(signed) => {
                    if let Some(accepted) = accept(builder, signed)? {
                        return Ok(Some(accepted));
                    }
                }
                None => asked.push(index),
            }
        }
        let received = self.fan(&asked, |&index| {
            let builder = &builders[index];
            match self.get_record(&record_path(builder.id, key)) {
                Some(bytes) => {
                    at(index).keep_signed(&bytes, kind, key, std::slice::from_ref(builder))
                }
                None => Ok(None),
            }
        });
        for (index, signed) in asked.into_iter().zip(received) {
            if let Some(signed) = signed?
                && let Some(accepted) = accept(&builders[index], signed)?
            {
                return Ok(Some(accepted));
            }
        }
        Ok(None)
    }

    /// Whether every blob `signed` names is in `store`'s `o/`, each received
    /// one checked against its name; the missing ones are asked for at once.
    fn blobs(&self, store: &Store, signed: &Signed) -> io::Result<bool> {
        if !self
            .policy
            .allows_blobs(signed.blobs.iter().map(|&(_, len)| len))
        {
            return Ok(false);
        }
        let refused = AtomicBool::new(false);
        let received = self.fan(&signed.blobs, |&(address, len)| {
            if refused.load(Ordering::Relaxed) {
                return Ok(false);
            }
            if fs::metadata(store.blob_path(address)).is_ok_and(|m| m.len() == len) {
                return Ok(true);
            }
            let received = self.get_blob(store, address, len);
            if !matches!(received, Ok(true)) {
                refused.store(true, Ordering::Relaxed);
            }
            received
        });
        for received in received {
            if !received? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A listed builder's std side under `key`, unpacked into a side of
    /// `cache` whose records carry that builder's id, when one is received.
    pub(crate) fn std_side(&self, cache: &Store, key: ContentHash) -> io::Result<Option<Store>> {
        let mut sides = Vec::with_capacity(self.trusted.len());
        for builder in &self.trusted {
            let name =
                ContentHash::of_parts("hirsel.remote-side.v1", [&builder.id.0[..], &key.0[..]]);
            let side = cache.side(name)?.origin(builder.id);
            if side.get(key)?.is_some() {
                self.used.lock().unwrap().builders.insert(builder.id);
                return Ok(Some(side));
            }
            sides.push(side);
        }
        let index = |builder: &Builder| {
            (self.trusted.iter())
                .position(|listed| listed.id == builder.id)
                .expect("a listed builder")
        };
        self.first(
            &self.trusted,
            Kind::Std,
            key,
            |at| &sides[at],
            |builder, signed| {
                let side = &sides[index(builder)];
                if !self.blobs(side, &signed)? {
                    return Ok(None);
                }
                self.used.lock().unwrap().builders.insert(builder.id);
                Ok(unpack(side, &signed)?.then(|| side.clone()))
            },
        )
    }

    /// The remote's answer to a `GET` of `path`, with the slot its body
    /// holds until it is read.
    fn response(&self, path: &str) -> Option<(Slot<'_>, ureq::http::Response<ureq::Body>)> {
        let unavailable = self.health(|h| {
            h.failed_at
                .is_some_and(|at| at.elapsed() < self.policy.down)
                || h.lacks(path, self.policy.missing)
        });
        if unavailable {
            return None;
        }
        let slot = self.slots.take();
        let get = self
            .request(self.http().get(format!("{}/{path}", self.url)))
            .call();
        match Answer::of(get) {
            (Answer::Status(200), response) => response.map(|response| (slot, response)),
            (Answer::Status(404), _) => {
                self.health(|h| h.miss(path, self.policy.missing));
                None
            }
            (Answer::Status(_) | Answer::Denied, _) => None,
            (Answer::Failed, _) => {
                self.trip();
                None
            }
        }
    }

    fn get_record(&self, path: &str) -> Option<Vec<u8>> {
        if let Some(dir) = portable::directory(&self.url) {
            return portable::read_record(&dir.join(path), self.policy.record_bytes).ok();
        }
        let (_slot, mut response) = self.response(path)?;
        match response
            .body_mut()
            .with_config()
            .limit(self.policy.record_bytes)
            .read_to_vec()
        {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                self.body_error(error);
                None
            }
        }
    }

    fn body_error(&self, error: ureq::Error) {
        if !matches!(error, ureq::Error::BodyExceedsLimit(_)) {
            self.trip();
        }
    }

    fn get_blob(&self, store: &Store, address: ContentHash, len: u64) -> io::Result<bool> {
        if let Some(dir) = portable::directory(&self.url) {
            let source = dir.join(blob_path(address));
            let Ok(mut input) = portable::open_file(&source) else {
                return Ok(false);
            };
            let at = |error| store.failed(&source, error);
            return publish_blob(store, address, len, |out| {
                Ok(input.metadata().map_err(at)?.len() == len
                    && digest_copy(&mut input, out, len).map_err(|error| match error {
                        BlobIo::Read(error) => at(error),
                        BlobIo::Write(error) => error,
                    })? == Some(address))
            });
        }
        let Some((_slot, mut response)) = self.response(&blob_path(address)) else {
            return Ok(false);
        };
        let mut reader = response.body_mut().with_config().limit(len).reader();
        publish_blob(store, address, len, |file| {
            let hash = match digest_copy(&mut reader, file, len) {
                Ok(hash) => hash,
                Err(BlobIo::Read(error)) => {
                    self.body_error(error.into());
                    return Ok(false);
                }
                Err(BlobIo::Write(error)) => return Err(error),
            };
            match reader.read(&mut [0]) {
                Ok(0) => Ok(hash == Some(address)),
                Ok(_) => unreachable!("the body reader limits bytes to the declared length"),
                Err(error) => {
                    self.body_error(error.into());
                    Ok(false)
                }
            }
        })
    }

    /// The HTTP client; only an HTTP endpoint's paths reach it.
    fn http(&self) -> &ureq::Agent {
        self.agent.as_ref().expect("an HTTP endpoint has an agent")
    }

    fn down(&self) -> bool {
        self.health(|h| {
            h.failed_at
                .is_some_and(|at| at.elapsed() < self.policy.down)
        })
    }
    fn trip(&self) {
        self.health(|h| h.failed_at = Some(Instant::now()));
    }
    fn health<T>(&self, f: impl FnOnce(&mut Health) -> T) -> T {
        let mut health = HEALTH.lock().unwrap();
        f(health
            .get_or_insert_with(HashMap::new)
            .entry(self.url.clone())
            .or_default())
    }
}

/// Write a received std side's blobs from its pack, each checked against
/// its name, then its records under the builder's origin; whether all of it
/// checked.
fn unpack(side: &Store, signed: &Signed) -> io::Result<bool> {
    type Manifest = (u32, Vec<(ContentHash, Vec<u8>)>, Vec<(ContentHash, u64)>);
    let Some((STD_MANIFEST_SCHEMA, records, index)) = crate::decode::<Manifest>(&signed.payload)
    else {
        return Ok(false);
    };
    let [(pack, len)] = signed.blobs[..] else {
        return Ok(false);
    };
    let pack_path = side.blob_path(pack);
    let at = |e| side.failed(&pack_path, e);
    let mut file = File::open(&pack_path).map_err(at)?;
    if file.metadata().map_err(at)?.len() != len
        || digest_copy(&mut file, &mut io::sink(), len)
            .map_err(BlobIo::into_io)
            .map_err(at)?
            != Some(pack)
    {
        return Ok(false);
    }
    file.rewind().map_err(at)?;
    let mut remaining = len;
    let pack_is_blob = index.iter().any(|&(address, _)| address == pack);
    for (address, len) in index {
        if len > remaining
            || !publish_blob(side, address, len, |out| {
                let copied = digest_copy(&mut file, out, len).map_err(|error| match error {
                    BlobIo::Read(error) => at(error),
                    BlobIo::Write(error) => error,
                })?;
                Ok(copied == Some(address))
            })?
        {
            return Ok(false);
        }
        remaining -= len;
    }
    if remaining != 0 {
        return Ok(false);
    }
    for (key, payload) in records {
        side.put_keyed(key, &payload)?;
    }
    if !pack_is_blob {
        let _ = fs::remove_file(&pack_path);
    }
    Ok(true)
}

enum BlobIo {
    Read(io::Error),
    Write(io::Error),
}

impl BlobIo {
    fn into_io(self) -> io::Error {
        match self {
            Self::Read(error) | Self::Write(error) => error,
        }
    }
}

/// Copy and hash exactly `len` bytes, leaving any following bytes unread.
fn digest_copy(
    input: &mut impl Read,
    output: &mut impl Write,
    len: u64,
) -> Result<Option<ContentHash>, BlobIo> {
    let mut input = input.take(len);
    let mut sha = sha2::Sha256::new();
    let mut chunk = [0; 64 * 1024];
    loop {
        let read = match input.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(BlobIo::Read(error)),
        };
        output.write_all(&chunk[..read]).map_err(BlobIo::Write)?;
        sha.update(&chunk[..read]);
    }
    Ok((input.limit() == 0).then(|| ContentHash(sha.finalize().into())))
}

fn publish_blob(
    store: &Store,
    address: ContentHash,
    len: u64,
    write: impl FnOnce(&mut File) -> io::Result<bool>,
) -> io::Result<bool> {
    let mut rejected = false;
    let published = store.publish_to(|file| {
        if !write(file)? {
            rejected = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "remote blob failed verification",
            ));
        }
        Ok((store.blob_path(address), ()))
    });
    if rejected {
        return Ok(false);
    }
    published?;
    if let Some(cas) = &store.cas {
        cas.wrote(len as usize);
    }
    super::wrote("bare");
    Ok(true)
}

fn record_path(signer: ContentHash, key: ContentHash) -> String {
    format!("r/{signer}/{key}")
}
fn blob_path(address: ContentHash) -> String {
    format!("o/{address}")
}

impl Records {
    /// The instance record under `key` in the store for `location`, this
    /// host's or a listed builder's.
    pub(crate) fn load(
        &self,
        location: Location,
        key: ContentHash,
    ) -> io::Result<Option<Instance>> {
        let store = self.store(location);
        if let Some(record) = native_object::load_instance(store, key)? {
            return Ok(Some(record));
        }
        let Some(remote) = &self.remote else {
            return Ok(None);
        };
        Ok(remote
            .signed(store, Kind::Instance, key)?
            .and_then(|signed| native_object::instance(&signed.payload)))
    }
    /// Publish an emitted instance ([`native_object::publish_instance`]) and
    /// offer it to the remote.
    pub(crate) fn offer(
        &self,
        store: &Store,
        key: ContentHash,
        object: &NativeObject,
        record: Instance,
    ) -> io::Result<(Bare, Option<Bare>)> {
        let published = native_object::publish_instance(store, key, object, record)?;
        if let Some(remote) = &self.remote {
            remote.offer(Kind::Instance, store, key);
        }
        Ok(published)
    }
}
