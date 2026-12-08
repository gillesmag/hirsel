use super::protocol_error;
use crate::host_file::{RunGrants, RunPart};
use hirsel_core_net::{TlsTrust, secret_aead::SecretBytes};
use hirsel_rt_kernel::provider::Outcome;
use hirsel_tls::TlsProfile;
use rustls::{
    ClientConfig, NamedGroup, RootCertStore, ServerConfig,
    client::{
        ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls12Resumption,
        Tls13ClientSessionValue,
    },
    pki_types::{CertificateDer, ServerName},
    sign::CertifiedKey,
};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

/// Reserve the upper bound for an opaque rustls TCP TLS 1.3 session. The
/// ticket and the verified chain each have a 64 KiB wire bound. The chain
/// has at most 13,107 entries (five wire bytes per entry before DER), and
/// rustls clones the chain into the session. This also covers the name,
/// PSK, session object, and ticket collection storage.
const TICKET_BYTES: usize = 1024 * 1024;
/// Fixed per-entry storage for the pinned rustls provider, verifier,
/// resolver, session store and configuration, including collection overhead.
const CONFIG_BYTES: usize = 16 * 1024;
const ROOT_ENTRY_BYTES: usize = 1024;

#[derive(Debug)]
struct Budget {
    limit: usize,
    used: usize,
    refused: u64,
}

impl Budget {
    fn insert(&mut self, bytes: usize) -> bool {
        if bytes > self.limit - self.used {
            self.refused = self.refused.saturating_add(1);
            return false;
        }
        self.used += bytes;
        true
    }
}

struct TrustedRoots {
    pem: Box<[u8]>,
    pin: TlsTrust,
    store: Arc<RootCertStore>,
}

/// Maximum distinct ALPN preference lists cached per server identity.
const MAX_SERVER_ALPN_CONFIGS: usize = 16;

/// Fixed per-run entry cap for the `secret.unwrap` LRU cache.
/// 4,096 entries covers a large multi-tenant edge (4,096 distinct installed
/// certificates/keys) while bounding cached plaintext memory to ~1-2 MiB
/// (typical P-256/Ed25519 PKCS#8 is ~64-140 B; RSA-2048 is ~1.2 KiB).
pub const UNWRAP_CACHE_CAP: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct UnwrapKey {
    kek_designation: u64,
    blob_sha256: [u8; 32],
    uses: Box<str>,
}

struct UnwrapNode {
    key: UnwrapKey,
    bytes: Arc<SecretBytes>,
    identity_id: u64,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Bounded O(1) LRU cache for `secret.unwrap` keyed by
/// `(KEK designation, SHA-256 of wrapped blob, canonical uses string)`.
struct UnwrapLru {
    cap: usize,
    nodes: Vec<Option<UnwrapNode>>,
    free: Vec<usize>,
    by_key: HashMap<UnwrapKey, usize>,
    identities: HashSet<u64>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl Default for UnwrapLru {
    fn default() -> Self {
        Self::new(UNWRAP_CACHE_CAP)
    }
}

impl UnwrapLru {
    fn new(cap: usize) -> Self {
        Self {
            cap,
            nodes: Vec::new(),
            free: Vec::new(),
            by_key: HashMap::new(),
            identities: HashSet::new(),
            head: None,
            tail: None,
        }
    }

    fn len(&self) -> usize {
        self.by_key.len()
    }

    fn has_identity(&self, identity_id: u64) -> bool {
        self.identities.contains(&identity_id)
    }

    #[expect(clippy::unwrap_used, reason = "linked indices name occupied nodes")]
    fn link_front(&mut self, idx: usize) {
        let old_head = self.head;
        {
            let node = self.nodes[idx].as_mut().unwrap();
            node.prev = None;
            node.next = old_head;
        }
        if let Some(old) = old_head {
            self.nodes[old].as_mut().unwrap().prev = Some(idx);
        } else {
            self.tail = Some(idx);
        }
        self.head = Some(idx);
    }

    #[expect(clippy::unwrap_used, reason = "linked indices name occupied nodes")]
    fn unlink(&mut self, idx: usize) {
        let (prev, next) = {
            let node = self.nodes[idx].as_mut().unwrap();
            let pair = (node.prev, node.next);
            node.prev = None;
            node.next = None;
            pair
        };
        match prev {
            Some(p) => self.nodes[p].as_mut().unwrap().next = next,
            None => self.head = next,
        }
        match next {
            Some(n) => self.nodes[n].as_mut().unwrap().prev = prev,
            None => self.tail = prev,
        }
    }

    fn move_to_front(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        self.unlink(idx);
        self.link_front(idx);
    }

    #[expect(clippy::unwrap_used, reason = "linked indices name occupied nodes")]
    fn remove_slot(&mut self, idx: usize) -> UnwrapNode {
        self.unlink(idx);
        let node = self.nodes[idx].take().unwrap();
        self.by_key.remove(&node.key);
        self.identities.remove(&node.identity_id);
        self.free.push(idx);
        node
    }

    fn get(
        &mut self,
        kek_designation: u64,
        blob_sha256: [u8; 32],
        uses: &str,
    ) -> Option<(Arc<SecretBytes>, u64)> {
        let key = UnwrapKey {
            kek_designation,
            blob_sha256,
            uses: uses.into(),
        };
        let &idx = self.by_key.get(&key)?;
        self.move_to_front(idx);
        #[expect(clippy::unwrap_used, reason = "by_key names occupied nodes")]
        let node = self.nodes[idx].as_ref().unwrap();
        Some((node.bytes.clone(), node.identity_id))
    }

    /// Insert or return an existing entry. Returns `(entry, evicted_nodes)`.
    fn insert(
        &mut self,
        kek_designation: u64,
        blob_sha256: [u8; 32],
        uses: Box<str>,
        bytes: Arc<SecretBytes>,
        identity_id: u64,
    ) -> ((Arc<SecretBytes>, u64), Vec<UnwrapNode>) {
        let key = UnwrapKey {
            kek_designation,
            blob_sha256,
            uses,
        };
        if let Some(&idx) = self.by_key.get(&key) {
            self.move_to_front(idx);
            #[expect(clippy::unwrap_used, reason = "by_key names occupied nodes")]
            let node = self.nodes[idx].as_ref().unwrap();
            return ((node.bytes.clone(), node.identity_id), Vec::new());
        }
        let mut evicted = Vec::new();
        while self.by_key.len() >= self.cap {
            let Some(tail) = self.tail else { break };
            evicted.push(self.remove_slot(tail));
        }
        let node = UnwrapNode {
            key: key.clone(),
            bytes: bytes.clone(),
            identity_id,
            prev: None,
            next: None,
        };
        let idx = match self.free.pop() {
            Some(slot) => {
                self.nodes[slot] = Some(node);
                slot
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() - 1
            }
        };
        self.by_key.insert(key, idx);
        self.identities.insert(identity_id);
        self.link_front(idx);
        ((bytes, identity_id), evicted)
    }

    fn evict_kek(&mut self, kek_designation: u64) -> Vec<UnwrapNode> {
        let doomed: Vec<usize> = self
            .by_key
            .iter()
            .filter_map(|(key, &idx)| (key.kek_designation == kek_designation).then_some(idx))
            .collect();
        doomed
            .into_iter()
            .map(|idx| self.remove_slot(idx))
            .collect()
    }
}

/// Compiled server TLS identity cached per `(identity id, leaf SHA-256)`.
/// Evicted immediately when the identity's designation or backing unwrap entry
/// is released (TLS-9).
struct ServerIdentity {
    leaf_sha256: [u8; 32],
    certified: Arc<CertifiedKey>,
    configs: Vec<(TlsProfile, Vec<Vec<u8>>, Arc<ServerConfig>)>,
}

/// Host counters for server TLS identity caching and KEK unwraps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ServerStats {
    pub pkcs8_parses: u64,
    pub config_builds: u64,
    pub cache_hits: u64,
    pub kek_unwraps: u64,
    pub unwrap_cache_hits: u64,
    pub unwrap_cache_evictions: u64,
    pub unwrap_cache_entries: usize,
    pub cached_identities: usize,
}

#[derive(Default)]
struct Entries {
    roots: Vec<TrustedRoots>,
    clients: Vec<(TlsProfile, Arc<RootCertStore>, Arc<ClientConfig>)>,
    servers: HashMap<u64, Vec<ServerIdentity>>,
    unwraps: UnwrapLru,
}

pub struct Cache {
    settings: Result<hirsel_rt_reactor::TlsSettings, hirsel_rt_reactor::TlsSettingsError>,
    pub(crate) system: OnceLock<Result<Arc<RootCertStore>, i32>>,
    entries: Mutex<Entries>,
    budget: Arc<Mutex<Budget>>,
    server_pkcs8_parses: AtomicU64,
    server_config_builds: AtomicU64,
    server_cache_hits: AtomicU64,
    kek_unwraps: AtomicU64,
    unwrap_cache_hits: AtomicU64,
    unwrap_cache_evictions: AtomicU64,
}

impl RunPart for Cache {
    fn hand_over(
        &self,
        _: hirsel_rt_kernel::funding::Payer,
    ) -> hirsel_rt_kernel::funding::charge::HandedOver {
        Vec::new()
    }
}

impl Cache {
    fn new(
        settings: Result<hirsel_rt_reactor::TlsSettings, hirsel_rt_reactor::TlsSettingsError>,
    ) -> Self {
        let limit = settings
            .as_ref()
            .map_or(0, |settings| settings.ticket_cache);
        Self {
            settings,
            system: OnceLock::new(),
            entries: Mutex::default(),
            budget: Arc::new(Mutex::new(Budget {
                limit,
                used: 0,
                refused: 0,
            })),
            server_pkcs8_parses: AtomicU64::new(0),
            server_config_builds: AtomicU64::new(0),
            server_cache_hits: AtomicU64::new(0),
            kek_unwraps: AtomicU64::new(0),
            unwrap_cache_hits: AtomicU64::new(0),
            unwrap_cache_evictions: AtomicU64::new(0),
        }
    }

    #[cfg(feature = "unit-check")]
    pub(crate) fn for_test(settings: hirsel_rt_reactor::TlsSettings) -> Self {
        Self::new(Ok(settings))
    }

    #[expect(clippy::unwrap_used, reason = "a run's TLS part is always this Cache")]
    pub fn run(run: &RunGrants) -> &Self {
        let part: &dyn std::any::Any = &**run
            .tls
            .get_or_init(|| Box::new(Self::new(hirsel_rt_reactor::TlsSettings::configured())));
        part.downcast_ref().unwrap()
    }

    pub(crate) fn settings(&self) -> Result<hirsel_rt_reactor::TlsSettings, Outcome> {
        self.settings.clone().map_err(|error| {
            let detail = match error.setting() {
                hirsel_rt_reactor::TlsSettingFailure::Document => 0,
                hirsel_rt_reactor::TlsSettingFailure::AlpnCount => 1,
                hirsel_rt_reactor::TlsSettingFailure::TicketCache => 2,
                hirsel_rt_reactor::TlsSettingFailure::CommittedCiphertext => 3,
            };
            crate::net::tls_failure(9, detail)
        })
    }

    pub fn existing(run: &RunGrants) -> Option<&Self> {
        let part: &dyn std::any::Any = &**run.tls.get()?;
        part.downcast_ref()
    }

    pub(crate) fn custom_roots(&self, pem: &[u8]) -> Option<(TlsTrust, Arc<RootCertStore>)> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .roots
            .iter()
            .find(|roots| &*roots.pem == pem)
            .map(|roots| (roots.pin, roots.store.clone()))
    }

    pub(crate) fn remember_roots(
        &self,
        pem: &[u8],
        pin: TlsTrust,
        store: &mut Arc<RootCertStore>,
    ) -> bool {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(roots) = entries.roots.iter().find(|roots| &*roots.pem == pem) {
            *store = roots.store.clone();
            return true;
        }
        let bytes = ROOT_ENTRY_BYTES
            .saturating_add(pem.len())
            .saturating_add(root_bytes(store));
        if !self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(bytes)
        {
            return false;
        }
        entries.roots.push(TrustedRoots {
            pem: pem.into(),
            pin,
            store: store.clone(),
        });
        true
    }

    pub(crate) fn client_config(
        &self,
        profile: TlsProfile,
        roots: Arc<RootCertStore>,
        alpn: Vec<Vec<u8>>,
        retain: bool,
    ) -> Result<Arc<ClientConfig>, Outcome> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if retain
            && let Some((_, _, config)) = entries.clients.iter().find(|(policy, store, config)| {
                *policy == profile && Arc::ptr_eq(store, &roots) && config.alpn_protocols == alpn
            })
        {
            return Ok(config.clone());
        }
        let mut config = ClientConfig::builder_with_provider(profile.provider())
            .with_protocol_versions(profile.versions())
            .map_err(protocol_error)?
            .with_root_certificates(roots.clone())
            .with_no_client_auth();
        #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
        if let Some(now) = super::platform::test_trust().and_then(|test| test.now) {
            config.time_provider = Arc::new(super::platform::ProviderClock { now: Some(now) });
        }
        let bytes = CONFIG_BYTES
            + alpn.capacity() * size_of::<Vec<u8>>()
            + alpn.iter().map(Vec::capacity).sum::<usize>();
        let retain = retain
            && self
                .budget
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(bytes);
        config.resumption = if retain && profile.owned().is_none() {
            Resumption::store(Arc::new(Tickets {
                budget: self.budget.clone(),
                retained: Mutex::default(),
            }))
            .tls12_resumption(Tls12Resumption::Disabled)
        } else {
            Resumption::disabled()
        };
        config.alpn_protocols = alpn;
        config.enable_secret_extraction = true;
        let config = Arc::new(config);
        if retain {
            entries.clients.push((profile, roots, config.clone()));
        }
        Ok(config)
    }

    /// `connect_presenting`'s configuration: TLS 1.3 alone, the credential's
    /// resolver, and no ticket offered or stored, so no session stands for
    /// the credential. It is built per handshake and never retained (TLS-1).
    pub(crate) fn presenting_config(
        &self,
        profile: TlsProfile,
        roots: Arc<RootCertStore>,
        alpn: Vec<Vec<u8>>,
        presenting: Arc<super::Presenting>,
    ) -> Result<Arc<ClientConfig>, Outcome> {
        let mut config = ClientConfig::builder_with_provider(profile.provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(protocol_error)?
            .with_root_certificates(roots)
            .with_client_cert_resolver(presenting);
        #[cfg(all(feature = "unit-check", target_vendor = "apple"))]
        if let Some(now) = super::platform::test_trust().and_then(|test| test.now) {
            config.time_provider = Arc::new(super::platform::ProviderClock { now: Some(now) });
        }
        config.resumption = Resumption::disabled();
        config.enable_early_data = false;
        config.alpn_protocols = alpn;
        config.enable_secret_extraction = true;
        Ok(Arc::new(config))
    }

    pub fn refusals(&self) -> u64 {
        self.budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .refused
    }

    pub fn server_stats(&self) -> ServerStats {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cached_identities = entries.servers.values().map(Vec::len).sum();
        let unwrap_cache_entries = entries.unwraps.len();
        ServerStats {
            pkcs8_parses: self.server_pkcs8_parses.load(Ordering::Relaxed),
            config_builds: self.server_config_builds.load(Ordering::Relaxed),
            cache_hits: self.server_cache_hits.load(Ordering::Relaxed),
            kek_unwraps: self.kek_unwraps.load(Ordering::Relaxed),
            unwrap_cache_hits: self.unwrap_cache_hits.load(Ordering::Relaxed),
            unwrap_cache_evictions: self.unwrap_cache_evictions.load(Ordering::Relaxed),
            unwrap_cache_entries,
            cached_identities,
        }
    }

    pub(crate) fn record_kek_unwrap(&self) {
        self.kek_unwraps.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_server_pkcs8_parse(&self) {
        self.server_pkcs8_parses.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_server_config_build(&self) {
        self.server_config_builds.fetch_add(1, Ordering::Relaxed);
    }

    /// Look up a cached `secret.unwrap` result by `(kek_designation, blob_sha256, canonical_uses)`.
    pub(crate) fn lookup_unwrap(
        &self,
        kek_designation: u64,
        blob_sha256: [u8; 32],
        uses: &str,
    ) -> Option<(Arc<SecretBytes>, u64)> {
        let hit = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unwraps
            .get(kek_designation, blob_sha256, uses)?;
        self.unwrap_cache_hits.fetch_add(1, Ordering::Relaxed);
        Some(hit)
    }

    /// Insert an unwrapped secret into the bounded LRU cache. Evicted entries
    /// drop their `Arc<SecretBytes>` (zeroizing once no live holder remains)
    /// and evict any compiled server identity tied to them.
    pub(crate) fn insert_unwrap(
        &self,
        kek_designation: u64,
        blob_sha256: [u8; 32],
        uses: Box<str>,
        bytes: Arc<SecretBytes>,
        identity_id: u64,
    ) -> (Arc<SecretBytes>, u64) {
        let (entry, evicted_nodes, evicted_servers) = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (entry, evicted_nodes) =
                entries
                    .unwraps
                    .insert(kek_designation, blob_sha256, uses, bytes, identity_id);
            let mut evicted_servers = Vec::new();
            for node in &evicted_nodes {
                if let Some(removed) = entries.servers.remove(&node.identity_id) {
                    evicted_servers.push(removed);
                }
            }
            (entry, evicted_nodes, evicted_servers)
        };
        if !evicted_nodes.is_empty() {
            self.unwrap_cache_evictions
                .fetch_add(evicted_nodes.len() as u64, Ordering::Relaxed);
        }
        drop(evicted_servers);
        drop(evicted_nodes);
        entry
    }

    /// Evict host caches when the last holder of a Secret designation drops:
    /// - Always evicts any unwrap-cache entries unwrapped under `designation`
    ///   (when it was a KEK) and their compiled server identities.
    /// - Evicts `identity_id`'s server identity unless it is still backed by a
    ///   live unwrap-cache entry under an active KEK.
    pub(crate) fn on_secret_released(
        &self,
        designation: u64,
        identity_id: u64,
        unwrap_cached: bool,
    ) {
        let (evicted_nodes, mut evicted_servers) = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let evicted_nodes = entries.unwraps.evict_kek(designation);
            let mut evicted_servers = Vec::new();
            for node in &evicted_nodes {
                if let Some(removed) = entries.servers.remove(&node.identity_id) {
                    evicted_servers.push(removed);
                }
            }
            if (!unwrap_cached || !entries.unwraps.has_identity(identity_id))
                && let Some(removed) = entries.servers.remove(&identity_id)
            {
                evicted_servers.push(removed);
            }
            (evicted_nodes, evicted_servers)
        };
        evicted_servers.clear();
        drop(evicted_servers);
        drop(evicted_nodes);
    }

    /// Look up a cached server identity by `(designation, leaf_sha256)` with
    /// exact chain equality. Returns the compiled `CertifiedKey` and, when
    /// `want_config` is true, any cached `ServerConfig` for `alpn`.
    pub(crate) fn lookup_server_identity(
        &self,
        profile: TlsProfile,
        designation: u64,
        leaf_sha256: [u8; 32],
        chain: &[CertificateDer<'static>],
        alpn: &[Vec<u8>],
        want_config: bool,
    ) -> Option<(Arc<CertifiedKey>, Option<Arc<ServerConfig>>)> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries
            .servers
            .get(&designation)?
            .iter()
            .find(|entry| entry.leaf_sha256 == leaf_sha256 && entry.certified.cert == chain)?;
        self.server_cache_hits.fetch_add(1, Ordering::Relaxed);
        let config = want_config
            .then(|| {
                entry
                    .configs
                    .iter()
                    .find(|(policy, protocols, _)| {
                        *policy == profile && protocols.as_slice() == alpn
                    })
                    .map(|(_, _, config)| config.clone())
            })
            .flatten();
        Some((entry.certified.clone(), config))
    }

    /// Intern a freshly compiled `CertifiedKey` under `(designation, leaf_sha256)`.
    /// If a concurrent miss already cached the same identity, returns that canonical `Arc`.
    pub(crate) fn intern_server_cert(
        &self,
        designation: u64,
        leaf_sha256: [u8; 32],
        certified: Arc<CertifiedKey>,
    ) -> Arc<CertifiedKey> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bucket = entries.servers.entry(designation).or_default();
        if let Some(existing) = bucket.iter().find(|entry| {
            entry.leaf_sha256 == leaf_sha256 && entry.certified.cert == certified.cert
        }) {
            return existing.certified.clone();
        }
        bucket.push(ServerIdentity {
            leaf_sha256,
            certified: certified.clone(),
            configs: Vec::new(),
        });
        certified
    }

    /// Cache a plain `ServerConfig` (no client auth) for `certified` + `alpn`.
    pub(crate) fn remember_server_config(
        &self,
        profile: TlsProfile,
        designation: u64,
        leaf_sha256: [u8; 32],
        certified: &Arc<CertifiedKey>,
        alpn: Vec<Vec<u8>>,
        config: Arc<ServerConfig>,
    ) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(bucket) = entries.servers.get_mut(&designation) else {
            return;
        };
        let Some(entry) = bucket.iter_mut().find(|entry| {
            entry.leaf_sha256 == leaf_sha256 && Arc::ptr_eq(&entry.certified, certified)
        }) else {
            return;
        };
        if entry.configs.len() < MAX_SERVER_ALPN_CONFIGS
            && !entry
                .configs
                .iter()
                .any(|(policy, protocols, _)| *policy == profile && *protocols == alpn)
        {
            entry.configs.push((profile, alpn, config));
        }
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if hirsel_rt_reactor::xstats_enabled() {
            let _ = writeln!(
                std::io::stderr().lock(),
                "tls_cache_refused={}",
                self.refusals()
            );
        }
    }
}

fn root_bytes(store: &RootCertStore) -> usize {
    let headers = store.roots.capacity() * size_of::<rustls::pki_types::TrustAnchor<'_>>();
    store.roots.iter().fold(headers, |bytes, root| {
        bytes
            .saturating_add(root.subject.len())
            .saturating_add(root.subject_public_key_info.len())
            .saturating_add(root.name_constraints.as_ref().map_or(0, |der| der.len()))
    })
}

struct Tickets {
    budget: Arc<Mutex<Budget>>,
    retained: Mutex<Vec<(ServerName<'static>, Tls13ClientSessionValue)>>,
}

impl std::fmt::Debug for Tickets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TLS 1.3 ticket store")
    }
}

impl ClientSessionStore for Tickets {
    fn set_kx_hint(&self, _: ServerName<'static>, _: NamedGroup) {}
    fn kx_hint(&self, _: &ServerName<'_>) -> Option<NamedGroup> {
        None
    }

    fn set_tls12_session(&self, _: ServerName<'static>, _: Tls12ClientSessionValue) {}
    fn tls12_session(&self, _: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        None
    }
    fn remove_tls12_session(&self, _: &ServerName<'static>) {}

    fn insert_tls13_ticket(&self, name: ServerName<'static>, value: Tls13ClientSessionValue) {
        let mut retained = self
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self
            .budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(TICKET_BYTES)
        {
            retained.push((name, value));
        }
    }

    fn take_tls13_ticket(&self, name: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        let mut retained = self
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let last = retained.iter().rposition(|(server, _)| server == name)?;
        let (_, ticket) = retained.remove(last);
        retained.shrink_to_fit();
        self.budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .used -= TICKET_BYTES;
        Some(ticket)
    }
}
