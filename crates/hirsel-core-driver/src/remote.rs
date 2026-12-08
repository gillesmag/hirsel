//! The remote cache: a depot of builders' signed `.hpack` packs (CAS S5,
//! ruling G1 = B), configured by `[cache.remote]` in
//! `$XDG_CONFIG_HOME/hirsel/config.hcfg` (docs/spec/cli.md, "Remote cache").
//!
//! A depot holds namespaces: `m/`, the main one, and `e/<namespace>/`, a
//! pull request's ([`Root`]). A session without a `namespace` reads and
//! writes `m/`; one with a namespace writes its own and reads it and `m/`.
//! A namespace holds `p/<sha256>`, packs named by the SHA-256 of their
//! bytes, and `c/<key id>/<scope>`, a builder's catalog of its packs for one
//! [`scope`]. Both are `store::hpack`'s signed form: the builder's Ed25519
//! key signs the root over the index, which carries the SHA-256 of every
//! entry. A
//! catalog's `DEPOT` rows name its packs, each with its length and where its
//! index starts. Only a listed builder's catalog is read, and only a pack
//! whose every entry is a record, or a blob named by its own SHA-256, is
//! used. Origin 0 of a depot pack is the builder's own namespace: object
//! records (release parts and development unit objects), development
//! instances and package images under their keys, with the blobs they name.
//! Any other origin is a release std side's key: the side's records and
//! blobs, all in one pack. A package image is admitted only by
//! `trusted_checkers`, a separate list: its signer and every contributor
//! must be in it ([`Remote::package_image`]).
//!
//! A session is opened by a build or test request (`request::run`) after the
//! launcher, host and operator commands have returned. On its first local
//! miss it opens the depot (`depot`): every listed builder's catalog is
//! asked for at once, against the copy kept, then the index of each pack not
//! kept yet, by a ranged `GET`. Catalogs and indexes are kept in the user's
//! content store under the builder's origin, so a name no catalog lists
//! costs no request. A hit fetches its entries by ranged `GET`s, checks each
//! against its signed SHA-256, and keeps them: a record under the builder's
//! origin, a blob under the store's own, a std side in the side of the
//! builder's origin. A received record never enters the local origin, so the
//! launcher and runner host, which open no session, reuse nothing this host
//! did not produce (launch.md, "a cached mapping"). A link over remote
//! content is keyed apart ([`bind`]).
//!
//! At most `host.remote.requests` requests are in flight to a remote at once.
//! A transport failure or a 5xx stops every request to it for
//! `host.remote.down_s`; a 401 or 403 on a write stops the session's writes
//! and nothing else. What a session offers is written when it ends, as new
//! packs and one catalog update (`upload`); a request that exits waits for
//! that up to `host.remote.drain_s` ([`Remote::finish_uploads`]), and a
//! served request never waits.
#[path = "remote_depot.rs"]
mod depot;
#[path = "remote_export.rs"]
mod export;
pub use export::export;
#[path = "remote_image.rs"]
mod image;
#[path = "remote_upload.rs"]
mod upload;
#[path = "remote_verdict.rs"]
pub mod verdict;
use depot::{Depot, Endpoint};
use upload::Uploads;

use crate::instances::{Location, Records};
use crate::native_object::{self, Instance};
use hirsel_config_schema::launch::{self as settings, Assignments, Number};
use hirsel_config_schema::user_v1::Remote as Config;
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_core_ir::source::NativeObject;
use hirsel_pkg::package_store::Transport;
use hirsel_store::{Bare, Store, VERSION, collect, kind};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use verdict::{Domain, Tier};

/// The transfer policy: `record_bytes` bounds each record, `blob_bytes` each
/// blob and the entries of one uploaded pack (so a whole std side), and
/// `work_bytes` the entries one lookup fetches and each catalog and index.
#[derive(Clone, Copy)]
struct Policy {
    down: Duration,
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
        settings::check_bounds(&[
            (settings::REMOTE_BLOB_BYTES, policy.blob_bytes),
            (settings::REMOTE_WORK_BYTES, policy.work_bytes),
        ])?;
        Ok(policy)
    }

    /// The bound of one entry of `kind`.
    fn entry_bytes(self, kind: u8) -> u64 {
        match kind {
            kind::BLOB => self.blob_bytes,
            _ => self.record_bytes,
        }
    }

    /// Whether one transfer of entries, each `(kind, len)`, is allowed: each
    /// within its bound, all within `work_bytes`.
    fn allows(self, entries: impl IntoIterator<Item = (u8, u64)>) -> bool {
        let mut remaining = self.work_bytes;
        for (kind, len) in entries {
            if len > self.entry_bytes(kind) || len > remaining {
                return false;
            }
            remaining -= len;
        }
        true
    }
}

/// The kinds of record that travel in a builder's own namespace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    /// An object record (`native_object::publish`): a release program
    /// part, or a development build's unit object.
    Object,
    /// A Cranelift development instance's record.
    Instance,
    /// A package image (PKG §10), under its image key (`image`). Only a key
    /// in `trusted_checkers` admits one.
    Image,
    TestVerdict,
}

impl Kind {
    /// Received checker pages share the record's builder origin.
    fn blobs(self, store: &Store, builder: &Builder) -> Store {
        match self {
            Self::Image => store.clone().origin(builder.id),
            Self::Object | Self::Instance | Self::TestVerdict => store.clone(),
        }
    }
}

/// The names of the blobs the record `payload` of `kind` names, sorted;
/// `None` when it is no such record.
fn blob_names(remote: &Remote, kind: Kind, payload: &[u8]) -> Option<Vec<ContentHash>> {
    let mut names: Vec<ContentHash> = match kind {
        Kind::Object | Kind::Instance => native_object::blobs(payload, kind == Kind::Instance)?
            .into_iter()
            .map(|bare| bare.address)
            .collect(),
        Kind::TestVerdict => verdict::Record::parse(payload)?.evidence.names(),
        Kind::Image => image::pages(remote, payload)?
            .into_iter()
            .map(|(_, address)| address)
            .collect(),
    };
    names.sort();
    names.dedup();
    Some(names)
}

/// A builder key a user listed: its Ed25519 public key and its id.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Builder {
    pub public: [u8; 32],
    pub id: ContentHash,
}

impl Builder {
    pub(crate) fn new(public: [u8; 32]) -> Self {
        Self {
            public,
            id: ContentHash::of_parts("hirsel.builder-key.v1", [&public[..]]),
        }
    }
}

/// The signing key this host uploads with.
#[derive(Clone)]
struct Signer {
    pkcs8: Vec<u8>,
    builder: Builder,
}

/// What a depot's catalogs are scoped by: the store's format, the verify
/// domain (`host:<triple>:<compiler>`) and the namespace. A catalog of
/// another scope lists nothing this build could use; the scope is no trust
/// boundary.
fn scope(tag: &str, domain: &Domain, prefix: &str) -> ContentHash {
    ContentHash::of_parts(
        tag,
        [
            &VERSION.to_le_bytes()[..],
            domain.to_string().as_bytes(),
            prefix.as_bytes(),
        ],
    )
}

/// One depot namespace a session reads: its path prefix (`m/` or
/// `e/<namespace>/`) and its catalogs' scopes.
#[derive(Clone)]
pub(crate) struct Root {
    pub(crate) prefix: String,
    scope: ContentHash,
    verdict_scope: ContentHash,
}

impl Root {
    fn new(prefix: String, domain: &Domain) -> Self {
        Self {
            scope: scope("hirsel.depot-scope.v2", domain, &prefix),
            verdict_scope: scope("hirsel.depot-verdict-scope.v2", domain, &prefix),
            prefix,
        }
    }
}

/// The namespace `namespace` names: one or more `/`-separated segments of
/// letters, digits, `.`, `_` and `-`, none of them `.` or `..`.
fn namespace(namespace: &str) -> Result<String, String> {
    let segment = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    namespace
        .split('/')
        .all(segment)
        .then(|| format!("e/{namespace}/"))
        .ok_or_else(|| {
            format!(
                "cache namespace `{namespace}` is not segments of [A-Za-z0-9._-] separated by /"
            )
        })
}

/// A remote cache, as one request reads and writes it.
pub struct Remote {
    endpoint: Endpoint,
    trusted: Vec<Builder>,
    /// The builders whose package images this host uses (`trusted_checkers`).
    checkers: Vec<Builder>,
    testers: Vec<Builder>,
    /// The highest tier each tester's verdicts count at.
    tiers: BTreeMap<ContentHash, Tier>,
    /// The tier this session writes at and the least it counts: `Ephemeral`
    /// in a namespace, else `Sentinel`.
    tier: Tier,
    epochs: BTreeMap<String, u64>,
    /// The namespaces this session reads, the one it writes first.
    roots: Vec<Root>,
    signer: Option<Signer>,
    policy: Policy,
    /// The content store the depot's catalogs and indexes are kept in.
    cache: PathBuf,
    /// The builders and checkers whose records this session used.
    used: Mutex<Basis>,
    /// The depot, once a lookup missed locally.
    depot: Arc<Mutex<Option<Arc<Depot>>>>,
    /// The session's uploads, when it has a signing key.
    uploads: Option<Arc<Uploads>>,
    owns_uploads: bool,
    /// Whether depot reads persist catalogs, pack indexes and fetched verdicts
    /// into local stores (`false` under `--no-cache-write`).
    pub(crate) persist_cache: bool,
}

/// Open this request's remote cache when it has transport permission.
pub fn for_request(
    transport: &Transport,
    config: Option<Config>,
    cli: Assignments,
    compiler: CompilerIdentity,
    store: Option<&Path>,
) -> Result<Option<Arc<Remote>>, String> {
    for_domain(transport, config, cli, Domain::host(compiler), store)
}

/// Open a remote cache scoped to `domain` (a host or external tool verify
/// domain) when it has transport permission.
pub fn for_domain(
    transport: &Transport,
    config: Option<Config>,
    cli: Assignments,
    domain: Domain,
    store: Option<&Path>,
) -> Result<Option<Arc<Remote>>, String> {
    match config {
        Some(config) => {
            let cache = store
                .map(Path::to_owned)
                .map_or_else(collect::user, Ok)
                .map_err(|error| error.to_string())?;
            Remote::open(config, transport, cli, domain, &cache).map(|remote| remote.map(Arc::new))
        }
        None => {
            cli.finish()?;
            Ok(None)
        }
    }
}

/// Validate and canonicalize `verdict_epochs` from `[cache.remote]`, even
/// when no remote session is opened (such as an offline/frozen HTTP remote
/// or empty trust lists) so local pass keys still honor configured epochs.
pub fn verdict_epochs(config: Option<&Config>) -> Result<BTreeMap<String, u64>, String> {
    let mut epochs = BTreeMap::new();
    let Some(config) = config else {
        return Ok(epochs);
    };
    for entry in &config.verdict_epochs {
        let name = if entry.domain == "host" {
            "host".to_owned()
        } else {
            entry
                .domain
                .parse::<Domain>()
                .ok()
                .filter(|d| matches!(d, Domain::Tool { .. }))
                .ok_or_else(|| {
                    format!(
                        "verdict epoch domain `{}` is neither `host` nor tool:<name>-v<N>",
                        entry.domain
                    )
                })?
                .epoch_name()
        };
        if epochs.insert(name, entry.epoch).is_some() {
            return Err(format!(
                "verdict epoch domain `{}` is listed twice",
                entry.domain
            ));
        }
    }
    Ok(epochs)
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
    match remote.record(store, Kind::Object, key)? {
        Some((_, payload)) => native_object::shared_payload(store, &payload),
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
/// it used, the `trusted_checkers` whose package images it used and the
/// `trusted_testers` that sealed it. A result is served only while every one
/// is still listed in its own list, each tester at the result's tier or
/// above.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Basis {
    builders: BTreeSet<ContentHash>,
    checkers: BTreeSet<ContentHash>,
    pub(crate) testers: BTreeSet<ContentHash>,
}

impl Basis {
    pub fn is_empty(&self) -> bool {
        self.builders.is_empty() && self.checkers.is_empty() && self.testers.is_empty()
    }
    /// Every key, in order, as a link key is bound over them.
    fn ids(&self) -> BTreeSet<ContentHash> {
        self.builders.union(&self.checkers).copied().collect()
    }
}

/// Whether `session` still trusts every key `basis` rests on, for a result
/// of `tier`: an empty basis rests on nothing; any other needs a session
/// that lists each builder in `trusted`, each checker in `trusted_checkers`
/// and each tester in `trusted_testers` at `tier` or above, so a tester
/// demoted after it sealed loses what it sealed. With no session (none
/// configured, or an `--offline` request skipping an HTTP endpoint) nothing
/// remote is trusted.
pub fn trusts(session: Option<&Remote>, basis: &Basis, tier: Tier) -> bool {
    if basis.is_empty() {
        return true;
    }
    let Some(remote) = session else {
        return false;
    };
    let listed = |list: &[Builder], id: &ContentHash| list.iter().any(|b| b.id == *id);
    basis.builders.iter().all(|id| listed(&remote.trusted, id))
        && basis.checkers.iter().all(|id| listed(&remote.checkers, id))
        && (basis.testers.iter()).all(|id| remote.tiers.get(id).is_some_and(|t| *t >= tier))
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

/// A session that ends releases its offers to its upload; outside
/// `hirsel serve` it also waits for the upload up to `host.remote.drain_s`.
impl Drop for Remote {
    fn drop(&mut self) {
        if self.owns_uploads
            && let Some(uploads) = &self.uploads
        {
            if crate::working_sets::serving() {
                uploads.release(true);
            } else {
                uploads.drain(self.policy.drain);
            }
        }
    }
}

impl Remote {
    /// The scope of `signer`'s catalog under `root`: a tester's verdicts
    /// are scoped apart from every other builder's records.
    fn catalog_scope(&self, root: &Root, signer: &Builder) -> ContentHash {
        match self.tester(signer) {
            true => root.verdict_scope,
            false => root.scope,
        }
    }

    fn tester(&self, signer: &Builder) -> bool {
        self.testers.iter().any(|key| key.id == signer.id)
    }

    /// The namespace this session writes.
    fn root(&self) -> &Root {
        &self.roots[0]
    }

    /// Start a test build with the basis of its checked inputs. Sibling
    /// builds share downloads and offers but collect their own builder IDs.
    pub fn test_build(&self) -> Self {
        Self {
            endpoint: self.endpoint.clone(),
            trusted: self.trusted.clone(),
            checkers: self.checkers.clone(),
            testers: self.testers.clone(),
            tiers: self.tiers.clone(),
            tier: self.tier,
            epochs: self.epochs.clone(),
            roots: self.roots.clone(),
            signer: self.signer.clone(),
            policy: self.policy,
            cache: self.cache.clone(),
            used: Mutex::new(self.basis()),
            depot: self.depot.clone(),
            uploads: self.uploads.clone(),
            owns_uploads: false,
            persist_cache: self.persist_cache,
        }
    }

    /// A read-only view of this remote that writes neither uploads nor local
    /// depot metadata/verdict caches (`--no-cache-write`).
    pub fn without_cache_writes(&self) -> Self {
        Self {
            endpoint: self.endpoint.clone(),
            trusted: self.trusted.clone(),
            checkers: self.checkers.clone(),
            testers: self.testers.clone(),
            tiers: self.tiers.clone(),
            tier: self.tier,
            epochs: self.epochs.clone(),
            roots: self.roots.clone(),
            signer: None,
            policy: self.policy,
            cache: self.cache.clone(),
            used: Mutex::new(self.basis()),
            depot: Arc::default(),
            uploads: None,
            owns_uploads: false,
            persist_cache: false,
        }
    }

    /// The keys this session's results rest on so far.
    pub fn basis(&self) -> Basis {
        self.used.lock().unwrap().clone()
    }

    /// The trust tier this session writes at and the least it counts.
    pub fn tier(&self) -> Tier {
        self.tier
    }

    /// Whether this session holds a signing key listed in `trusted_testers`.
    pub fn has_tester_signer(&self) -> bool {
        self.signer
            .as_ref()
            .is_some_and(|signer| self.tester(&signer.builder))
    }

    /// The remote `config` describes for `compiler`'s builds, or none when
    /// it would read nothing and write nothing. Its depot's catalogs and
    /// indexes are kept in the content store at `cache`.
    pub(crate) fn new(
        config: Config,
        transport: &Transport,
        cli: Assignments,
        compiler: CompilerIdentity,
        cache: &Path,
    ) -> Result<Option<Self>, String> {
        Self::open(config, transport, cli, Domain::host(compiler), cache)
    }

    fn open(
        config: Config,
        transport: &Transport,
        cli: Assignments,
        domain: Domain,
        cache: &Path,
    ) -> Result<Option<Self>, String> {
        let url = config.url.trim_end_matches('/').to_owned();
        let policy = Policy::resolve(&config, cli)?;
        let keys = |list: &[String]| {
            list.iter()
                .map(|hex| public_key(hex).map(Builder::new))
                .collect::<Result<Vec<_>, _>>()
        };
        let trusted = keys(&config.trusted)?;
        let checkers = keys(&config.trusted_checkers)?;
        let mut testers = Vec::new();
        let mut tiers = BTreeMap::new();
        for tester in &config.trusted_testers {
            let builder = Builder::new(public_key(&tester.key)?);
            let tier = match tester.tier {
                hirsel_config_schema::user_v1::Tier::Ephemeral => Tier::Ephemeral,
                hirsel_config_schema::user_v1::Tier::Sentinel => Tier::Sentinel,
                hirsel_config_schema::user_v1::Tier::Release => Tier::Release,
            };
            if tiers.insert(builder.id, tier).is_some() {
                return Err(format!("tester key `{}` is listed twice", tester.key));
            }
            testers.push(builder);
        }
        let epochs = verdict_epochs(Some(&config))?;
        let mut roots = vec![Root::new("m/".to_owned(), &domain)];
        if let Some(name) = &config.namespace {
            roots.insert(0, Root::new(namespace(name)?, &domain));
        }
        let tier = match config.namespace {
            Some(_) => Tier::Ephemeral,
            None => Tier::Sentinel,
        };
        let overlaps = |left: &[Builder], right: &[Builder]| {
            left.iter().any(|a| right.iter().any(|b| a.id == b.id))
        };
        if overlaps(&trusted, &checkers)
            || overlaps(&trusted, &testers)
            || overlaps(&checkers, &testers)
        {
            return Err("a signing key may have only one role in trusted, trusted_checkers and trusted_testers".into());
        }
        // An offline request opens a `file://` endpoint, which makes no connection, and skips an
        // HTTP one as if none were configured.
        if transport.is_offline() && depot::directory(&url).is_none() {
            return Ok(None);
        }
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
        if let Some(signer) = &signer
            && let Some(&listed) = tiers.get(&signer.builder.id)
            && listed < tier
        {
            return Err(format!(
                "signing key is listed at tier {} in trusted_testers, below session write tier {}",
                listed.name(),
                tier.name()
            ));
        }
        if trusted.is_empty() && checkers.is_empty() && testers.is_empty() && signer.is_none() {
            return Ok(None);
        }
        let endpoint = Endpoint::new(
            url,
            transport
                .agent()
                .map_err(|error| error.to_string())?
                .cloned(),
            policy,
            &config,
        )?;
        let session = |trusted, checkers, uploads| Self {
            endpoint: endpoint.clone(),
            trusted,
            checkers,
            signer: signer.clone(),
            policy,
            testers: testers.clone(),
            tiers: tiers.clone(),
            tier,
            epochs: epochs.clone(),
            roots: roots.clone(),
            cache: cache.to_owned(),
            used: Mutex::new(Basis::default()),
            depot: Arc::default(),
            uploads,
            owns_uploads: true,
            persist_cache: true,
        };
        let uploads = (signer.is_some())
            .then(|| Arc::new(Uploads::new(session(Vec::new(), Vec::new(), None))));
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

    /// The depot, opened on the first call (`Depot::open`).
    fn depot(&self) -> io::Result<Arc<Depot>> {
        let mut depot = self.depot.lock().unwrap();
        if let Some(depot) = &*depot {
            return Ok(Arc::clone(depot));
        }
        let mut builders = self.trusted.clone();
        for checker in &self.checkers {
            if !builders.iter().any(|b| b.id == checker.id) {
                builders.push(*checker);
            }
        }
        builders.extend_from_slice(&self.testers);
        let opened = Arc::new(Depot::open(self, &builders)?);
        *depot = Some(Arc::clone(&opened));
        Ok(opened)
    }

    /// The object record under `key`, kept or received.
    pub(crate) fn object(
        &self,
        store: &Store,
        key: ContentHash,
    ) -> io::Result<Option<(Bare, NativeObject)>> {
        match self.record(store, Kind::Object, key)? {
            Some((_, payload)) => native_object::load_payload(store, &payload),
            None => Ok(None),
        }
    }

    /// The payload of the record of `kind` under `key` of the first listed
    /// builder that has it (`trusted`, or `trusted_checkers` for an image),
    /// and that builder: kept in `store` under the builder's origin with
    /// every blob it names in `store`'s own, else received into both. The
    /// builder of a used object or instance is one this session's results
    /// rest on; an image's caller says which images it rests on
    /// ([`Remote::rests_on`]).
    pub(crate) fn record(
        &self,
        store: &Store,
        kind: Kind,
        key: ContentHash,
    ) -> io::Result<Option<(Builder, Vec<u8>)>> {
        let listed = match kind {
            Kind::TestVerdict => &self.testers,
            Kind::Image => &self.checkers,
            Kind::Object | Kind::Instance => &self.trusted,
        };
        let mut found = None;
        for builder in listed {
            if let Some(payload) = store.clone().origin(builder.id).get(key)?
                && let Some(names) = blob_names(self, kind, &payload)
                && all_blobs(&kind.blobs(store, builder), &names)?
            {
                found = Some((*builder, payload));
                break;
            }
        }
        if found.is_none() && !listed.is_empty() {
            let depot = self.depot()?;
            for builder in listed {
                if let Some(payload) = depot.record(self, store, kind, builder, key)? {
                    found = Some((*builder, payload));
                    break;
                }
            }
        }
        if let Some((builder, _)) = &found
            && matches!(kind, Kind::Instance | Kind::Object)
        {
            self.used.lock().unwrap().builders.insert(builder.id);
        }
        Ok(found)
    }

    /// A listed builder's std side under `key`: the side of `cache` under
    /// that builder's origin, kept or received.
    pub(crate) fn std_side(&self, cache: &Store, key: ContentHash) -> io::Result<Option<Store>> {
        let side = |builder: &Builder| cache.clone().origin(builder.id).side(key);
        let mut found = None;
        for builder in &self.trusted {
            if side(builder).get(key)?.is_some() {
                found = Some(builder);
                break;
            }
        }
        if found.is_none() && !self.trusted.is_empty() {
            let depot = self.depot()?;
            for builder in &self.trusted {
                if depot.side(self, &side(builder), builder, key)? {
                    found = Some(builder);
                    break;
                }
            }
        }
        Ok(found.map(|builder| {
            self.used.lock().unwrap().builders.insert(builder.id);
            side(builder)
        }))
    }
}

/// Whether every blob of `names` is in `store`.
fn all_blobs(store: &Store, names: &[ContentHash]) -> io::Result<bool> {
    for &name in names {
        if !store.has_blob(name)? {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Records {
    /// The instance record under `key` in the store for `location`, this
    /// host's or a listed builder's.
    pub(crate) fn load(
        &self,
        location: Location,
        key: ContentHash,
    ) -> io::Result<Option<std::sync::Arc<Instance>>> {
        if let Some(record) = crate::working_sets::link_batch::get_instance(key) {
            return Ok(Some(record));
        }
        let store = self.store(location);
        if let Some(record) = native_object::load_instance(store, key)? {
            let record = std::sync::Arc::new(record);
            crate::working_sets::link_batch::insert_instance(key, std::sync::Arc::clone(&record));
            return Ok(Some(record));
        }
        let Some(remote) = &self.remote else {
            return Ok(None);
        };
        Ok(remote
            .record(store, Kind::Instance, key)?
            .and_then(|(_, payload)| native_object::instance(&payload))
            .map(|record| {
                let record = std::sync::Arc::new(record);
                crate::working_sets::link_batch::insert_instance(
                    key,
                    std::sync::Arc::clone(&record),
                );
                record
            }))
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

/// What `hirsel cache info --json` reports: the depot's form and, for a
/// `file://` depot, its directory; what its catalogs are scoped by; the keys
/// this user lists and signs with; and the transfer limits.
#[derive(serde::Serialize)]
pub struct Capabilities {
    pub format: &'static str,
    pub store_version: u32,
    pub compiler: String,
    pub host: &'static str,
    location: Option<PathBuf>,
    depot: Option<String>,
    pub trusted_builders: BTreeSet<String>,
    pub trusted_checkers: BTreeSet<String>,
    /// Each tester's id and the tier it is listed at, `<id>:<tier>`.
    pub trusted_testers: BTreeSet<String>,
    pub signer: Option<String>,
    /// The namespace prefix the session writes: `m/` or `e/<namespace>/`.
    pub namespace: Option<String>,
    limits: Option<serde_json::Value>,
    packages: &'static str,
}

/// The capabilities under the current user's remote configuration `config`.
pub fn info(compiler: CompilerIdentity, config: Option<Config>) -> Result<Capabilities, String> {
    let depot = config.as_ref().map(|c| c.url.clone());
    if let Some(url) = depot.as_deref()
        && depot::directory(url).is_none()
    {
        depot::http_uri(url)?;
    }
    let location = (config.as_ref())
        .and_then(|c| depot::directory(c.url.trim_end_matches('/')))
        .map(Path::to_owned);
    let session = match config {
        Some(config) => {
            let online = Transport::online();
            Remote::new(
                config,
                &online,
                Assignments::default(),
                compiler,
                Path::new(""),
            )?
        }
        None => None,
    };
    let ids = |list: &[Builder]| list.iter().map(|b| b.id.to_string()).collect();
    Ok(Capabilities {
        format: "hpack",
        store_version: VERSION,
        compiler: compiler.0.to_string(),
        host: crate::host::HOST_TARGET.triple(),
        location,
        depot,
        trusted_builders: session
            .as_ref()
            .map_or_else(BTreeSet::new, |r| ids(&r.trusted)),
        trusted_checkers: session
            .as_ref()
            .map_or_else(BTreeSet::new, |r| ids(&r.checkers)),
        trusted_testers: session.as_ref().map_or_else(BTreeSet::new, |r| {
            (r.tiers.iter())
                .map(|(id, tier)| format!("{id}:{}", tier.name()))
                .collect()
        }),
        signer: (session.as_ref())
            .and_then(|r| r.signer.as_ref())
            .map(|s| s.builder.id.to_string()),
        namespace: session.as_ref().map(|r| r.root().prefix.clone()),
        limits: session.as_ref().map(|r| {
            serde_json::json!({
                "record_bytes": r.policy.record_bytes,
                "blob_bytes": r.policy.blob_bytes,
                "work_bytes": r.policy.work_bytes,
            })
        }),
        packages: "vendor",
    })
}
