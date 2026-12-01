use super::protocol_error;
use crate::host_file::{RunGrants, RunPart};
use hirsel_core_net::TlsTrust;
use hirsel_rt_kernel::provider::Outcome;
use rustls::{
    ClientConfig, NamedGroup, RootCertStore,
    client::{
        ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls12Resumption,
        Tls13ClientSessionValue,
    },
    pki_types::ServerName,
};
use std::{
    io::Write,
    sync::{Arc, Mutex, OnceLock},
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

#[derive(Default)]
struct Entries {
    roots: Vec<TrustedRoots>,
    clients: Vec<(Arc<RootCertStore>, Arc<ClientConfig>)>,
}

pub struct Cache {
    settings: Result<hirsel_core_net::tls::Settings, hirsel_core_net::tls::ConfiguredError>,
    pub(crate) system: OnceLock<Result<Arc<RootCertStore>, i32>>,
    entries: Mutex<Entries>,
    budget: Arc<Mutex<Budget>>,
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
        settings: Result<hirsel_core_net::tls::Settings, hirsel_core_net::tls::ConfiguredError>,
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
        }
    }

    #[cfg(feature = "unit-check")]
    pub(crate) fn for_test(settings: hirsel_core_net::tls::Settings) -> Self {
        Self::new(Ok(settings))
    }

    pub(crate) fn run(run: &RunGrants) -> &Self {
        let part: &dyn std::any::Any = &**run
            .tls
            .get_or_init(|| Box::new(Self::new(hirsel_core_net::tls::Settings::configured())));
        part.downcast_ref().unwrap()
    }

    pub(crate) fn settings(&self) -> Result<hirsel_core_net::tls::Settings, Outcome> {
        self.settings.clone().map_err(|error| {
            let detail = match error.setting() {
                hirsel_core_net::tls::SettingFailure::Document => 0,
                hirsel_core_net::tls::SettingFailure::AlpnCount => 1,
                hirsel_core_net::tls::SettingFailure::TicketCache => 2,
                hirsel_core_net::tls::SettingFailure::CommittedCiphertext => 3,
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
            .unwrap()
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
        let mut entries = self.entries.lock().unwrap();
        if let Some(roots) = entries.roots.iter().find(|roots| &*roots.pem == pem) {
            *store = roots.store.clone();
            return true;
        }
        let bytes = ROOT_ENTRY_BYTES
            .saturating_add(pem.len())
            .saturating_add(root_bytes(store));
        if !self.budget.lock().unwrap().insert(bytes) {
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
        roots: Arc<RootCertStore>,
        alpn: Vec<Vec<u8>>,
        retain: bool,
    ) -> Result<Arc<ClientConfig>, Outcome> {
        let mut entries = self.entries.lock().unwrap();
        if retain
            && let Some((_, config)) = entries
                .clients
                .iter()
                .find(|(store, config)| Arc::ptr_eq(store, &roots) && config.alpn_protocols == alpn)
        {
            return Ok(config.clone());
        }
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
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
        let retain = retain && self.budget.lock().unwrap().insert(bytes);
        config.resumption = if retain {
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
            entries.clients.push((roots, config.clone()));
        }
        Ok(config)
    }

    /// `connect_presenting`'s configuration: TLS 1.3 alone, the credential's
    /// resolver, and no ticket offered or stored, so no session stands for
    /// the credential. It is built per handshake and never retained (TLS-1).
    pub(crate) fn presenting_config(
        &self,
        roots: Arc<RootCertStore>,
        alpn: Vec<Vec<u8>>,
        presenting: Arc<super::Presenting>,
    ) -> Result<Arc<ClientConfig>, Outcome> {
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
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
        self.budget.lock().unwrap().refused
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if hirsel_core_net::xstats_enabled() {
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
        let mut retained = self.retained.lock().unwrap();
        if self.budget.lock().unwrap().insert(TICKET_BYTES) {
            retained.push((name, value));
        }
    }

    fn take_tls13_ticket(&self, name: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        let mut retained = self.retained.lock().unwrap();
        let last = retained.iter().rposition(|(server, _)| server == name)?;
        let (_, ticket) = retained.remove(last);
        retained.shrink_to_fit();
        self.budget.lock().unwrap().used -= TICKET_BYTES;
        Some(ticket)
    }
}
