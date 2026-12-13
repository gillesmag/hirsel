//! TLS-1 and TLS-3 checks at the consuming provider entry.
use crate::{
    entry::{hirsel_core_capability_handle, hirsel_core_capability_provider},
    host_file,
    net::{self, DENIED, NetworkRequest, Rules, TcpOrigin, TcpRoute, tls_failure},
    provider::*,
};
use hirsel_core_net::{GrantRule, Name, TlsTrust, tls};
use hirsel_rt_kernel::{Context, process::View, provider::*};
pub use hirsel_tls::TlsProfile;
use std::{ptr, sync::Arc};
use tls::negotiation::{Authentication, Negotiation};

pub(crate) fn negotiation(evidence: &hirsel_tls::PeerEvidence) -> Option<Negotiation> {
    use hirsel_tls::PeerAuth;
    let authentication = match evidence.auth {
        PeerAuth::PublicPkix => Authentication::SystemPkix,
        PeerAuth::PrivatePkix => Authentication::PrivatePkix,
        PeerAuth::NoClientCertificate => Authentication::NoClientCertificate,
        PeerAuth::PinnedEd25519(_) | PeerAuth::PresentedEd25519(_) => return None,
    };
    Some(Negotiation {
        profile: evidence.profile as u16,
        version: evidence.version.into(),
        cipher: evidence.cipher.into(),
        group: evidence.group.map_or(0, u16::from),
        authentication: authentication as u8,
        flags: u8::from(evidence.resumed) | u8::from(evidence.early_data) << 1,
    })
}

#[repr(C)]
pub struct TlsRequest {
    pub network: NetworkRequest,
    pub name: View,
    pub trust: u8,
    pub roots: Buffer,
    pub alpn: View,
    /// `connect_presenting`'s chain: entries, each a `u32` little-endian
    /// length and that many DER bytes, as in `TLS_ACCEPT`. Empty for `connect`.
    pub chain: View,
    /// The client key's designation, 0 for `connect`. Its bytes stay in
    /// run-owned memory, which only the OS provider reads.
    pub key: u64,
    pub protocol_out: *mut Buffer,
    pub peer_out: *mut [u8; 32],
    pub binding_out: *mut hirsel_core_net::scram::Binding,
    pub state: *mut std::ffi::c_void,
    pub profile: u16,
    pub receipt: Negotiation,
}

// `HirselCoreTlsRequest` in hirsel_core_rt_host.h asserts the same layout.
const _: () = assert!(size_of::<NetworkRequest>() == 176);
const _: () = assert!(size_of::<hirsel_core_net::scram::Binding>() == 72);
const _: () = assert!(std::mem::offset_of!(TlsRequest, peer_out) == 272);
const _: () = assert!(std::mem::offset_of!(TlsRequest, binding_out) == 280);

pub struct HandshakeState {
    pub profile: TlsProfile,
    pub pin: TlsTrust,
    pub name: Option<Name>,
    pub roots: Option<Arc<rustls::RootCertStore>>,
    pub run: *const host_file::RunGrants,
    pub alpn: Vec<Vec<u8>>,
    pub cacheable: bool,
    pub stream: Option<crate::os_tls::Stream>,
    /// `connect_presenting`'s credential, which the provider takes at issue.
    pub client: Option<Credential>,
    pub consumed: bool,
    pub pending_write: bool,
}

/// A presenting client's chain and resolved key (TLS-1, client certificates).
pub struct Credential {
    pub chain: Vec<rustls::pki_types::CertificateDer<'static>>,
    pub key: crate::secret::Secret,
}

/// # Safety
/// Unless `len` is 0, `data` points to `len` initialized bytes that stay live and unmodified for
/// the returned borrow.
pub unsafe fn bytes(buffer: &Buffer) -> &[u8] {
    if buffer.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(buffer.data, buffer.len) }
    }
}

/// # Safety
/// As for `bytes`.
pub unsafe fn view_bytes(view: &View) -> &[u8] {
    if view.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(view.data, view.len) }
    }
}

const _: () = assert!(std::mem::offset_of!(TlsRequest, profile) == 296);
const _: () = assert!(std::mem::offset_of!(TlsRequest, receipt) == 298);

impl TlsRequest {
    pub fn authentication(&self) -> Authentication {
        if self.trust == 0 {
            Authentication::SystemPkix
        } else {
            Authentication::PrivatePkix
        }
    }

    /// Whether this is `connect_presenting`'s request: its checked chain is
    /// never empty.
    pub fn presents(&self) -> bool {
        self.chain.len != 0
    }

    /// # Safety
    /// `state` points to this request's live `HandshakeState`.
    pub unsafe fn pin(&self) -> TlsTrust {
        unsafe { (*self.state.cast::<HandshakeState>()).pin }
    }

    /// # Safety
    /// `binding_out` points to an initialized, live `Binding`.
    pub unsafe fn binding(&self) -> hirsel_core_net::scram::Binding {
        unsafe { *self.binding_out }
    }

    /// # Safety
    /// `alpn` is a live view, as for `view_bytes`.
    pub unsafe fn offers(&self, protocol: &[u8]) -> bool {
        let mut encoded = unsafe { view_bytes(&self.alpn) };
        while let Some((&len, tail)) = encoded.split_first() {
            let (entry, rest) = tail.split_at(usize::from(len));
            if entry == protocol {
                return true;
            }
            encoded = rest;
        }
        false
    }
}

pub(crate) fn protocols(mut encoded: &[u8], limit: usize) -> Option<Vec<Vec<u8>>> {
    let mut offered = Vec::new();
    while let Some((&len, tail)) = encoded.split_first() {
        if offered.len() == limit {
            return None;
        }
        let (protocol, rest) = tail.split_at_checked(usize::from(len))?;
        offered.push(protocol.to_vec());
        encoded = rest;
    }
    tls::valid_protocols(&offered, limit).then_some(offered)
}

/// The FORM bridges pass a length-prefixed view to provider and tape calls.
/// The consuming entry applies the bound with the rest of its checks.
pub(crate) unsafe fn encode_alpn(alpn: &Buffer, limit: usize) -> Option<Vec<u8>> {
    if alpn.len > limit {
        return None;
    }
    let mut encoded = Vec::new();
    for i in 0..alpn.len {
        // SAFETY: the bridge caller pins the list and its string carriers.
        let entry = unsafe { bytes(&*alpn.data.cast::<Buffer>().add(i)) };
        if !(1..=tls::ALPN_NAME_MAX).contains(&entry.len()) {
            return None;
        }
        encoded.push(entry.len() as u8);
        encoded.extend_from_slice(entry);
    }
    Some(encoded)
}

pub(crate) fn alpn_index(mut encoded: &[u8], chosen: &[u8]) -> Option<usize> {
    let mut index = 0;
    while let Some((&len, tail)) = encoded.split_first() {
        let (entry, rest) = tail.split_at(usize::from(len));
        if entry == chosen {
            return Some(index);
        }
        encoded = rest;
        index += 1;
    }
    None
}

/// `chain` and `secret` are `connect_presenting`'s; an empty chain is
/// `connect`, whose `secret` is ignored.
/// # Safety
/// The Socket is uniquely owned and is consumed on every return. Views and
/// initialized input buffers are pinned through delivery. protocol_out pins
/// 255 writable bytes, and peer_out pins 32 writable bytes.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_tls_connect(
    context: *mut Context,
    n: u64,
    key: u64,
    name: *const View,
    trust: u8,
    roots: *const Buffer,
    alpn: *const View,
    chain: *const View,
    secret: u64,
    protocol_out: *mut Buffer,
    peer_out: *mut [u8; 32],
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        connect(
            context,
            n,
            key,
            *name,
            trust,
            *roots,
            *alpn,
            ((*chain).len != 0).then_some((*chain, secret)),
            protocol_out,
            peer_out,
            until_kind,
            clock,
            deadline_ns,
            site,
            false,
            0,
            &mut 0,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn connect(
    context: *mut Context,
    n: u64,
    key: u64,
    name: View,
    trust: u8,
    roots: Buffer,
    alpn: View,
    present: Option<(View, u64)>,
    protocol_out: *mut Buffer,
    peer_out: *mut [u8; 32],
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
    bad_alpn: bool,
    requested: u16,
    receipt_word: &mut u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let files = host_file::files(context);
        let prepared = {
            prepare(
                context, files, n, key, name, trust, &roots, alpn, present, bad_alpn, site,
            )
        };
        let (address, provider, mut state) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                net::hirsel_core_socket_drop(context, key);
                return error;
            }
        };
        state.profile = if requested == 0 {
            TlsProfile::PublicWeb1
        } else if let Some(profile) = TlsProfile::from_wire(requested) {
            profile
        } else {
            net::hirsel_core_socket_drop(context, key);
            return tls_failure(11, 0);
        };
        // A served socket's handshake is its port's, never a tape's carrier.
        let served = hirsel_rt_kernel::cell::owns(&provider);
        #[cfg(feature = "record")]
        let tape = (*files).net_tape.filter(|_| !served);
        #[cfg(feature = "record")]
        let source = match tape {
            Some(tape) => {
                hirsel_rt_kernel::recording::source(&provider, tape.handle(key)).map(|(p, _)| p)
            }
            None => Some(provider),
        };
        #[cfg(not(feature = "record"))]
        let source = Some(provider);
        if state.roots.is_none()
            && !crate::host::trust::platform_tls()
            && source.as_ref().is_some_and(crate::os::owns)
        {
            if hirsel_rt_kernel::tasks::check_cancel(context, site) != 0 {
                net::hirsel_core_socket_drop(context, key);
                return Outcome::CANCELLED;
            }
            let cache = crate::os_tls::Cache::run(&*state.run);
            // The first System call can read files. Load them on the caller's
            // stack, outside the scheduler's socket callback and registry lock.
            match cache.system.get_or_init(crate::host::trust::system_roots) {
                Ok(roots) => state.roots = Some(roots.clone()),
                Err(code) => {
                    net::hirsel_core_socket_drop(context, key);
                    return crate::os_net::error(*code);
                }
            }
        }
        #[expect(
            clippy::unwrap_used,
            reason = "authorize sets the verified name before issue"
        )]
        let verified = state.name.as_ref().unwrap().clone();
        let canonical = match &verified {
            Name::Dns(name) => name.to_string(),
            Name::Ip(ip) => ip.to_string(),
        };
        let mut binding_out = hirsel_core_net::scram::Binding::default();
        let mut tls = TlsRequest {
            network: NetworkRequest {
                send_tail: ptr::null(),
                address,
                sockets: &raw mut (*files).sockets,
                until: net::deadline(context, until_kind, clock, deadline_ns),
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: 0,
                os: &crate::os_net::TLS_OPERATIONS,
                tls: &raw mut (*files).tls_sessions,
                tls_send_pending: false,
                max_receive: 0,
            },
            name: View {
                data: canonical.as_ptr(),
                len: canonical.len(),
            },
            trust,
            roots,
            alpn,
            chain: present.map_or(
                View {
                    data: ptr::null(),
                    len: 0,
                },
                |(chain, _)| chain,
            ),
            key: present.map_or(0, |(_, secret)| secret),
            protocol_out,
            peer_out,
            binding_out: &raw mut binding_out,
            state: (&raw mut state).cast(),
            profile: requested,
            receipt: Negotiation::default(),
        };
        #[cfg(feature = "record")]
        let handle = tape.map_or(key, |tape| tape.handle(key));
        #[cfg(not(feature = "record"))]
        let handle = key;
        let mut request = Request {
            operation: if requested == 0 {
                TLS_CONNECT
            } else {
                TLS_CONNECT_PROFILED
            },
            mode: 0,
            handle,
            path: (&raw mut tls).cast(),
            path_len: size_of::<TlsRequest>(),
            buffer: net::empty_buffer(),
            site,
        };
        let mut outcome = hirsel_core_host(context, &provider, &mut request);
        drop(state.client.take());
        if requested != 0 && outcome.status == 0 && outcome.error == IoError::OK {
            if tls.receipt.permits(requested, tls.authentication()) {
                *receipt_word = tls.receipt.word();
            } else {
                outcome = tls_failure(11, 0);
            }
        }
        if outcome.status == 0 && outcome.error == IoError::OK {
            #[cfg(feature = "record")]
            if let Some(tape) = tape {
                outcome = tape.carrier(outcome);
            }
            (*files).tcp_routes.remove(&key);
            (*files).tcp_routes.insert(
                outcome.value,
                TcpRoute {
                    provider,
                    origin: TcpOrigin::Connected(address),
                    ceiling: None,
                },
            );
            (*files).tls_writes.insert(
                outcome.value,
                crate::secret::TlsWrite::new(Some(verified), tls.binding()),
            );
        } else if state.consumed && !served {
            (*files).tcp_routes.remove(&key);
        } else {
            net::hirsel_core_socket_drop(context, key);
        }
        outcome
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn prepare(
    context: *mut Context,
    files: *mut host_file::Files,
    n: u64,
    key: u64,
    name: View,
    trust: u8,
    roots: &Buffer,
    alpn: View,
    present: Option<(View, u64)>,
    bad_alpn: bool,
    site: u64,
) -> Result<(net::Address, Provider, HandshakeState), Outcome> {
    unsafe {
        let Some(&TcpRoute {
            provider,
            origin: TcpOrigin::Connected(address),
            ..
        }) = (*files).tcp_routes.get(&key)
        else {
            return Err(DENIED);
        };
        // A served Net's sockets handshake through that Net, and only it:
        // never another provider's, which could not answer for them.
        let net_provider = &*hirsel_core_capability_provider(context, n);
        let grant = hirsel_core_capability_handle(context, n);
        if !crate::port::grant_live(net_provider, grant)
            || !crate::port::socket_live(&provider, key)
        {
            return Err(crate::provider::withdrawn(context, site));
        }
        if (hirsel_rt_kernel::cell::owns(&provider) || hirsel_rt_kernel::cell::owns(net_provider))
            && provider.state != net_provider.state
        {
            return Err(DENIED);
        }
        let name = tls::verification_name(view_bytes(&name)).ok_or_else(|| tls_failure(1, 0))?;
        let run = (*files).registry.run_grants();
        let settings = crate::os_tls::Cache::run(run).settings()?;
        if bad_alpn {
            return Err(tls_failure(2, 0));
        }
        let alpn =
            protocols(view_bytes(&alpn), settings.alpn_count).ok_or_else(|| tls_failure(2, 0))?;
        let pem = if trust == 1 { bytes(roots) } else { &[] };
        let cached = (trust == 1)
            .then(|| crate::os_tls::Cache::existing(run))
            .flatten()
            .and_then(|cache| cache.custom_roots(pem));
        let (pin, mut store, mut cacheable) = match cached {
            Some((pin, store)) => (pin, Some(store), true),
            None => {
                let (pin, store) = tls::trust(trust, pem).ok_or_else(|| tls_failure(3, 0))?;
                (pin, store.map(Arc::new), trust == 0)
            }
        };
        #[cfg(feature = "record")]
        let rules = {
            let grant_provider = &*hirsel_core_capability_provider(context, n);
            if hirsel_rt_kernel::recording::owns(grant_provider) {
                crate::recording::net_rules(grant_provider, grant)
            } else {
                grant
            }
        };
        #[cfg(not(feature = "record"))]
        let rules = grant;
        let rules = Rules::from_handle(rules);
        if !rules.permits(
            |rule| matches!(rule, GrantRule::Tls(rule) if rule.permits(&name, address.port, pin)),
        ) {
            return Err(DENIED);
        }
        let client = match present {
            None => None,
            Some((chain, secret)) => {
                let key = crate::secret::resolve(context, secret);
                if !key.policy.client().iter().any(|p| p.covers(&name)) {
                    return Err(DENIED);
                }
                let entries = crate::tls_server::chain_entries(view_bytes(&chain))
                    .filter(|entries| tls::valid_chain(entries))
                    .ok_or_else(|| tls_failure(7, 0))?;
                Some(Credential {
                    chain: entries.iter().map(|entry| entry.to_vec().into()).collect(),
                    key,
                })
            }
        };
        if !cacheable && let Some(store) = &mut store {
            cacheable = crate::os_tls::Cache::run(run).remember_roots(pem, pin, store);
        }
        Ok((
            address,
            provider,
            HandshakeState {
                profile: TlsProfile::PublicWeb1,
                pin,
                name: Some(name),
                roots: store,
                run,
                alpn,
                cacheable,
                stream: None,
                client,
                consumed: false,
                pending_write: false,
            },
        ))
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConnectOutcome {
    pub outcome: Outcome,
    pub peer: [u64; 4],
}

/// FORM operand bridge. The provider ABI sees only the packed offer, and the
/// native result sees the selected index and four network-order digest words.
/// # Safety
/// The carriers stay pinned through delivery. System trust may pass null for roots.
/// The Socket is consumed on every return.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_connect_v1(
    context: *mut Context,
    n: u64,
    key: u64,
    name: *const Buffer,
    trust: u8,
    roots: *const Buffer,
    alpn: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    requested: u16,
    receipt_word: *mut u64,
    site: u64,
) -> ConnectOutcome {
    unsafe {
        connect_form(
            context,
            n,
            key,
            &*name,
            trust,
            roots,
            &*alpn,
            None,
            [until_kind as u64, clock, deadline_ns, site],
            requested,
            &mut *receipt_word,
        )
    }
}

/// FORM operand bridge for `connect_presenting`: `connect`'s operands with
/// the chain, a `List[Bytes]`, and the key's designation after the roots.
/// # Safety
/// As `hirsel_core_tls_connect_v1`; `chain` is an initialized carrier.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_connect_presenting_v1(
    context: *mut Context,
    n: u64,
    key: u64,
    name: *const Buffer,
    trust: u8,
    roots: *const Buffer,
    chain: *const Buffer,
    secret: u64,
    alpn: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    requested: u16,
    receipt_word: *mut u64,
    site: u64,
) -> ConnectOutcome {
    unsafe {
        connect_form(
            context,
            n,
            key,
            &*name,
            trust,
            roots,
            &*alpn,
            Some((&*chain, secret)),
            [until_kind as u64, clock, deadline_ns, site],
            requested,
            &mut *receipt_word,
        )
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn connect_form(
    context: *mut Context,
    n: u64,
    key: u64,
    name: &Buffer,
    trust: u8,
    roots: *const Buffer,
    alpn: &Buffer,
    present: Option<(&Buffer, u64)>,
    [until_kind, clock, deadline_ns, site]: [u64; 4],
    requested: u16,
    receipt_word: &mut u64,
) -> ConnectOutcome {
    unsafe {
        let name = View {
            data: name.data,
            len: name.len,
        };
        let roots = if trust == 0 {
            net::empty_buffer()
        } else {
            *roots
        };
        let packed = present.map(|(chain, secret)| (crate::tls_server::pack_chain(chain), secret));
        let run = (*host_file::files(context)).registry.run_grants();
        let settings = crate::os_tls::Cache::run(run).settings();
        let encoded = settings
            .ok()
            .and_then(|settings| encode_alpn(alpn, settings.alpn_count));
        let bad_alpn = encoded.is_none();
        let encoded = encoded.as_deref().unwrap_or_default();
        let alpn = View {
            data: encoded.as_ptr(),
            len: encoded.len(),
        };
        let mut protocol = [0u8; tls::ALPN_NAME_MAX];
        let mut protocol_out = Buffer {
            data: protocol.as_mut_ptr(),
            len: 0,
            capacity: protocol.len(),
        };
        let mut digest = [0; 32];
        let mut outcome = connect(
            context,
            n,
            key,
            name,
            trust,
            roots,
            alpn,
            packed.as_ref().map(|(chain, secret)| {
                (
                    View {
                        data: chain.as_ptr(),
                        len: chain.len(),
                    },
                    *secret,
                )
            }),
            &mut protocol_out,
            &mut digest,
            until_kind as u8,
            clock,
            deadline_ns,
            site,
            bad_alpn,
            requested,
            receipt_word,
        );
        let mut peer = [0; 4];
        if outcome.status == 0 && outcome.error == IoError::OK {
            peer = tls::peer_words(digest);
            if protocol_out.len != 0 {
                let chosen = &protocol[..protocol_out.len];
                #[expect(
                    clippy::unwrap_used,
                    reason = "the handshake chooses only an offered protocol"
                )]
                let index = alpn_index(encoded, chosen).unwrap();
                outcome.written = index as u64 + 1;
            }
        }
        ConnectOutcome { outcome, peer }
    }
}
