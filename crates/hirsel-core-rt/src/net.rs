//! Network operand adapters. Authority checks precede issue; buffers stay caller-owned.
mod addr;
pub(crate) use addr::{Denials, authorize, permits_address};
#[cfg(feature = "record")]
pub(crate) use addr::{address_bytes, denial};
pub use addr::{
    hirsel_core_net_class, hirsel_core_net_denials, hirsel_core_net_local_addr,
    hirsel_core_net_narrow, hirsel_core_net_peer_addr,
};

use crate::{
    Context,
    entry::{hirsel_core_capability_handle, hirsel_core_capability_provider},
    provider::*,
};
use hirsel_core_net::{GrantRule, ResolveRule, RuleView, TlsRule, TlsTrust};
use std::ptr;

#[repr(C)]
#[derive(Default)]
pub struct Rules {
    pub data: *const GrantRule,
    pub len: usize,
}
impl Rules {
    /// Native and narrowed grants pin their rule view. All served roots share
    /// immutable rules and carry their port generation in the request handle.
    pub(crate) unsafe fn from_handle<'a>(handle: u64) -> &'a Self {
        let ptr = if handle & crate::provide::PORT_ROOT != 0 {
            crate::provide::served_rules()
        } else {
            handle
        };
        unsafe { &*(ptr as *const Self) }
    }

    /// # Safety
    /// The run pins this grant's immutable rows.
    pub(crate) unsafe fn permits(&self, test: impl FnMut(&GrantRule) -> bool) -> bool {
        unsafe { self.as_slice() }.iter().any(test)
    }

    /// # Safety
    /// The run pins the configured or narrowed immutable rule list.
    pub unsafe fn as_slice(&self) -> &[GrantRule] {
        if self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.data, self.len) }
        }
    }
}
#[derive(Default)]
pub(crate) struct RulesStorage {
    _rows: Option<crate::installed::Installed<Box<[GrantRule]>>>,
    view: Box<Rules>,
}

impl RulesStorage {
    /// # Safety
    /// Each TLS or Resolve row pins its pattern bytes for this call.
    pub(crate) unsafe fn from_views(rows: &[RuleView]) -> Option<Self> {
        let rules = rows
            .iter()
            .filter(|row| !row.is_unix_root())
            .map(|row| {
                // SAFETY: the launcher borrows the pattern bytes through startup.
                unsafe { row.decode() }.filter(|rule| !rule.is_served())
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self::new(rules))
    }

    pub(crate) fn new(storage: impl IntoIterator<Item = GrantRule>) -> Self {
        let rows: Box<[_]> = storage.into_iter().collect();
        let view = Box::new(Rules {
            data: rows.as_ptr(),
            len: rows.len(),
        });
        Self {
            _rows: Some(crate::installed::Installed::new(rows)),
            view,
        }
    }

    pub(crate) fn handle(&self) -> u64 {
        (&*self.view as *const Rules) as u64
    }
}

pub(crate) struct Grant {
    _rules: RulesStorage,
    payer: crate::limit::Payer,
    charge: u64,
}
impl Drop for Grant {
    fn drop(&mut self) {
        self.payer.refund(self.charge);
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Address {
    pub family: u8,
    pub hi: u64,
    pub lo: u64,
    pub port: u16,
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AddressOutcome {
    pub value: u64,
    pub error: IoError,
    pub written: u64,
    pub status: u8,
    pub family: u8,
    pub hi: u64,
    pub lo: u64,
    pub port: u16,
}
impl AddressOutcome {
    pub(crate) fn new(o: Outcome, a: Address) -> Self {
        Self {
            value: o.value,
            error: o.error,
            written: o.written,
            status: o.status,
            family: a.family,
            hi: a.hi,
            lo: a.lo,
            port: a.port,
        }
    }
    pub(crate) fn outcome(self) -> Outcome {
        Outcome {
            value: self.value,
            error: self.error,
            written: self.written,
            status: self.status,
            kind: 0,
        }
    }
}
/// Only a ready TLS session enters the socket registry. Keep ordinary Net
/// callbacks independent of a concrete TLS backend.
/// Where a stream's zero-copy sends go: the socket's io_uring poller and
/// the registration tag its send completions ready.
pub(crate) type ZeroCopy = Option<(std::sync::Arc<hirsel_core_net::Poller>, u64)>;

pub(crate) trait SecureStream: Send {
    fn receive(&mut self, fd: i32, plaintext: &mut [u8]) -> Option<Outcome>;
    /// RECV_READY: Some once the next receive has plaintext, end of stream
    /// or an error to report, None while it would wait.
    fn ready(&mut self, fd: i32) -> Option<Outcome>;
    /// `zc` is the ring and writer tag for zero-copy sends on `fd`, when its
    /// poller sends zero-copy; a stream that can uses it while it has nothing
    /// queued, and keeps its choice until then.
    fn send(&mut self, fd: i32, zc: ZeroCopy, prefix: &[u8], tail: &[u8]) -> Option<Outcome>;
    /// The send waiting on this stream was abandoned: hand back any send
    /// the kernel still holds, keeping its bytes for the next send.
    fn cancel_send(&mut self) {}
    fn shutdown(&mut self, fd: i32);
}

/// Borrowed through delivery. Only the leading send-tail pointer is visible
/// to external providers, and only for SEND_PAIR.
#[repr(C)]
pub(crate) struct NetworkRequest {
    pub send_tail: *const Buffer,
    pub address: Address,
    pub sockets: *mut hirsel_core_net::Sockets,
    pub until: Option<(Provider, u64, u64)>,
    pub backlog: u16,
    pub connecting: Option<u64>,
    pub denial: Option<u8>,
    /// NET-18: a CONNECT only `Public` rules permit; part 2 refuses an own address.
    pub public: bool,
    pub direction: u8,
    pub os: &'static crate::os_net::Operations,
    pub tls: *mut crate::host_file::TlsSessions,
    /// TLS SEND_PAIR already committed its entire input and is draining ciphertext.
    pub tls_send_pending: bool,
    /// RECV_BOUNDED's bound, which a served Net's call reports.
    pub max_receive: u64,
}
/// A CLI run substitutes all Net grants on one tape. A socket carrier
/// keeps the tape's object ordinal and the usual two direction bits.
#[cfg(feature = "record")]
#[derive(Clone, Copy)]
pub(crate) struct SocketTape {
    pub(crate) provider: Provider,
    generation: u64,
}

#[cfg(feature = "record")]
impl SocketTape {
    pub(crate) fn new(provider: Provider, handle: u64) -> Self {
        Self {
            provider,
            generation: handle & !u64::from(u32::MAX),
        }
    }

    pub(crate) fn handle(self, key: u64) -> u64 {
        self.generation | (key >> 2)
    }

    pub(crate) fn carrier(self, mut outcome: Outcome) -> Outcome {
        if outcome.status == 0 && outcome.error == IoError::OK {
            outcome.value = u64::from(outcome.value as u32) << 2;
        }
        outcome
    }

    /// Release a taped Proc pipe or Unix object at its recorded position.
    /// Other socket types keep their existing cleanup path.
    unsafe fn release(self, context: *mut Context, key: u64) -> Option<Outcome> {
        let handle = self.handle(key);
        if !crate::tape::typed_socket(&self.provider, handle) {
            return None;
        }
        // SAFETY: cleanup owns this half/whole object and pins Files through CLOSE.
        unsafe {
            let sockets = &raw mut (*(*context).host_files).sockets;
            let mut request = Request {
                operation: CLOSE,
                mode: SOCKET_CLOSE | (key as u8 & 3),
                handle,
                path: sockets.cast(),
                path_len: 0,
                buffer: empty_buffer(),
                site: 0,
            };
            (*context).cancel_shield += 1;
            let answer = drive(context, &self.provider, &mut request, None);
            (*context).cancel_shield -= 1;
            Some(answer)
        }
    }

    fn source(self, key: u64) -> Option<u64> {
        crate::tape::source(&self.provider, self.handle(key)).map(|(_, handle)| handle | (key & 3))
    }
}

#[cfg(feature = "record")]
pub(crate) const SOCKET_CLOSE: u8 = 0x40;

#[cfg(feature = "record")]
pub(crate) unsafe fn close_socket_source(request: &Request) -> bool {
    // SAFETY: SocketTape::release pins its local source registry.
    unsafe {
        (&mut *request.path.cast_mut().cast::<hirsel_core_net::Sockets>()).release(request.handle)
    }
}

pub(crate) unsafe fn deadline(
    context: *mut Context,
    kind: u8,
    clock: u64,
    at: u64,
) -> Option<(Provider, u64, u64)> {
    (kind != 0).then(|| unsafe {
        (
            *hirsel_core_capability_provider(context, clock),
            hirsel_core_capability_handle(context, clock),
            at,
        )
    })
}
pub(crate) const DENIED: Outcome = Outcome {
    value: 0,
    error: IoError { tag: 1, code: 0 },
    written: 0,
    status: 0,
    kind: 0,
};

pub(crate) fn empty_buffer() -> Buffer {
    Buffer {
        data: ptr::null_mut(),
        len: 0,
        capacity: 0,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum TcpOrigin {
    Connected(Address),
    Accepted,
    Listener,
}

#[derive(Clone, Copy)]
pub(crate) struct TcpRoute {
    pub(crate) provider: Provider,
    pub(crate) origin: TcpOrigin,
}
/// # Safety
/// Live run, typed Net grant, optional Clock designation and source site.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_connect(
    context: *mut Context,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        address_op(
            context,
            CONNECT,
            n,
            family,
            hi,
            lo,
            port,
            until_kind,
            clock,
            deadline_ns,
            0,
            site,
        )
        .outcome()
    }
}
/// # Safety
/// Live run and typed Net grant.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_listen(
    context: *mut Context,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    backlog: u16,
    site: u64,
) -> AddressOutcome {
    unsafe {
        address_op(
            context, LISTEN, n, family, hi, lo, port, 0, 0, 0, backlog, site,
        )
    }
}
#[allow(clippy::too_many_arguments)]
unsafe fn address_op(
    context: *mut Context,
    op: u8,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    backlog: u16,
    site: u64,
) -> AddressOutcome {
    unsafe {
        let address = Address {
            family,
            hi,
            lo,
            port,
        };
        let files = (*context).host_files;
        let mut network = NetworkRequest {
            send_tail: ptr::null(),
            address,
            sockets: &raw mut (*files).sockets,
            until: deadline(context, until_kind, clock, deadline_ns),
            backlog,
            connecting: None,
            denial: None,
            public: false,
            direction: 0,
            os: &crate::os_net::OPERATIONS,
            tls: &raw mut (*files).tls_sessions,
            tls_send_pending: false,
            max_receive: 0,
        };
        let mut request = Request {
            operation: op,
            mode: 0,
            handle: hirsel_core_capability_handle(context, n),
            path: (&mut network as *mut NetworkRequest).cast(),
            path_len: size_of::<NetworkRequest>(),
            buffer: empty_buffer(),
            site,
        };
        let provider = hirsel_core_capability_provider(context, n);
        #[cfg_attr(not(feature = "record"), allow(unused_mut))]
        let mut outcome = hirsel_core_host(context, provider, &mut request);
        // A served Net's keys are its own, never a tape's carriers.
        let served = crate::provide::owns(&*provider);
        #[cfg(feature = "record")]
        if let Some(tape) = (*files).net_tape
            && !served
        {
            outcome = tape.carrier(outcome);
        }
        addr::count_own_address(
            &*files,
            &*provider,
            &network,
            &outcome,
            served,
            request.handle,
        );
        let ok = outcome.status == 0 && outcome.error == IoError::OK;
        if ok && (op == CONNECT || served) {
            // A served Net's listeners route to it too.
            let origin = if op == CONNECT {
                TcpOrigin::Connected(address)
            } else {
                TcpOrigin::Listener
            };
            (*files).tcp_routes.insert(
                outcome.value,
                TcpRoute {
                    provider: *provider,
                    origin,
                },
            );
        }
        AddressOutcome::new(outcome, network.address)
    }
}
/// An owned network operation's state: the request and everything it
/// borrows through delivery (the network request, the paired-send tail and
/// the provider value), initialized in place so its internal pointers hold.
/// The stackful rows keep it on the task's stack; the returnable rows keep it
/// in the task's frame record, where a parked task
/// leaves it when it gives its stack back. Tape keys follow the request's
/// address, which is the same for the operation's whole life in either place.
#[repr(C)]
pub(crate) struct OwnedNet {
    network: NetworkRequest,
    request: Request,
    tail: Buffer,
    provider: Provider,
}
/// Whether an owned operation used the CLI's net tape.
#[derive(Clone, Copy, Default)]
pub(crate) struct Routing {
    #[cfg(feature = "record")]
    taped: bool,
}
impl OwnedNet {
    /// Build the state at `this`. Err is an outcome that ends the operation
    /// before entry (a spent write half).
    /// # Safety
    /// `this` is writable and stays put until delivery; operands as the rows.
    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    unsafe fn init(
        this: *mut Self,
        context: *mut Context,
        op: u8,
        key: u64,
        operand: *const Buffer,
        send_tail: *const Buffer,
        max_receive: u64,
        until_kind: u8,
        clock: u64,
        deadline_ns: u64,
        site: u64,
    ) -> Result<Routing, AddressOutcome> {
        unsafe {
            let files = (*context).host_files;
            let served = served_socket(context, key);
            if served
                .as_ref()
                .is_some_and(|p| !crate::provide::socket_live(p, key))
            {
                return Err(AddressOutcome::new(
                    crate::provide::withdrawn(context, site),
                    Address::default(),
                ));
            }
            if op == SEND_PAIR && write_spent(files, key) {
                return Err(AddressOutcome::new(RESET, Address::default()));
            }
            let tail = &raw mut (*this).tail;
            tail.write(if send_tail.is_null() {
                empty_buffer()
            } else {
                *send_tail
            });
            (&raw mut (*this).network).write(NetworkRequest {
                send_tail: if send_tail.is_null() {
                    ptr::null()
                } else {
                    tail
                },
                address: Address::default(),
                sockets: &raw mut (*files).sockets,
                until: deadline(context, until_kind, clock, deadline_ns),
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: (key & 3) as u8,
                os: &crate::os_net::OPERATIONS,
                tls: &raw mut (*files).tls_sessions,
                tls_send_pending: false,
                max_receive,
            });
            let mut buffer = if operand.is_null() {
                empty_buffer()
            } else {
                *operand
            };
            if op == RECV_READY && served.as_ref().is_some_and(crate::provide::exec_port) {
                // ExecOp has no readiness call: a served pipe is ready at
                // once and its receive waits (NET-1).
                return Err(AddressOutcome::new(Outcome::default(), Address::default()));
            }
            if op == RECV_BOUNDED && !served.as_ref().is_some_and(crate::provide::exec_port) {
                let max = usize::try_from(max_receive).unwrap_or(usize::MAX);
                buffer.capacity = buffer.capacity.min(buffer.len.saturating_add(max));
            }
            #[cfg(feature = "record")]
            let (provider, handle, taped) = match (*files).net_tape.filter(|_| served.is_none()) {
                Some(tape) => (tape.provider, tape.handle(key), true),
                None => (socket_provider(context, key), key, false),
            };
            #[cfg(not(feature = "record"))]
            let (provider, handle) = (socket_provider(context, key), key);
            (&raw mut (*this).provider).write(provider);
            (&raw mut (*this).request).write(Request {
                operation: op,
                mode: 0,
                handle,
                path: (&raw mut (*this).network).cast(),
                path_len: size_of::<NetworkRequest>(),
                buffer,
                site,
            });
            Ok(Routing {
                #[cfg(feature = "record")]
                taped,
            })
        }
    }
    /// The delivered outcome, with the receive length written back to the
    /// language carrier and an accepted socket routed to its issuing provider.
    /// # Safety
    /// `operand` is the carrier the operation was built from, pinned and
    /// writable for a receive.
    #[inline(always)]
    unsafe fn finish(
        this: *mut Self,
        context: *mut Context,
        operand: *mut Buffer,
        _routing: Routing,
        outcome: Outcome,
    ) -> AddressOutcome {
        unsafe {
            let op = (*this).request.operation;
            let files = (*context).host_files;
            #[cfg(feature = "record")]
            let outcome = match (*files).net_tape {
                Some(tape) if op == ACCEPT && _routing.taped => tape.carrier(outcome),
                _ => outcome,
            };
            if op == RECV_BOUNDED {
                (*operand).len = (*this).request.buffer.len;
            }
            if op == ACCEPT && outcome.status == 0 && outcome.error == IoError::OK {
                (*files).tcp_routes.insert(
                    outcome.value,
                    TcpRoute {
                        provider: (*this).provider,
                        origin: TcpOrigin::Accepted,
                    },
                );
            }
            AddressOutcome::new(outcome, (*this).network.address)
        }
    }
}
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn owned_op(
    context: *mut Context,
    op: u8,
    key: u64,
    operand: *mut Buffer,
    send_tail: *const Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> AddressOutcome {
    unsafe {
        let mut state = std::mem::MaybeUninit::<OwnedNet>::uninit();
        let this = state.as_mut_ptr();
        let routing = match OwnedNet::init(
            this,
            context,
            op,
            key,
            operand,
            send_tail,
            max_receive,
            until_kind,
            clock,
            deadline_ns,
            site,
        ) {
            Ok(routing) => routing,
            Err(outcome) => return outcome,
        };
        let outcome = hirsel_core_host(context, &(*this).provider, &raw mut (*this).request);
        OwnedNet::finish(this, context, operand, routing, outcome)
    }
}
/// The returnable form of `owned_op`, for a wait the compiler proved is an
/// owned boundary: every frame up to the task's root is represented in its
/// frame record, and `word` is the calling frame's resume word there. A
/// fresh call (`*word == 0`) issues as `owned_op` does; if the operation
/// parks it sets the word, and the caller returns through its represented
/// frames with the dummy outcome. Called again with the word set, after the
/// scheduler made the task runnable, it continues the same operation:
/// nothing is moved, admitted, polled or debited twice.
/// # Safety
/// As `owned_op`; `word` lives in the current task's frame record, and a
/// resume passes the operands the parked call passed.
#[allow(clippy::too_many_arguments)]
unsafe fn returnable_op(
    context: *mut Context,
    word: *mut u64,
    op: u8,
    key: u64,
    operand: *mut Buffer,
    send_tail: *const Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        let this: *mut OwnedNet = crate::tasks::held_wait();
        let outcome = if *word == 0 {
            if let Err(outcome) = OwnedNet::init(
                this,
                context,
                op,
                key,
                operand,
                send_tail,
                max_receive,
                until_kind,
                clock,
                deadline_ns,
                site,
            ) {
                return outcome.outcome();
            }
            crate::provider::returnable(context, &(*this).provider, &raw mut (*this).request)
        } else {
            crate::tasks::resume_returnable(context)
        };
        match outcome {
            Some(outcome) => {
                *word = 0;
                // Only an accept reads the routing, and it is never returnable.
                OwnedNet::finish(this, context, operand, Routing::default(), outcome).outcome()
            }
            None => {
                *word = 1;
                Outcome::default()
            }
        }
    }
}
/// # Safety
/// As `hirsel_core_host_recv_bounded`; `word` as `returnable_op`.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_bounded_rec(
    context: *mut Context,
    word: *mut u64,
    key: u64,
    operand: *mut Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        returnable_op(
            context,
            word,
            RECV_BOUNDED,
            key,
            operand,
            ptr::null(),
            max_receive,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
/// # Safety
/// As `hirsel_core_host_recv_ready`; `word` as `returnable_op`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_ready_rec(
    context: *mut Context,
    word: *mut u64,
    key: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        returnable_op(
            context,
            word,
            RECV_READY,
            key,
            ptr::null_mut(),
            ptr::null(),
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
/// # Safety
/// As `hirsel_core_host_send_pair`; `word` as `returnable_op`.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_send_pair_rec(
    context: *mut Context,
    word: *mut u64,
    key: u64,
    prefix: *const Buffer,
    tail: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        returnable_op(
            context,
            word,
            SEND_PAIR,
            key,
            prefix.cast_mut(),
            tail,
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
/// # Safety
/// Live listener and optional Clock designation, pinned through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_accept(
    context: *mut Context,
    key: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> AddressOutcome {
    unsafe {
        owned_op(
            context,
            ACCEPT,
            key,
            ptr::null_mut(),
            ptr::null(),
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
    }
}
/// # Safety
/// A live read half and optional Clock designation from this run, with an
/// exclusively borrowed carrier pinned and writable through delivery.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_bounded(
    context: *mut Context,
    key: u64,
    operand: *mut Buffer,
    max_receive: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        owned_op(
            context,
            RECV_BOUNDED,
            key,
            operand,
            ptr::null(),
            max_receive,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
        .outcome()
    }
}
/// # Safety
/// A live read half and optional Clock designation from this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_recv_ready(
    context: *mut Context,
    key: u64,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        owned_op(
            context,
            RECV_READY,
            key,
            ptr::null_mut(),
            ptr::null(),
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
        .outcome()
    }
}
/// # Safety
/// A live write half and optional Clock designation from this run, with
/// both readable byte carriers (and their initialized prefixes) pinned
/// and immutable through delivery.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_send_pair(
    context: *mut Context,
    key: u64,
    prefix: *const Buffer,
    tail: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the caller pins both carriers and the write half until delivery.
    // owned_op writes back the first carrier only for receive.
    unsafe {
        owned_op(
            context,
            SEND_PAIR,
            key,
            prefix.cast_mut(),
            tail,
            0,
            until_kind,
            clock,
            deadline_ns,
            site,
        )
        .outcome()
    }
}
pub(crate) const RESET: Outcome = Outcome {
    error: IoError { tag: 5, code: 0 },
    value: 0,
    written: 0,
    status: 0,
    kind: 0,
};

unsafe fn write_spent(files: *mut crate::host_file::Files, key: u64) -> bool {
    unsafe {
        (*files)
            .tls_writes
            .get(&(key & !3))
            .is_some_and(|write| write.spent)
    }
}

/// Whether `key` is part of a TLS stream.
unsafe fn tls_stream(context: *mut Context, key: u64) -> bool {
    unsafe {
        (*(*context).host_files)
            .tls_writes
            .contains_key(&(key & !3))
    }
}

/// A served Net's socket, half or listener: its port's provider.
pub(crate) unsafe fn served_socket(context: *mut Context, key: u64) -> Option<Provider> {
    unsafe {
        (*(*context).host_files)
            .unix_served
            .get(&(key & !3))
            .copied()
            .or_else(|| {
                (*(*context).host_files)
                    .tcp_routes
                    .get(&(key & !3))
                    .map(|route| route.provider)
            })
            .filter(crate::provide::owns)
    }
}

pub(crate) unsafe fn socket_provider(context: *mut Context, key: u64) -> Provider {
    unsafe {
        (*(*context).host_files)
            .tcp_routes
            .get(&(key & !3))
            .map(|route| route.provider)
            .or_else(|| {
                (*(*context).host_files)
                    .unix_served
                    .get(&(key & !3))
                    .copied()
            })
            .unwrap_or_else(|| *(*(*context).run).provider)
    }
}

/// # Safety
/// The write half is exclusively borrowed. The three language carriers and
/// their initialized prefixes are pinned through delivery.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_send_secret(
    context: *mut Context,
    key: u64,
    wire: *const Buffer,
    secrets: *const Buffer,
    marks: *const Buffer,
    until_kind: u8,
    clock: u64,
    deadline_ns: u64,
    site: u64,
) -> Outcome {
    unsafe {
        crate::process::deny_describe_capability(context);
        let files = (*context).host_files;
        let words = |b: &Buffer| -> &[u64] {
            if b.len == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(b.data.cast::<u64>(), b.len)
            }
        };
        let (handles, mark_words) = (words(&*secrets), words(&*marks));
        if !hirsel_core_net::marks::well_formed(mark_words, (*wire).len, handles.len()) {
            // A fault of the program, as an out-of-bounds index (TLS-5).
            crate::causes::record(
                &mut *context,
                crate::causes::Cause::new(crate::causes::BOUNDS, site),
            );
            return CANCELLED;
        }
        // A served Net's stream was verified by its server, so it never
        // satisfies a granted Secret (TLS-5, NOTES 6).
        let served = served_socket(context, key);
        if served
            .as_ref()
            .is_some_and(|p| !crate::provide::socket_live(p, key))
        {
            return crate::provide::withdrawn(context, site);
        }
        let served = served.is_some();
        let resolved: Vec<_> = handles
            .iter()
            .map(|&handle| crate::secret::resolve(context, handle))
            .collect();
        if served && resolved.iter().any(|secret| secret.origin.opaque()) {
            return DENIED;
        }
        let narrowed = {
            // A server half has no verified name: refused even with no secrets.
            let Some(
                write @ crate::secret::TlsWrite {
                    name: Some(name), ..
                },
            ) = (*files).tls_writes.get(&(key & !3))
            else {
                return DENIED;
            };
            if key & 3 != 2 {
                return DENIED;
            }
            if write.spent {
                return RESET;
            }
            // Every secret is checked before any byte is sent.
            if !resolved.iter().all(|secret| {
                secret
                    .policy
                    .send()
                    .iter()
                    .any(|pattern| pattern.covers(name))
            }) {
                return DENIED;
            }
            // Its server receives each Secret narrowed to the stream's name,
            // never its bytes (`provide.secret`).
            served.then(|| {
                resolved
                    .iter()
                    .map(|secret| crate::secret::Secret {
                        policy: hirsel_core_net::SecretPolicy::exactly(name),
                        ..secret.clone()
                    })
                    .collect()
            })
        };
        // The message lives in run-owned memory, uncharged, and is zeroed after
        // the send. On replay or a served stream there are no bytes to send.
        let parts: Option<Vec<&[u8]>> = resolved
            .iter()
            .map(|secret| secret.bytes.as_deref().map(|bytes| bytes.as_slice()))
            .collect();
        let mut message = zeroize::Zeroizing::new(Vec::new());
        if let (None, Some(parts)) = (&narrowed, &parts) {
            let wire = crate::tls::bytes(&*wire);
            message.reserve_exact(hirsel_core_net::marks::message_len(wire, parts, mark_words));
            hirsel_core_net::marks::compose(wire, parts, mark_words, &mut message);
        }
        // The marks' words, as bytes: the served payload's field 2 and the
        // tape's canonical arguments.
        let marks_bytes = Buffer {
            data: (*marks).data,
            len: mark_words.len() * 8,
            capacity: 0,
        };
        let mut send = crate::secret::SendRequest {
            network: NetworkRequest {
                send_tail: &raw const marks_bytes,
                address: Address::default(),
                sockets: &raw mut (*files).sockets,
                until: deadline(context, until_kind, clock, deadline_ns),
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: 2,
                os: &crate::os_net::OPERATIONS,
                tls: &raw mut (*files).tls_sessions,
                tls_send_pending: false,
                max_receive: 0,
            },
            secret: Buffer {
                data: message.as_mut_ptr(),
                len: message.len(),
                capacity: 0,
            },
            designations: resolved
                .iter()
                .map(|secret| (secret.origin, secret.policy.shared_send()))
                .collect(),
            committed: 0,
            narrowed,
        };
        let request = Request {
            operation: SEND_SECRET,
            mode: 0,
            handle: key,
            path: (&raw mut send).cast(),
            path_len: size_of::<crate::secret::SendRequest>(),
            buffer: *wire,
            site,
        };
        send_sink(context, request)
    }
}

/// SEND_SECRET and SCRAM borrow this extension's shared prefix.
pub(crate) unsafe fn send_sink(context: *mut Context, mut request: Request) -> Outcome {
    unsafe {
        let files = (*context).host_files;
        let key = request.handle;
        let provider = socket_provider(context, key);
        // A served stream's results are the run's own: never taped (CAP-8).
        let served = crate::provide::owns(&provider);
        #[cfg(feature = "record")]
        let provider = if let Some(tape) = (*files).net_tape.filter(|_| !served) {
            request.handle = tape.handle(key);
            tape.provider
        } else {
            provider
        };
        let outcome = hirsel_core_host(context, &provider, &mut request);
        let send = &*request.path.cast::<crate::secret::SendRequest>();
        // A server reports no committed count: any failure after issue may
        // follow a partial forward. A queued call has taken its narrowed Secret.
        if (outcome.status != 0 || outcome.error != IoError::OK)
            && (served && send.narrowed.is_none() || outcome.written != 0 || send.committed != 0)
        {
            spend_write(files, key);
        }
        outcome
    }
}

pub(crate) unsafe fn spend_write(files: *mut crate::host_file::Files, key: u64) {
    unsafe { (*files).tls_writes.get_mut(&(key & !3)).unwrap().spent = true };
}

mod crossing;
pub(crate) use crossing::{CrossedSocket, CrossingSockets, SocketCrossing};

mod parts;
pub use parts::{hirsel_core_net_join, hirsel_core_net_split};

/// # Safety
/// Consumes one live socket, directional half or listener carrier exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_socket_drop(context: *mut Context, key: u64) {
    unsafe {
        if crate::udp_net::is_socket(key) {
            crate::udp_net::drop_socket(context, key);
            return;
        }
        if crate::exec_runtime::is_proc(key) {
            crate::exec_runtime::drop_proc(context, key);
            return;
        }
        let files = (*context).host_files;
        crate::tls_server::decline(context, key);
        let served = served_socket(context, key);
        #[cfg(feature = "record")]
        if let Some(tape) = (*files).net_tape.filter(|_| served.is_none())
            && let Some(answer) = tape.release(context, key)
        {
            if answer.status == 0 && answer.error == IoError::OK {
                let charge = {
                    if answer.value != 0 {
                        (*files).datagrams.remove(&key);
                        (*files).tcp_routes.remove(&(key & !3));
                    }
                    (*files).exec_pipes.remove(&key)
                };
                drop(charge);
            }
            return;
        }
        let charge = { (*files).exec_pipes.remove(&key) };
        drop(charge);
        if let Some(provider) = served {
            // The port queues the Released; its server is readied outside
            // the run's commit section.
            let gone = crate::provide::release_socket(&provider, key);
            if key & 3 == 2 {
                (*files).tls_writes.remove(&(key & !3));
            }
            if gone {
                (*files).datagrams.remove(&key);
                (*files).unix_served.remove(&(key & !3));
                (*files).tcp_routes.remove(&(key & !3));
            }
            return;
        }
        (*files).datagrams.remove(&key);
        if key & 3 == 2 {
            (*files).tls_writes.remove(&(key & !3));
        }
        #[cfg(feature = "record")]
        let source = match (*files).net_tape {
            Some(tape) => tape.source(key),
            None => Some(key),
        };
        #[cfg(not(feature = "record"))]
        let source = Some(key);
        if let Some(source) = source {
            if source & 3 == 2
                && let Some(stream) = (*files).tls_sessions.get_mut(&(source & !3))
            {
                stream.shutdown((*files).sockets.fd(source));
            }
            if (*files).sockets.release(source) {
                (*files).tcp_routes.remove(&(key & !3));
                (*files).tls_sessions.remove(&(source & !3));
            }
        } else {
            (*files).tcp_routes.remove(&(key & !3));
        }
    }
}
/// # Safety
/// Live `net_narrow_begin` builder and pinned pattern and digest carriers.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_tls(
    _context: *mut Context,
    builder: u64,
    patterns: *const Buffer,
    first: u16,
    last: u16,
    trust: u8,
    digest: *const Buffer,
    _site: u64,
) -> Outcome {
    unsafe {
        let trust = match trust {
            0 => TlsTrust::System,
            1 => match crate::tls::bytes(&*digest).try_into() {
                Ok(digest) => TlsTrust::Roots(digest),
                Err(_) => return narrow_add(builder, None),
            },
            _ => return narrow_add(builder, None),
        };
        let Ok(patterns) = std::str::from_utf8(crate::tls::bytes(&*patterns)) else {
            return narrow_add(builder, None);
        };
        narrow_add(
            builder,
            TlsRule::new(patterns, first, last, trust).map(GrantRule::Tls),
        )
    }
}
/// # Safety
/// Live `net_narrow_begin` builder and its pinned pattern carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_resolve(
    _context: *mut Context,
    builder: u64,
    patterns: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: the source pins its String's initialized bytes.
    let patterns = unsafe { crate::tls::bytes(&*patterns) };
    let rule = std::str::from_utf8(patterns)
        .ok()
        .and_then(ResolveRule::new);
    unsafe { narrow_add(builder, rule.map(GrantRule::Resolve)) }
}

/// `net.narrow`'s list in progress (NET-6): the parent Net, the rules read so
/// far, and whether one was invalid. The emitted loop begins, adds each rule and
/// ends with no other operation between, so a builder never outlives its call.
pub(crate) struct Narrowing {
    net: u64,
    rules: Vec<GrantRule>,
    invalid: bool,
}

/// # Safety
/// Live run and typed Net grant.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_begin(
    _context: *mut Context,
    net: u64,
    _site: u64,
) -> Outcome {
    let builder = Box::new(Narrowing {
        net,
        rules: Vec::new(),
        invalid: false,
    });
    Outcome {
        value: Box::into_raw(builder) as u64,
        ..Outcome::default()
    }
}

/// Adds one rule of the list; `None` is a rule that is not valid.
///
/// # Safety
/// `builder` came from `hirsel_core_net_narrow_begin` and has not ended.
pub(crate) unsafe fn narrow_add(builder: u64, rule: Option<GrantRule>) -> Outcome {
    // SAFETY: forwarded caller contract.
    let builder = unsafe { &mut *(builder as *mut Narrowing) };
    match rule {
        Some(rule) => builder.rules.push(rule),
        None => builder.invalid = true,
    }
    Outcome::default()
}

/// # Safety
/// Live run; `builder` came from `hirsel_core_net_narrow_begin` and has not ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow_end(
    context: *mut Context,
    builder: u64,
    site: u64,
) -> Outcome {
    // SAFETY: the emitted loop ends each builder exactly once.
    let builder = unsafe { Box::from_raw(builder as *mut Narrowing) };
    if builder.invalid {
        return DENIED;
    }
    unsafe { narrow(context, builder.net, &builder.rules, site) }
}

pub(crate) use addr::narrow;

pub(crate) fn tls_failure(case: u8, detail: u8) -> Outcome {
    Outcome {
        error: IoError {
            tag: 9,
            code: u32::from(case) | (u32::from(detail) << 8),
        },
        ..Outcome::default()
    }
}
