//! TLS-9 server handshakes at the consuming provider entry: `tls.hello` reads
//! the ClientHello on an accepted socket, and `tls.accept` completes it with a
//! chain and a `tls_serve` key that only the provider reads.
use crate::{
    host_file,
    net::{self, DENIED, NetworkRequest, TcpOrigin, TcpRoute, tls_failure},
    provider::*,
    tls::{bytes, view_bytes},
};
use hirsel_core_net::{Name, SecretUse, tls};
use hirsel_rt_kernel::{Context, process::View, provider::*};
use rustls::pki_types::CertificateDer;
use std::ptr;

/// The runtime's record of a live `Hello`, keyed by its socket's key: the
/// normalised name, the ALPN offers and the provider's paused handshake
/// (none on replay). Boxed, so the views stay put while other records come
/// and go.
pub struct Hello {
    name: [u8; 253],
    /// A capacity-0 carrier viewing `name`, which `server_name` hands out.
    view: Buffer,
    /// The offers in wire form, held for `names`, which view its names in
    /// the client's order; `offers`, which `alpn_offers` hands out, views
    /// `names`.
    _wire: Vec<u8>,
    names: Vec<Buffer>,
    offers: Buffer,
    /// The records the provider read through the ClientHello, which
    /// `accept` replays into the server connection.
    client_hello: Option<Box<[u8]>>,
}

/// The view of a missing record: a `server_name` or `alpn_offers` result is
/// never null.
struct Empty(Buffer);
// SAFETY: the buffer is empty and never written through.
unsafe impl Sync for Empty {}
static EMPTY: Empty = Empty(Buffer {
    data: ptr::NonNull::dangling().as_ptr(),
    len: 0,
    capacity: 0,
});

#[repr(C)]
pub struct HelloRequest {
    pub(crate) network: NetworkRequest,
    /// The normalised server name, capacity 253.
    pub name_out: *mut Buffer,
    pub state: *mut std::ffi::c_void,
}

impl HelloRequest {
    /// A served reply's staged bytes go to the Hello's record, never the
    /// buffer: the name, `name_len` bytes, then the offers in wire form.
    ///
    /// # Safety
    /// The request is pinned and unsettled; `answer` checked `staged`.
    pub unsafe fn deliver(&self, staged: &[u8], name_len: usize) {
        let (name, offers) = staged.split_at(name_len);
        // SAFETY: the caller pins the request, so its outputs live.
        unsafe {
            let out = &mut *self.name_out;
            ptr::copy_nonoverlapping(name.as_ptr(), out.data, name.len());
            out.len = name.len();
            (*self.state.cast::<HelloState>()).offers = offers.to_vec();
        }
    }
}

#[derive(Default)]
pub struct HelloState {
    pub acceptor: Option<rustls::server::Acceptor>,
    /// Every byte read from the socket while the ClientHello was incomplete.
    pub read: Vec<u8>,
    pub client_hello: Option<Box<[u8]>>,
    /// The ALPN offers in wire form, which the provider or the tape writes.
    pub offers: Vec<u8>,
    pub consumed: bool,
}

#[repr(C)]
pub struct TlsAcceptRequest {
    pub(crate) network: NetworkRequest,
    /// Entries, each a `u32` little-endian length and that many DER bytes.
    pub chain: View,
    /// The key's designation. Its bytes stay in run-owned memory.
    pub key: u64,
    /// As in `TLS_CONNECT`: length-prefixed protocols, in preference order.
    pub alpn: View,
    /// The chosen entry's index in `alpn`, `u64::MAX` for none.
    pub protocol_out: *mut u64,
    /// `accept_verified`'s PEM roots; empty for `accept`.
    pub roots: View,
    /// The client's verified name, capacity 253; unwritten for `accept`.
    pub name_out: *mut Buffer,
    /// The SHA-256 of the client's leaf; unwritten for `accept`.
    pub peer_out: *mut [u8; 32],
    pub state: *mut std::ffi::c_void,
    pub profile: u16,
    pub receipt: tls::negotiation::Negotiation,
    /// Canonical expected client name, empty for SingleSan or plain accept.
    pub expected: View,
}

const _: () = assert!(std::mem::offset_of!(TlsAcceptRequest, profile) == 264);
const _: () = assert!(std::mem::offset_of!(TlsAcceptRequest, receipt) == 266);
const _: () = assert!(std::mem::offset_of!(TlsAcceptRequest, expected) == 280);

impl TlsAcceptRequest {
    pub fn authentication(&self) -> tls::negotiation::Authentication {
        use tls::negotiation::Authentication;
        if self.verifies() {
            Authentication::PrivatePkix
        } else {
            Authentication::NoClientCertificate
        }
    }

    /// Whether this is `accept_verified`'s request.
    pub fn verifies(&self) -> bool {
        self.roots.len != 0
    }

    /// A verified client's printed name and leaf digest.
    ///
    /// # Safety
    /// The request is pinned and unsettled, and `verifies`.
    pub(crate) unsafe fn deliver_client(&mut self, client: VerifiedClient) -> bool {
        // SAFETY: the caller pins the request, so its outputs live.
        unsafe {
            let out = &mut *self.name_out;
            let text = client.name.text();
            let name = text.as_bytes();
            if name.len() > out.capacity {
                return false;
            }
            ptr::copy_nonoverlapping(name.as_ptr(), out.data, name.len());
            out.len = name.len();
            *self.peer_out = client.leaf_sha256;
            (*self.state.cast::<AcceptState>()).bound_name = Some(client.name);
            true
        }
    }

    /// Validate delivered evidence against the active issue.
    ///
    /// # Safety
    /// The request is pinned and unsettled, and `verifies`.
    pub unsafe fn client_covers(&self, name: &[u8]) -> bool {
        unsafe { self.checked_name(name) }.is_some()
    }

    unsafe fn checked_name(&self, name: &[u8]) -> Option<Name> {
        unsafe {
            if name.len() > (*self.name_out).capacity {
                return None;
            }
            let check = (*self.state.cast::<AcceptState>()).client.as_ref()?;
            let parsed = check.identity.delivered_name(name)?;
            check.permits(&parsed).then_some(parsed)
        }
    }

    /// Deliver the client claimed by a served provider or tape.
    ///
    /// # Safety
    /// The request is pinned and unsettled, and `verifies`.
    pub unsafe fn deliver_staged_client(&mut self, name: &[u8], leaf_sha256: [u8; 32]) -> bool {
        unsafe {
            let Some(name) = self.checked_name(name) else {
                return false;
            };
            self.deliver_client(VerifiedClient { name, leaf_sha256 })
        }
    }

    /// The SHA-256 of `roots`, which the issue records.
    /// # Safety
    /// `roots` is a live view, as for `view_bytes`.
    pub unsafe fn roots_digest(&self) -> [u8; 32] {
        let digest = crate::os_tls::sha256(unsafe { view_bytes(&self.roots) });
        #[expect(clippy::unwrap_used, reason = "a SHA-256 digest is 32 bytes")]
        let digest = digest.as_ref().try_into().unwrap();
        digest
    }
}

#[derive(Debug)]
pub(crate) struct VerifiedClient {
    pub(crate) name: Name,
    pub(crate) leaf_sha256: [u8; 32],
}

pub struct AcceptState {
    pub profile: hirsel_tls::TlsProfile,
    /// The Hello's ClientHello records, replayed into the connection.
    pub client_hello: Option<Box<[u8]>>,
    /// The key's designation: its bytes (none on replay), origin and policy.
    pub key: crate::secret::Secret,
    /// Full replacement snapshot for this handshake, with Unix millisecond issuance times.
    pub tickets: Vec<(u64, crate::secret::Secret)>,
    /// Unique monotonic id of `key`'s designation for host identity caching.
    pub key_designation: u64,
    /// The run's grants, pinned through delivery, for `os_tls::Cache`.
    pub(crate) run: *const crate::host_file::RunGrants,
    pub chain: Vec<CertificateDer<'static>>,
    pub alpn: Vec<Vec<u8>>,
    pub handshake: Option<crate::os_tls::server::Handshake>,
    /// `accept_verified`'s client check, which the OS provider takes.
    pub(crate) client: Option<crate::os_tls::server::ClientCheck>,
    /// Published once by delivery, then moved into the stream's write record.
    bound_name: Option<Name>,
    pub consumed: bool,
    pub pending_write: bool,
}

impl TlsAcceptRequest {
    /// # Safety
    /// `chain` is a live view, as for `view_bytes`, for the returned borrow.
    #[cfg(feature = "record")]
    pub unsafe fn chain_entries(&self) -> Vec<&[u8]> {
        unsafe { chain_entries(view_bytes(&self.chain)) }.unwrap_or_default()
    }

    /// How many protocols the server's list names.
    /// # Safety
    /// `alpn` is a live view, as for `view_bytes`.
    #[cfg(feature = "record")]
    pub unsafe fn protocol_count(&self) -> u64 {
        let mut encoded = unsafe { view_bytes(&self.alpn) };
        let mut count = 0;
        while let Some((&len, tail)) = encoded.split_first() {
            encoded = tail.get(usize::from(len)..).unwrap_or_default();
            count += 1;
        }
        count
    }

    /// The index of `protocol` in the server's list.
    pub(crate) unsafe fn index_of(&self, protocol: &[u8]) -> Option<u64> {
        crate::tls::alpn_index(unsafe { view_bytes(&self.alpn) }, protocol)
            .map(|index| index as u64)
    }
}

/// The run of `u32` little-endian lengths and DER bytes, in order.
pub(crate) fn chain_entries(mut run: &[u8]) -> Option<Vec<&[u8]>> {
    let mut entries = Vec::new();
    while !run.is_empty() {
        let (len, rest) = run.split_first_chunk::<4>()?;
        let (entry, rest) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
        entries.push(entry);
        run = rest;
    }
    Some(entries)
}

/// The OS descriptor of a socket the run holds through `key`, when the OS
/// provider holds it: none for a replayed or a provider-made socket.
unsafe fn os_fd(context: *mut Context, key: u64) -> Option<i32> {
    unsafe {
        let files = host_file::files(context);
        let provider = (*files).tcp_routes.get(&key)?.provider;
        #[cfg(feature = "record")]
        let (provider, source) = match (*files).net_tape {
            Some(tape) => hirsel_rt_kernel::recording::source(&provider, tape.handle(key))?,
            None => (provider, key),
        };
        #[cfg(not(feature = "record"))]
        let source = key;
        crate::os::owns(&provider).then(|| (*files).sockets.fd(source))
    }
}

/// A dropped `Hello` declines the connection: one nonblocking attempt to
/// send `unrecognized_name`, before the socket's own drop closes it.
pub(crate) unsafe fn decline(context: *mut Context, key: u64) {
    unsafe {
        if (*host_file::files(context))
            .tls_hellos
            .remove(&key)
            .is_some()
            && let Some(fd) = os_fd(context, key)
        {
            crate::os_tls::server::send_alert(fd, &crate::os_tls::server::UNRECOGNIZED_NAME);
        }
    }
}

/// # Safety
/// The Socket is uniquely owned and is consumed on every return.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_tls_hello(
    context: *mut Context,
    key: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let files = host_file::files(context);
        if net::served_socket(context, key).is_some_and(|p| !crate::port::socket_live(&p, key)) {
            net::hirsel_core_socket_drop(context, key);
            return crate::provider::withdrawn(context, site);
        }
        // Only a socket a TCP listener accepted, a host's or a served Net's, or its rejoined halves.
        let Some(&TcpRoute {
            provider,
            origin: TcpOrigin::Accepted(_),
            ..
        }) = (*files).tcp_routes.get(&key)
        else {
            net::hirsel_core_socket_drop(context, key);
            return DENIED;
        };
        // A served socket's handshake is its port's, never a tape's.
        #[cfg(feature = "record")]
        let tape = (*files)
            .net_tape
            .filter(|_| !hirsel_rt_kernel::cell::owns(&provider));
        let mut name = [0u8; 253];
        let mut name_out = Buffer {
            data: name.as_mut_ptr(),
            len: 0,
            capacity: name.len(),
        };
        let mut state = HelloState::default();
        let mut hello = HelloRequest {
            network: request_network(context, files, until_kind, clock, deadline_ns),
            name_out: &raw mut name_out,
            state: (&raw mut state).cast(),
        };
        hello.network.os = &crate::os_net::HELLO_OPERATIONS;
        #[cfg(feature = "record")]
        let handle = tape.map_or(key, |tape| tape.handle(key));
        #[cfg(not(feature = "record"))]
        let handle = key;
        let mut request = Request {
            operation: TLS_HELLO,
            mode: 0,
            handle,
            path: (&raw mut hello).cast(),
            path_len: size_of::<HelloRequest>(),
            buffer: net::empty_buffer(),
            site,
        };
        let mut outcome = hirsel_core_host(context, &provider, &mut request);
        if outcome.status == 0 && outcome.error == IoError::OK {
            let len = name_out.len.min(name.len());
            let wire = std::mem::take(&mut state.offers);
            #[expect(clippy::expect_used, reason = "the provider hands out tiled offers")]
            let names = hirsel_core_net::tls::alpn_offers(&wire)
                .expect("a provider hands out tiled offers")
                .into_iter()
                .map(|name| Buffer {
                    data: name.as_ptr().cast_mut(),
                    len: name.len(),
                    capacity: 0,
                })
                .collect::<Vec<_>>();
            let mut record = Box::new(Hello {
                name,
                view: net::empty_buffer(),
                _wire: wire,
                // A `List` with elements has capacity at least its length.
                offers: Buffer {
                    data: names.as_ptr().cast_mut().cast(),
                    len: names.len(),
                    capacity: names.len(),
                },
                names,
                client_hello: state.client_hello.take(),
            });
            record.view = Buffer {
                data: record.name.as_mut_ptr(),
                len,
                capacity: 0,
            };
            (*files).tls_hellos.insert(key, record);
            outcome.value = key;
        } else if state.consumed {
            (*files).tcp_routes.remove(&key);
        } else {
            net::hirsel_core_socket_drop(context, key);
        }
        outcome
    }
}

unsafe fn request_network(
    context: *mut Context,
    files: *mut host_file::Files,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
) -> NetworkRequest {
    unsafe {
        NetworkRequest {
            send_tail: ptr::null(),
            address: net::Address::default(),
            sockets: &raw mut (*files).sockets,
            until: net::deadline(context, until_kind, clock, deadline_ns),
            backlog: 0,
            connecting: None,
            denial: None,
            public: false,
            direction: 0,
            os: &crate::os_net::HELLO_OPERATIONS,
            tls: &raw mut (*files).tls_sessions,
            tls_send_pending: false,
            max_receive: 0,
        }
    }
}

/// `server_name(h)`: `value` points to a carrier viewing the name in the
/// `Hello`'s record, as `env.name` does.
/// # Safety
/// `hello` is a live `Hello`; the view borrows it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_server_name(
    context: *mut Context,
    hello: u64,
    site: u64,
) -> Outcome {
    if unsafe { net::served_socket(context, hello) }
        .is_some_and(|p| !crate::port::socket_live(&p, hello))
    {
        return unsafe { crate::provider::withdrawn(context, site) };
    }
    let view = unsafe { (*host_file::files(context)).tls_hellos.get(&hello) }
        .map_or(&EMPTY.0, |record| &record.view);
    Outcome {
        value: ptr::from_ref(view) as u64,
        ..Outcome::default()
    }
}

/// `alpn_offers(h)`: `value` points to a `List[Bytes]` carrier viewing the
/// offers in the `Hello`'s record, of capacity its length, each name a
/// capacity-0 view of its bytes.
/// # Safety
/// `hello` is a live `Hello`; the view borrows it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_alpn_offers(
    context: *mut Context,
    hello: u64,
    site: u64,
) -> Outcome {
    if unsafe { net::served_socket(context, hello) }
        .is_some_and(|p| !crate::port::socket_live(&p, hello))
    {
        return unsafe { crate::provider::withdrawn(context, site) };
    }
    let view = unsafe { (*host_file::files(context)).tls_hellos.get(&hello) }
        .map_or(&EMPTY.0, |record| &record.offers);
    Outcome {
        value: ptr::from_ref(view) as u64,
        ..Outcome::default()
    }
}

/// A refusal before issue: one `internal_error` alert, then the close.
unsafe fn refuse(context: *mut Context, key: u64, outcome: Outcome) -> Outcome {
    unsafe {
        if let Some(fd) = os_fd(context, key) {
            crate::os_tls::server::send_alert(fd, &crate::os_tls::server::INTERNAL_ERROR);
        }
        net::hirsel_core_socket_drop(context, key);
        outcome
    }
}

/// # Safety
/// The Hello is uniquely owned and is consumed on every return. Views are
/// pinned through delivery and `protocol_out` is writable.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_tls_accept(
    context: *mut Context,
    n: u64,
    hello: u64,
    chain: *const View,
    secret: u64,
    roots: *const View,
    alpn: *const View,
    protocol_out: *mut u64,
    name_out: *mut Buffer,
    peer_out: *mut [u8; 32],
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        accept(
            context,
            hello,
            *chain,
            secret,
            *alpn,
            protocol_out,
            [until_kind as u64, clock, deadline_ns, site],
            false,
            None,
            Client {
                verify: (*roots).len != 0,
                n,
                roots: *roots,
                identity: (0, &[]),
                name_out,
                peer_out,
            },
            0,
            &mut 0,
        )
    }
}

/// `accept_verified`'s operands beyond `accept`'s: the `Net`, the roots
/// (empty for `accept`) and the outputs of a verified client.
struct Client<'a> {
    verify: bool,
    n: u64,
    roots: View,
    identity: (u8, &'a [u8]),
    name_out: *mut Buffer,
    peer_out: *mut [u8; 32],
}

/// `accept_verified`'s checks before issue, after `accept`'s check 1 and
/// before its checks 2 and 3 (TLS-9). `Ok(None)` for `accept`.
unsafe fn client_check(
    context: *mut Context,
    site: u64,
    provider: &hirsel_rt_kernel::provider::Provider,
    local: u16,
    client: &Client<'_>,
) -> Result<Option<crate::os_tls::server::ClientCheck>, Outcome> {
    unsafe {
        if !client.verify {
            return Ok(None);
        }
        let n = client.n;
        let net_provider = &*crate::entry::hirsel_core_capability_provider(context, n);
        let grant = crate::entry::hirsel_core_capability_handle(context, n);
        if !crate::port::grant_live(net_provider, grant) {
            return Err(crate::provider::withdrawn(context, site));
        }
        if (hirsel_rt_kernel::cell::owns(provider) || hirsel_rt_kernel::cell::owns(net_provider))
            && provider.state != net_provider.state
        {
            return Err(DENIED);
        }
        let Some((pin, Some(store))) = tls::trust(1, view_bytes(&client.roots)) else {
            return Err(tls_failure(3, 0));
        };
        #[cfg(feature = "record")]
        let grant = if hirsel_rt_kernel::recording::owns(net_provider) {
            crate::recording::net_rules(net_provider, grant)
        } else {
            grant
        };
        let rules: Vec<_> = net::Rules::from_handle(grant)
            .as_slice()
            .iter()
            .filter_map(|rule| match rule {
                hirsel_core_net::GrantRule::TlsClient(rule) if rule.holds(local, pin) => {
                    Some(rule.clone())
                }
                _ => None,
            })
            .collect();
        if rules.is_empty() {
            return Err(DENIED);
        }
        let (mode, text) = client.identity;
        let Some(identity) = tls::ClientIdentity::from_operands(mode, text) else {
            return Err(tls_failure(1, 0));
        };
        Ok(Some(crate::os_tls::server::ClientCheck {
            roots: std::sync::Arc::new(store),
            rules,
            port: local,
            pin,
            identity,
        }))
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn accept(
    context: *mut Context,
    key: u64,
    chain: View,
    secret: u64,
    alpn: View,
    protocol_out: *mut u64,
    [until_kind, clock, deadline_ns, site]: [u64; 4],
    bad_alpn: bool,
    tickets: Option<&Buffer>,
    client: Client<'_>,
    requested: u16,
    receipt_word: &mut u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let files = host_file::files(context);
        // The record leaves first, so no path below declines the name.
        let record = (*files).tls_hellos.remove(&key);
        let Some(&TcpRoute {
            provider,
            origin: TcpOrigin::Accepted(local),
            ..
        }) = (*files).tcp_routes.get(&key)
        else {
            net::hirsel_core_socket_drop(context, key);
            return DENIED;
        };
        if !crate::port::socket_live(&provider, key) {
            net::hirsel_core_socket_drop(context, key);
            return crate::provider::withdrawn(context, site);
        }
        let (key_designation, key_secret) = crate::secret::resolve_identity(context, secret);
        if !key_secret.policy.uses().permits(SecretUse::TLS_SERVE) {
            return refuse(context, key, DENIED);
        }
        let check = match client_check(context, site, &provider, local, &client) {
            Ok(check) => check,
            Err(outcome) if outcome.status != 0 => {
                net::hirsel_core_socket_drop(context, key);
                return outcome;
            }
            Err(outcome) => return refuse(context, key, outcome),
        };
        let mut ticket_keys = Vec::new();
        if let Some(rows) = tickets {
            // TicketKey's FORM fields are a Secret designation and a u64, in order.
            for index in 0..rows.len {
                let [handle, issued_at] = *rows.data.cast::<[u64; 2]>().add(index);
                let key_secret = crate::secret::resolve(context, handle);
                if !crate::secret::ticket::authorized(&key_secret) {
                    return refuse(context, key, DENIED);
                }
                ticket_keys.push((issued_at, key_secret));
            }
        }
        let entries = chain_entries(view_bytes(&chain)).unwrap_or_default();
        if !tls::valid_chain(&entries) {
            return refuse(context, key, tls_failure(7, 0));
        }
        let run = (*files).registry.run_grants();
        let settings = match crate::os_tls::Cache::run(run).settings() {
            Ok(settings) => settings,
            Err(error) => {
                net::hirsel_core_socket_drop(context, key);
                return error;
            }
        };
        let Some(protocols) = (!bad_alpn)
            .then(|| crate::tls::protocols(view_bytes(&alpn), settings.alpn_count))
            .flatten()
        else {
            return refuse(context, key, tls_failure(2, 0));
        };
        #[cfg(feature = "record")]
        let tape = (*files)
            .net_tape
            .filter(|_| !hirsel_rt_kernel::cell::owns(&provider));
        let profile = if requested == 0 {
            hirsel_tls::TlsProfile::PublicWeb1
        } else if let Some(profile) = hirsel_tls::TlsProfile::from_wire(requested) {
            profile
        } else {
            return refuse(context, key, tls_failure(11, 0));
        };
        let expected = check
            .as_ref()
            .map(|check| check.identity.expected_text())
            .unwrap_or_default();
        let mut state = AcceptState {
            profile,
            client_hello: record.and_then(|record| record.client_hello),
            key: key_secret,
            tickets: ticket_keys,
            key_designation,
            run,
            chain: entries
                .iter()
                .map(|entry| CertificateDer::from(entry.to_vec()))
                .collect(),
            alpn: protocols,
            handshake: None,
            bound_name: None,
            client: check,
            consumed: false,
            pending_write: false,
        };
        *protocol_out = u64::MAX;
        let mut request_body = TlsAcceptRequest {
            profile: requested,
            receipt: Default::default(),
            network: request_network(context, files, until_kind as u8, clock, deadline_ns),
            chain,
            key: secret,
            alpn,
            protocol_out,
            roots: client.roots,
            expected: View {
                data: expected.as_ptr(),
                len: expected.len(),
            },
            name_out: client.name_out,
            peer_out: client.peer_out,
            state: (&raw mut state).cast(),
        };
        request_body.network.os = &crate::os_net::ACCEPT_OPERATIONS;
        #[cfg(feature = "record")]
        let handle = tape.map_or(key, |tape| tape.handle(key));
        #[cfg(not(feature = "record"))]
        let handle = key;
        let mut request = Request {
            operation: if requested == 0 {
                TLS_ACCEPT
            } else {
                TLS_ACCEPT_PROFILED
            },
            mode: 0,
            handle,
            path: (&raw mut request_body).cast(),
            path_len: size_of::<TlsAcceptRequest>(),
            buffer: net::empty_buffer(),
            site,
        };
        let mut outcome = hirsel_core_host(context, &provider, &mut request);
        drop(state.handshake.take());
        drop(state.key.bytes.take());
        if requested != 0 && outcome.status == 0 && outcome.error == IoError::OK {
            if request_body
                .receipt
                .permits(requested, request_body.authentication())
            {
                *receipt_word = request_body.receipt.word();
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
                    origin: TcpOrigin::Accepted(local),
                    ceiling: None,
                },
            );
            // An accepted stream has no channel binding (TLS-9).
            (*files).tls_writes.insert(
                outcome.value,
                crate::secret::TlsWrite::new(state.bound_name.take(), Default::default()),
            );
        } else if state.consumed {
            (*files).tcp_routes.remove(&key);
        } else {
            net::hirsel_core_socket_drop(context, key);
        }
        outcome
    }
}

/// FORM operand bridge: `chain` is a `List[Bytes]` and `alpn` a
/// `List[String]`. On success `written` is the chosen index plus one, or 0.
/// # Safety
/// The inputs are initialized FORM carriers pinned through delivery.
/// The Hello is consumed on every return.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_accept_v1(
    context: *mut Context,
    hello: u64,
    chain: *const Buffer,
    secret: u64,
    alpn: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    requested: u16,
    receipt_word: *mut u64,
    site: u64,
) -> Outcome {
    unsafe {
        accept_form(
            context,
            hello,
            chain,
            secret,
            alpn,
            [until_kind as u64, clock, deadline_ns, site],
            None,
            None,
            requested,
            &mut *receipt_word,
        )
        .outcome
    }
}

/// # Safety
/// All FORM carriers are pinned through delivery. The call consumes the Hello.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_accept_with_tickets(
    context: *mut Context,
    hello: u64,
    chain: *const Buffer,
    secret: u64,
    alpn: *const Buffer,
    keys: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        accept_form(
            context,
            hello,
            chain,
            secret,
            alpn,
            [until_kind as u64, clock, deadline_ns, site],
            Some(&*keys),
            None,
            0,
            &mut 0,
        )
        .outcome
    }
}

/// FORM operand bridge for `accept_verified`: `accept`'s operands with the
/// `Net` first and the PEM roots and identity selector after the key. The result is
/// `tls.connect`'s: `written` as `accept`'s, and the client leaf's digest.
/// # Safety
/// As `hirsel_core_tls_accept_v1`; `roots` and `identity_text` are initialized carriers.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_accept_verified_v2(
    context: *mut Context,
    n: u64,
    hello: u64,
    chain: *const Buffer,
    secret: u64,
    roots: *const Buffer,
    identity_mode: u8,
    identity_text: *const Buffer,
    alpn: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    requested: u16,
    receipt_word: *mut u64,
    site: u64,
) -> crate::tls::ConnectOutcome {
    unsafe {
        accept_form(
            context,
            hello,
            chain,
            secret,
            alpn,
            [until_kind as u64, clock, deadline_ns, site],
            None,
            Some((n, &*roots, identity_mode, bytes(&*identity_text))),
            requested,
            &mut *receipt_word,
        )
    }
}

/// A `List[Bytes]` chain as a run of entries. An entry over u32 cannot be
/// in a valid chain; the check before issue refuses the run it packs to.
/// # Safety
/// `chain` is an initialized FORM carrier pinned through the call.
pub(crate) unsafe fn pack_chain(chain: &Buffer) -> Vec<u8> {
    let mut packed = Vec::new();
    for i in 0..chain.len {
        // SAFETY: the caller pins the list and its entries.
        let der = unsafe { bytes(&*chain.data.cast::<Buffer>().add(i)) };
        let Ok(len) = u32::try_from(der.len()) else {
            return vec![0; 4];
        };
        packed.extend_from_slice(&len.to_le_bytes());
        packed.extend_from_slice(der);
    }
    packed
}

unsafe fn accept_form(
    context: *mut Context,
    hello: u64,
    chain: *const Buffer,
    secret: u64,
    alpn: *const Buffer,
    until: [u64; 4],
    tickets: Option<&Buffer>,
    verified: Option<(u64, &Buffer, u8, &[u8])>,
    requested: u16,
    receipt_word: &mut u64,
) -> crate::tls::ConnectOutcome {
    unsafe {
        let packed = pack_chain(&*chain);
        let run = (*host_file::files(context)).registry.run_grants();
        let settings = crate::os_tls::Cache::run(run).settings();
        let encoded = settings
            .ok()
            .and_then(|settings| crate::tls::encode_alpn(&*alpn, settings.alpn_count));
        let bad_alpn = encoded.is_none();
        let encoded = encoded.as_deref().unwrap_or_default();
        let mut chosen = u64::MAX;
        let mut name = [0u8; 253];
        let mut name_out = Buffer {
            data: name.as_mut_ptr(),
            len: 0,
            capacity: name.len(),
        };
        let mut digest = [0u8; 32];
        let roots = verified.map_or(&[][..], |(_, roots, ..)| bytes(roots));
        let mut outcome = accept(
            context,
            hello,
            View {
                data: packed.as_ptr(),
                len: packed.len(),
            },
            secret,
            View {
                data: encoded.as_ptr(),
                len: encoded.len(),
            },
            &mut chosen,
            until,
            bad_alpn,
            tickets,
            Client {
                verify: verified.is_some(),
                n: verified.map_or(0, |(n, ..)| n),
                identity: verified.map_or((0, &[]), |(_, _, mode, text)| (mode, text)),
                roots: View {
                    data: roots.as_ptr(),
                    len: roots.len(),
                },
                name_out: &mut name_out,
                peer_out: &mut digest,
            },
            requested,
            receipt_word,
        );
        let mut peer = [0; 4];
        if outcome.status == 0 && outcome.error == IoError::OK {
            outcome.written = chosen.wrapping_add(1);
            peer = tls::peer_words(digest);
        }
        crate::tls::ConnectOutcome { outcome, peer }
    }
}

/// `verified_name(w)`: `value` points to a carrier viewing the stream's
/// verified name in its write half's record, empty for none (TLS-9).
/// # Safety
/// `write` is a live half; the view borrows it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_tls_verified_name(
    context: *mut Context,
    write: u64,
    site: u64,
) -> Outcome {
    if unsafe { net::served_socket(context, write) }
        .is_some_and(|p| !crate::port::socket_live(&p, write))
    {
        return unsafe { crate::provider::withdrawn(context, site) };
    }
    let view = unsafe { (*host_file::files(context)).tls_writes.get(&(write & !3)) }
        .map_or(&EMPTY.0, |record| record.printed());
    Outcome {
        value: ptr::from_ref(view) as u64,
        ..Outcome::default()
    }
}
