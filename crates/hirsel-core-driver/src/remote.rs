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
//! must be in it ([`Remote::package_image`]). A fetched record is never written to `keys/`, so the
//! launcher and runner host, which read only `keys/` and open no session, reuse
//! nothing this host did not produce (launch.md, "a cached mapping"). A link
//! over remote content is keyed apart ([`bind`]).
//!
//! A session is opened by a build or test request (`request::run`) after the
//! launcher, host and operator commands have returned. A dead remote costs one
//! timeout: a failed request stops every request to it for the configured backoff, and a
//! missing name is not asked for again until its negative cache entry expires. Uploads run on one
//! background thread and are drained when the request concludes ([`Remote::finish_uploads`]).
#[path = "remote_image.rs"]
mod image;
#[path = "portable_cache.rs"]
pub mod portable;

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
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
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

/// What a remote failed or lacked, by URL, for every session of the process.
#[derive(Default)]
struct Health {
    failed_at: Option<Instant>,
    missing: HashMap<String, Instant>,
}
static HEALTH: Mutex<Option<HashMap<String, Health>>> = Mutex::new(None);

/// What an upload carries: a record of `kind` under `key` in `store`, or
/// the std side under `key` whole.
enum Offer {
    Record(Kind, Store, ContentHash),
    Side(Store, ContentHash),
    /// A package image this host's checker produced: its directory, its key
    /// and the builders of the received images its check rested on.
    Image(std::path::PathBuf, ContentHash, Vec<ContentHash>),
}

/// A remote cache, as one request reads and writes it.
pub struct Remote {
    url: String,
    trusted: Vec<Builder>,
    /// The builders whose package images this host uses (`trusted_checkers`).
    checkers: Vec<Builder>,
    signer: Option<Signer>,
    agent: ureq::Agent,
    policy: Policy,
    /// The builders whose records this session used.
    used: Mutex<BTreeSet<ContentHash>>,
    uploads: Mutex<Option<(Sender<Offer>, JoinHandle<()>)>>,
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
        Some(remote) => remote.used.lock().unwrap().clone(),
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

impl Drop for Remote {
    fn drop(&mut self) {
        self.finish_uploads();
    }
}

impl Remote {
    /// The remote `config` describes, or none when it would read nothing
    /// and write nothing.
    pub(crate) fn new(
        config: Config,
        transport: &Transport,
        cli: Assignments,
    ) -> Result<Option<Self>, String> {
        if transport.is_offline() {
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
        let agent = transport.agent().expect("online transport").clone();
        Ok(Some(Self {
            url,
            trusted,
            checkers,
            signer,
            agent,
            policy,
            used: Mutex::new(BTreeSet::new()),
            uploads: Mutex::new(None),
        }))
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
        for builder in &self.trusted {
            if let Some(signed) = self.from(store, kind, key, builder)? {
                return Ok(Some(signed));
            }
        }
        Ok(None)
    }

    fn from(
        &self,
        store: &Store,
        kind: Kind,
        key: ContentHash,
        builder: &Builder,
    ) -> io::Result<Option<Signed>> {
        let listed = std::slice::from_ref(builder);
        let Some(signed) = self.record(store, kind, key, builder)? else {
            return Ok(None);
        };
        if !self.blobs(store, &signed)? {
            return Ok(None);
        }
        self.used.lock().unwrap().insert(builder.id);
        Ok(Some(signed))
    }

    /// The record of `kind` under `key` that `builder` signed, kept in
    /// `store` or received and kept there.
    fn record(
        &self,
        store: &Store,
        kind: Kind,
        key: ContentHash,
        builder: &Builder,
    ) -> io::Result<Option<Signed>> {
        let listed = std::slice::from_ref(builder);
        if let Some(signed) = store.signed(kind, key, listed, self.policy.record_bytes)? {
            return Ok(Some(signed));
        }
        let Some(bytes) = self.get_record(&record_path(builder.id, key)) else {
            return Ok(None);
        };
        store.keep_signed(&bytes, kind, key, listed)
    }

    /// Whether every blob `signed` names is in `store`'s `o/`, each received
    /// one checked against its name.
    fn blobs(&self, store: &Store, signed: &Signed) -> io::Result<bool> {
        if !self
            .policy
            .allows_blobs(signed.blobs.iter().map(|&(_, len)| len))
        {
            return Ok(false);
        }
        for &(address, len) in &signed.blobs {
            let path = store.blob_path(address);
            if fs::metadata(&path).is_ok_and(|m| m.len() == len) {
                continue;
            }
            if !self.get_blob(store, address, len)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// A listed builder's std side under `key`, unpacked into a side of
    /// `cache` whose records carry that builder's id, when one is received.
    pub(crate) fn std_side(&self, cache: &Store, key: ContentHash) -> io::Result<Option<Store>> {
        for builder in &self.trusted {
            let name =
                ContentHash::of_parts("hirsel.remote-side.v1", [&builder.id.0[..], &key.0[..]]);
            let side = cache.side(name)?.origin(builder.id);
            if side.get(key)?.is_some() {
                return Ok(Some(side));
            }
            let Some(signed) = self.from(&side, Kind::Std, key, builder)? else {
                continue;
            };
            if unpack(&side, &signed)? {
                return Ok(Some(side));
            }
        }
        Ok(None)
    }

    /// Upload the record under `key` in `store`, of `kind`, with its blobs.
    pub(crate) fn offer(&self, kind: Kind, store: &Store, key: ContentHash) {
        self.send(Offer::Record(kind, store.clone(), key));
    }
    /// Upload the std side under `key`, this host's, when the request ends:
    /// its parts are generated as the program's link reads them.
    pub(crate) fn offer_side(&self, side: &Store, key: ContentHash) {
        self.send(Offer::Side(side.clone(), key));
    }

    pub fn finish_uploads(&self) {
        if let Some((offers, worker)) = self.uploads.lock().unwrap().take() {
            drop(offers);
            let _ = worker.join();
        }
    }

    fn send(&self, offer: Offer) {
        if self.signer.is_none() {
            return;
        }
        let mut uploads = self.uploads.lock().unwrap();
        let (offers, _) = uploads.get_or_insert_with(|| {
            let (offers, received) = channel();
            let remote = Remote {
                url: self.url.clone(),
                trusted: Vec::new(),
                checkers: Vec::new(),
                signer: self.signer.clone(),
                agent: self.agent.clone(),
                policy: self.policy,
                used: Mutex::new(BTreeSet::new()),
                uploads: Mutex::new(None),
            };
            let worker = std::thread::spawn(move || {
                let mut sides = Vec::new();
                for offer in received {
                    match offer {
                        Offer::Record(kind, store, key) => remote.upload(kind, &store, key),
                        Offer::Side(side, key) => sides.push((side, key)),
                        Offer::Image(image, key, contributors) => {
                            remote.upload_image(&image, key, contributors)
                        }
                    }
                }
                for (side, key) in sides {
                    remote.upload_side(&side, key);
                }
            });
            (offers, worker)
        });
        let _ = offers.send(offer);
    }

    fn upload(&self, kind: Kind, store: &Store, key: ContentHash) {
        let Ok(Some(payload)) = store.get(key) else {
            return;
        };
        let Some(bares) = native_object::blobs(&payload, kind == Kind::Instance) else {
            return;
        };
        if !self.policy.allows_record(bares.len(), payload.len() as u64) {
            return;
        }
        let mut blobs = Vec::with_capacity(bares.len());
        let mut files = Vec::with_capacity(bares.len());
        let mut remaining = self.policy.work_bytes;
        for bare in bares {
            let Some(file) = store
                .layers(store.blob_path(bare.address))
                .find_map(|(path, own)| {
                    let mut file = File::open(path).ok()?;
                    let len = file.metadata().ok()?.len();
                    if len > self.policy.blob_bytes.min(remaining)
                        || digest_copy(&mut file, &mut io::sink(), len)
                            .ok()
                            .flatten()?
                            != bare.address
                    {
                        return None;
                    }
                    file.rewind().ok()?;
                    if own && store.cas.is_some() {
                        super::collect::touch(&file);
                    }
                    Some((file, len))
                })
            else {
                return;
            };
            blobs.push((bare.address, file.1));
            remaining -= file.1;
            files.push(file.0);
        }
        for ((address, len), mut file) in blobs.iter().copied().zip(files) {
            if !self.put_blob(address, &mut file, len) {
                return;
            }
        }
        self.put_record(kind, key, &blobs, &payload);
    }

    /// Pack the side under `key` on disk, with the per-blob transfer limit
    /// bounding the temporary file and the HTTP body in both directions.
    fn upload_side(&self, side: &Store, key: ContentHash) {
        let signer = self.signer.as_ref().expect("an uploading session");
        if self.has(&record_path(signer.builder.id, key)) {
            return;
        }
        let (Ok(mut pack), mut index, mut records) = (side.temporary(), Vec::new(), Vec::new())
        else {
            return;
        };
        let mut len = 0;
        for address in names(side.root(), super::collect::BLOBS) {
            let Ok(mut source) = File::open(side.blob_path(address)) else {
                return;
            };
            let Ok(bytes) = source.metadata().map(|m| m.len()) else {
                return;
            };
            if bytes > self.policy.blob_bytes - len
                || !matches!(digest_copy(&mut source, &mut pack.file, bytes), Ok(Some(hash)) if hash == address)
            {
                return;
            }
            index.push((address, bytes));
            len += bytes;
        }
        let mut retained_bytes = 0;
        for name in names(side.root(), super::collect::RECORDS) {
            if let Ok(Some(payload)) = side.get(name) {
                let bytes = payload.len() as u64;
                if bytes > self.policy.record_bytes - retained_bytes {
                    return;
                }
                retained_bytes += bytes;
                records.push((name, payload));
            }
        }
        let manifest = (STD_MANIFEST_SCHEMA, records, index);
        let Ok(payload_bytes) = hirsel_core_ids::encoding::fixed_size(&manifest) else {
            return;
        };
        if !self.policy.allows_record(1, payload_bytes) {
            return;
        }
        let Ok(payload) = crate::encode(&manifest) else {
            return;
        };
        if pack.file.rewind().is_err() {
            return;
        }
        let Ok(Some(address)) = digest_copy(&mut pack.file, &mut io::sink(), len) else {
            return;
        };
        if pack.file.rewind().is_ok() && self.put_blob(address, &mut pack.file, len) {
            self.put_record(Kind::Std, key, &[(address, len)], &payload);
        }
    }

    fn put_record(
        &self,
        kind: Kind,
        key: ContentHash,
        blobs: &[(ContentHash, u64)],
        payload: &[u8],
    ) {
        let signer = self.signer.as_ref().expect("an uploading session");
        if !self.policy.allows_record(blobs.len(), payload.len() as u64) {
            return;
        }
        let mut bytes = signed::unsigned(kind, key, signer.builder.id, blobs, payload);
        let Ok(signature) = hirsel_core_net::key_wrap::sign(
            hirsel_core_net::key_wrap::SignAlg::Ed25519,
            &signer.pkcs8,
            &signed::message(&bytes),
            hirsel_core_net::key_wrap::SigningRandom::Host,
        ) else {
            return;
        };
        bytes.extend(signature);
        let name = record_path(signer.builder.id, key);
        if let Some(dir) = portable::directory(&self.url) {
            let _ = portable::write_file(&dir.join(name), &mut &bytes[..], bytes.len() as u64);
        } else {
            self.put(&name, &bytes[..], bytes.len() as u64);
        }
    }

    fn put_blob(&self, address: ContentHash, file: &mut File, len: u64) -> bool {
        let path = blob_path(address);
        if let Some(dir) = portable::directory(&self.url) {
            return portable::write_file(&dir.join(path), file, len).is_ok();
        }
        self.has(&path) || self.put(&path, ureq::SendBody::from_reader(&mut file.take(len)), len)
    }

    /// Whether the remote holds `path`.
    fn has(&self, path: &str) -> bool {
        if let Some(dir) = portable::directory(&self.url) {
            return dir.join(path).is_file();
        }
        if self.down() {
            return false;
        }
        match self
            .request(self.agent.head(format!("{}/{path}", self.url)))
            .call()
        {
            Ok(response) => response.status().as_u16() == 200,
            Err(_) => {
                self.trip();
                false
            }
        }
    }

    fn put(&self, path: &str, body: impl ureq::AsSendBody, len: u64) -> bool {
        if self.down() {
            return false;
        }
        let put = self
            .request(self.agent.put(format!("{}/{path}", self.url)))
            .header("Content-Length", len.to_string())
            .send(body);
        match put {
            Ok(response) if response.status().is_success() => {
                self.health(|h| h.missing.remove(path));
                true
            }
            Ok(response) if response.status().as_u16() == 413 => false,
            _ => {
                self.trip();
                false
            }
        }
    }

    fn response(&self, path: &str) -> Option<ureq::http::Response<ureq::Body>> {
        let unavailable = self.health(|h| {
            h.failed_at
                .is_some_and(|at| at.elapsed() < self.policy.down)
                || h.missing
                    .get(path)
                    .is_some_and(|at| at.elapsed() < self.policy.missing)
        });
        if unavailable {
            return None;
        }
        match self
            .request(self.agent.get(format!("{}/{path}", self.url)))
            .call()
        {
            Ok(response) if response.status().as_u16() == 200 => Some(response),
            Ok(response) if response.status().as_u16() == 404 => {
                self.health(|h| h.missing.insert(path.to_owned(), Instant::now()));
                None
            }
            Ok(response) if response.status().as_u16() == 413 => None,
            _ => {
                self.trip();
                None
            }
        }
    }

    fn get_record(&self, path: &str) -> Option<Vec<u8>> {
        if let Some(dir) = portable::directory(&self.url) {
            return portable::read_record(&dir.join(path), self.policy.record_bytes).ok();
        }
        let mut response = self.response(path)?;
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
        let Some(mut response) = self.response(&blob_path(address)) else {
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

/// The names of the files under `directory` of the content store at `root`.
fn names(root: &Path, directory: &str) -> Vec<ContentHash> {
    let mut found = Vec::new();
    for shard in fs::read_dir(root.join(directory))
        .into_iter()
        .flatten()
        .flatten()
    {
        for file in fs::read_dir(shard.path()).into_iter().flatten().flatten() {
            let hex = [shard.file_name(), file.file_name()]
                .map(|n| n.to_string_lossy().into_owned())
                .concat();
            if let Ok(name) = public_key(&hex) {
                found.push(ContentHash(name));
            }
        }
    }
    found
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
