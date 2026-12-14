//! Native UDP carriers and provider requests.

use crate::host_file;
pub mod abi;
pub mod native;
#[cfg(feature = "record")]
pub mod record;
pub mod served;
#[cfg(feature = "sim-world")]
mod sim_world;
mod stamps;
#[cfg(all(feature = "sim-world", feature = "unit-check"))]
pub use sim_world::insert_sim_world_udp_for_test;

use crate::{
    entry::{hirsel_core_capability_handle, hirsel_core_capability_provider},
    host_file::{Files, RunGrants, RunPart},
    net::{Address, AddressOutcome, DENIED, Rules},
    os_net::{EXHAUSTED, error, signal},
    provider::*,
};
use hirsel_core_net::udp::{self, Options, Steer, TxPacket, UdpRules};
use hirsel_rt_kernel::funding::charge::{Charge, ChargeCell, HandedCharge, HandedOver};
use hirsel_rt_kernel::provider::deadline::{DeadlineSite, Due};
use hirsel_rt_kernel::{Context, funding::Payer, provider::*};
use hirsel_rt_reactor::{
    UdpMember,
    udp::{ReceivePool, Socket, Window},
};
use native::{KernelCharge, Received};
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    num::{NonZeroU16, NonZeroU64},
    ptr,
    sync::{Arc, Mutex, PoisonError, Weak},
};

use hirsel_rt_kernel::tasks::host_input::UdpHandles;
const OVERSIZE: u8 = 12;

pub use served::valid_creation;
pub(crate) fn is_socket(key: u64) -> bool {
    UdpHandles::is_socket(key)
}

pub use native::adopt_udp;

#[derive(Default)]
pub(crate) struct SocketLedger {
    handles: UdpHandles,
    charges: Mutex<BTreeMap<u64, Weak<ChargeCell>>>,
}

/// Run-local UDP handles, grants and waiter ownership.
#[derive(Default)]
pub(crate) struct RunState {
    rules: Mutex<BTreeMap<u64, Arc<UdpRules>>>,
    pub(crate) ledger: Arc<SocketLedger>,
    pub(crate) waiters: Arc<Waiters>,
}

impl RunPart for RunState {
    fn hand_over(&self, payer: Payer) -> HandedOver {
        let (handed, refunds) = self.ledger.hand_over(payer);
        drop(refunds);
        handed
    }
}

pub(crate) fn run_state(grants: &RunGrants) -> &RunState {
    host_file::run_part(&grants.udp)
}

impl SocketLedger {
    fn hand_over(&self, payer: Payer) -> (HandedOver, Vec<Charge>) {
        let charges = self.charges.lock().unwrap_or_else(PoisonError::into_inner);
        let mut handed = Vec::new();
        let mut refunds = Vec::new();
        for weak in charges.values() {
            if let Some(cell) = weak.upgrade()
                && let Some(charge) = cell.take_charge(payer)
            {
                handed.push(HandedCharge::new(&cell, charge.bytes()));
                refunds.push(charge);
            }
        }
        (handed, refunds)
    }
}

pub struct SocketCharge {
    ledger: Arc<SocketLedger>,
    key: u64,
    _cell: Arc<ChargeCell>,
}

impl SocketCharge {
    #[cfg(feature = "record")]
    pub fn record_retirement(&self, retirement: hirsel_rt_kernel::recording::Retirement) {
        self._cell.record_retirement(retirement);
    }

    #[cfg(feature = "record")]
    pub fn refund_replayed(&self, payer: Payer) -> bool {
        self._cell.refund_replayed(payer)
    }

    fn new(ledger: Arc<SocketLedger>, key: u64, charge: Charge) -> Self {
        let cell = ChargeCell::new(charge);
        ledger
            .charges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key, Arc::downgrade(&cell));
        Self {
            ledger,
            key,
            _cell: cell,
        }
    }
}

impl Drop for SocketCharge {
    fn drop(&mut self) {
        #[cfg(feature = "record")]
        self._cell.retire();
        self.ledger
            .charges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

struct Standalone {
    socket: Socket,
    pool: ReceivePool,
    readiness: u64,
    _kernel: KernelCharge<'static>,
    _charge: SocketCharge,
}

enum Carrier {
    Standalone(Standalone),
    Member(UdpMember),
    Served(served::Socket),
    #[cfg(feature = "sim-world")]
    SimWorld(crate::sim_world::SimUdpHandle),
    #[cfg(feature = "record")]
    Replayed {
        _pool: Arc<SocketCharge>,
        _intake: Option<Arc<SocketCharge>>,
    },
}

pub(crate) struct Resource {
    carrier: Carrier,
    provider: Provider,
    rules: Arc<UdpRules>,
    options: Options,
    v6: bool,
    bound: bool,
    receiving: bool,
    #[cfg(feature = "record")]
    tape_id: Option<u64>,
}

impl Resource {
    fn socket(&self) -> &Socket {
        match &self.carrier {
            Carrier::Standalone(socket) => &socket.socket,
            Carrier::Member(member) => member.socket(),
            #[expect(clippy::unreachable, reason = "served sockets have no kernel socket")]
            Carrier::Served(_) => unreachable!("served operations do not use kernel sockets"),
            #[cfg(feature = "sim-world")]
            #[expect(
                clippy::unreachable,
                reason = "sim-world sockets have no kernel socket"
            )]
            Carrier::SimWorld(_) => unreachable!("sim-world operations do not use kernel sockets"),
            #[cfg(feature = "record")]
            #[expect(clippy::unreachable, reason = "replayed sockets have no kernel socket")]
            Carrier::Replayed { .. } => {
                unreachable!("replayed operations do not use kernel sockets")
            }
        }
    }

    fn cancel_waiter(&mut self, sending: bool, token: u64, waiters: &Waiters) {
        if let Carrier::Member(member) = &mut self.carrier {
            if sending {
                member.cancel_writer();
            } else {
                member.reader().cancel_waiter();
            }
            drop(waiters.take(token));
        }
    }

    fn send(
        &self,
        bytes: &[u8],
        window: &[TxPacket],
        waiters: &Waiters,
        token: u64,
    ) -> io::Result<Window> {
        let result = self.socket().send_window(bytes, window);
        let Carrier::Member(member) = &self.carrier else {
            return result;
        };
        let blocked = |error: &io::Error| error.kind() == io::ErrorKind::WouldBlock;
        if result.as_ref().is_err_and(blocked) {
            waiters.publish(token);
            #[expect(clippy::unwrap_used, reason = "waiter tokens are nonzero")]
            member.publish_writer(NonZeroU64::new(token).unwrap());
            let retry = self.socket().send_window(bytes, window);
            if !retry.as_ref().is_err_and(blocked) {
                member.cancel_writer();
                drop(waiters.take(token));
            }
            retry
        } else {
            result
        }
    }
}

pub(crate) unsafe fn drop_socket(context: *mut Context, key: u64) {
    // SAFETY: the destructor owns this key and its context.
    let files = unsafe { host_file::files(context) };
    #[cfg(feature = "record")]
    {
        #[expect(clippy::unwrap_used, reason = "a destructor's key is live")]
        let resource = unsafe { (*files).udp_sockets.get(&key) }.unwrap();
        if let Some(tape_id) = resource.tape_id {
            unsafe { record::close(context, files, key, resource.provider, tape_id) };
            return;
        }
    }
    unsafe { drop_native(files, key) };
}

unsafe fn drop_native(files: *mut Files, key: u64) {
    // SAFETY: transfer or drop exclusively owns this resource and unit registry.
    #[expect(clippy::unwrap_used, reason = "a destructor's key is live")]
    let resource = unsafe { (*files).udp_sockets.remove(&key) }.unwrap();
    if let Carrier::Standalone(socket) = &resource.carrier {
        // SAFETY: the resource's ordinary readiness registration lives in this registry.
        unsafe { (*files).sockets.release(socket.readiness) };
    }
    drop(resource);
}

pub(crate) struct Transfer {
    key: u64,
    watch: Option<hirsel_rt_reactor::SocketTransfer>,
    resource: Resource,
}

// SAFETY: the transferred carrier has no waiter or concurrent access.
unsafe impl Send for Transfer {}

impl Transfer {
    pub(crate) fn detach(files: &mut Files, key: u64) -> Self {
        #[expect(clippy::unwrap_used, reason = "a transfer detaches a live socket")]
        let resource = files.udp_sockets.remove(&key).unwrap();
        #[cfg(feature = "sim-world")]
        if let Carrier::SimWorld(ref handle) = resource.carrier {
            hirsel_rt_kernel::sim_hooks::udp_detach(handle.id);
        }
        let watch = if let Carrier::Standalone(socket) = &resource.carrier {
            Some(
                files
                    .sockets
                    .detach(socket.readiness)
                    .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll")),
            )
        } else {
            None
        };
        Self {
            key,
            resource,
            watch,
        }
    }

    pub(crate) fn attach(mut self, files: &mut Files) -> u64 {
        #[cfg(feature = "sim-world")]
        if let Carrier::SimWorld(ref handle) = self.resource.carrier {
            hirsel_rt_kernel::sim_hooks::udp_attach(handle.id);
        }
        if let Carrier::Standalone(socket) = &mut self.resource.carrier {
            #[expect(clippy::unwrap_used, reason = "detach kept a standalone's watch")]
            let watch = self.watch.take().unwrap();
            socket.readiness = files
                .sockets
                .attach(watch)
                .unwrap_or_else(|_| hirsel_rt_kernel::run_stop::stop_static(b"HostPoll"));
        }
        files.udp_sockets.insert(self.key, self.resource);
        self.key
    }
}

use stamps::{CoreAddr, PacketCarrier, TxCarrier};

pub struct Operations {
    pub(crate) step: unsafe fn(*mut Request, u64) -> Step,
    pub(crate) abort: unsafe fn(*mut Request, u64, u8) -> Outcome,
}

pub(crate) static OPERATIONS: Operations = Operations { step, abort };

struct Call {
    operations: &'static Operations,
    files: *mut Files,
    provider: Provider,
    until: Option<(Provider, u64, u64)>,
    endpoint: Address,
    options: Options,
    group: Option<(NonZeroU16, Steer)>,
    rules: Arc<UdpRules>,
    key: u64,
    charge: Option<Charge>,
    bytes: *mut Buffer,
    packets: *mut Buffer,
    progress: usize,
    receive_deferred: bool,
    served: served::Delivery,
    #[cfg(feature = "record")]
    tape_start: (usize, usize),
}

#[derive(Default)]
pub(crate) struct Waiters(Mutex<BTreeMap<u64, hirsel_rt_kernel::tasks::Outside>>);

impl Waiters {
    fn publish(&self, token: u64) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(token)
            .or_insert_with(hirsel_rt_kernel::tasks::Outside::begin);
    }

    fn take(&self, token: u64) -> Option<hirsel_rt_kernel::tasks::Outside> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&token)
    }

    fn ready(&self, token: u64) {
        if let Some(waiter) = self.take(token) {
            waiter.complete(token);
        }
    }
}

fn complete(outcome: Outcome) -> Step {
    Step {
        outcome,
        ..Step::default()
    }
}

fn count(value: usize) -> Outcome {
    Outcome {
        value: value as u64,
        ..Outcome::default()
    }
}

fn oversize(max: u32) -> Outcome {
    Outcome {
        error: IoError {
            tag: OVERSIZE,
            code: max,
        },
        ..Outcome::default()
    }
}

fn transport(problem: io::Error) -> Outcome {
    match problem.raw_os_error().unwrap_or(libc::EIO) {
        libc::EMSGSIZE => oversize(0),
        libc::EADDRINUSE => signal(4),
        libc::ENFILE | libc::EMFILE | libc::ENOMEM | libc::ENOBUFS => signal(EXHAUSTED),
        code => error(code),
    }
}

unsafe fn operands<'a>(carrier: *const Buffer) -> &'a [TxCarrier] {
    // SAFETY: the caller pins a typed List[UdpTx] through issue and delivery.
    unsafe {
        if (*carrier).len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts((*carrier).data.cast(), (*carrier).len)
        }
    }
}

pub(crate) unsafe fn operations(request: *const Request) -> &'static Operations {
    // SAFETY: UDP operations carry a pinned Call.
    unsafe { (*(*request).path.cast::<Call>()).operations }
}

pub(crate) unsafe fn step(request: *mut Request, token: u64) -> Step {
    // SAFETY: UDP operations carry a pinned Call and the unit owns its socket table.
    unsafe {
        let request = &mut *request;
        let call = &mut *request.path.cast_mut().cast::<Call>();
        match request.operation {
            UDP_OPEN | UDP_BIND | UDP_BIND_GROUP => {
                #[cfg(feature = "sim-world")]
                if crate::sim_world::owns_net(&call.provider) {
                    return complete(call.create_sim_world(request.operation != UDP_OPEN));
                }
                return complete(call.create(request.operation != UDP_OPEN));
            }
            _ => {}
        }
        let files = &mut *call.files;
        #[expect(clippy::unwrap_used, reason = "the call's key names a live socket")]
        let resource = files.udp_sockets.get_mut(&call.key).unwrap();
        #[cfg(feature = "sim-world")]
        if let Carrier::SimWorld(ref handle) = resource.carrier {
            let sim_id = handle.id;
            return sim_world::step_sim_world(request, call, resource, sim_id, token);
        }
        if request.operation == UDP_LOCAL_ADDR {
            return complete(match resource.socket().local_addr() {
                Ok(value) => {
                    call.endpoint = value.into();
                    Outcome::default()
                }
                Err(problem) => transport(problem),
            });
        }
        if request.operation == UDP_TRY_RECV {
            // A try-receive delivers what is queued now: it never parks and never arms
            // readiness, so an empty queue or a spent poller turn answers Ok(0).
            return complete(loop {
                match call.receive(resource, &mut files.sockets) {
                    Ok(Received::Batch(n)) => break count(n),
                    Ok(Received::Empty | Received::BudgetExhausted) => break count(0),
                    Err(problem) if problem.kind() == io::ErrorKind::Interrupted => continue,
                    Err(problem) if problem.kind() == io::ErrorKind::WouldBlock => break count(0),
                    Err(problem) => break transport(problem),
                }
            });
        }
        let sending = request.operation == UDP_SEND;
        let waiters = &run_state(files.registry.run_grants()).waiters;
        resource.cancel_waiter(sending, token, waiters);
        let due = DeadlineSite::Provider.query(call.until, token);
        let mut runnable = false;
        if sending {
            let packets = operands(call.packets);
            let bytes = crate::tls::bytes(&*call.bytes);
            while call.progress < packets.len() {
                if DeadlineSite::Provider.query(call.until, token) == Due::Passed {
                    return complete(if call.progress == 0 {
                        signal(6)
                    } else {
                        count(call.progress)
                    });
                }
                let ends = (call.progress + 64).min(packets.len());
                let from = &packets[call.progress..ends];
                let mut window = [TxPacket::from(from[0]); 64];
                for (to, from) in window.iter_mut().zip(from) {
                    *to = TxPacket::from(*from);
                }
                match resource.send(bytes, &window[..from.len()], waiters, token) {
                    Ok(Window::Sent(n)) => {
                        call.progress += n;
                        resource.receiving |= n != 0;
                        if n == 0 {
                            break;
                        }
                    }
                    Ok(Window::RetryAsSingles) => continue,
                    Err(problem) if problem.kind() == io::ErrorKind::WouldBlock => break,
                    Err(problem) if problem.kind() == io::ErrorKind::Interrupted => continue,
                    Err(problem) => {
                        return complete(if call.progress == 0 {
                            transport(problem)
                        } else {
                            count(call.progress)
                        });
                    }
                }
            }
            if call.progress == packets.len() {
                return complete(count(call.progress));
            }
        } else {
            match call.receive(resource, &mut files.sockets) {
                Ok(Received::Batch(n)) => return complete(count(n)),
                Ok(Received::Empty) => {}
                Ok(Received::BudgetExhausted) => {
                    // An expired receive still gets a nonblocking attempt. If the turn's
                    // budget blocked that attempt, let the poller give it one fresh turn.
                    runnable = due != Due::Passed || !call.receive_deferred;
                    call.receive_deferred = true;
                }
                Err(problem) if problem.kind() == io::ErrorKind::Interrupted => {
                    runnable = due != Due::Passed;
                }
                Err(problem) if problem.kind() == io::ErrorKind::WouldBlock => {}
                Err(problem) => return complete(transport(problem)),
            }
        }
        if due == Due::Passed && !runnable {
            resource.cancel_waiter(sending, token, waiters);
            return complete(if call.progress != 0 {
                count(call.progress)
            } else {
                signal(6)
            });
        }
        if runnable {
            let outside = hirsel_rt_kernel::tasks::Outside::begin();
            #[expect(clippy::unwrap_used, reason = "a runnable intake made the poller")]
            files
                .sockets
                .udp_poller()
                .unwrap()
                .defer_udp_reader(move || outside.complete(token));
        } else {
            match &mut resource.carrier {
                Carrier::Standalone(socket) => {
                    if let Err(problem) = files.sockets.arm(socket.readiness, sending, token) {
                        return complete(transport(problem));
                    }
                    #[expect(clippy::unwrap_used, reason = "arm created the run's poller")]
                    hirsel_rt_kernel::tasks::attach_net(
                        &mut files.sockets,
                        files.sockets.poller().unwrap(),
                    );
                }
                Carrier::Member(member) if !sending => {
                    waiters.publish(token);
                    #[expect(clippy::unwrap_used, reason = "waiter tokens are nonzero")]
                    member
                        .reader()
                        .publish_waiter(NonZeroU64::new(token).unwrap());
                    #[expect(clippy::unreachable, reason = "only this reader drains its queue")]
                    if !member.reader().recheck_waiter() {
                        drop(waiters.take(token));
                        if let Ok(Received::Batch(n)) = call.receive(resource, &mut files.sockets) {
                            return complete(count(n));
                        }
                        unreachable!("only this reader removes its queued datagrams");
                    }
                }
                Carrier::Member(_) => {}
                #[expect(clippy::unreachable, reason = "served sockets have no kernel socket")]
                Carrier::Served(_) => unreachable!(),
                #[cfg(feature = "sim-world")]
                #[expect(clippy::unreachable, reason = "sim-world sockets handled above")]
                Carrier::SimWorld(_) => unreachable!(),
                #[cfg(feature = "record")]
                #[expect(clippy::unreachable, reason = "replayed sockets have no kernel socket")]
                Carrier::Replayed { .. } => unreachable!(),
            }
        }
        Step {
            kind: STEP_PENDING,
            deadline_ns: due.host().unwrap_or(0),
            ..Step::default()
        }
    }
}

pub(crate) unsafe fn abort(request: *mut Request, token: u64, reason: u8) -> Outcome {
    // SAFETY: an outstanding UDP request pins its Call and owned socket.
    unsafe {
        let request = &*request;
        let call = &mut *request.path.cast_mut().cast::<Call>();
        let files = &mut *call.files;
        if let Some(resource) = files.udp_sockets.get_mut(&call.key) {
            let sending = request.operation == UDP_SEND;
            resource.cancel_waiter(
                sending,
                token,
                &run_state(files.registry.run_grants()).waiters,
            );
            if let Carrier::Standalone(socket) = &resource.carrier {
                files.sockets.disarm(socket.readiness, sending);
            }
            #[cfg(feature = "sim-world")]
            if let Carrier::SimWorld(handle) = &resource.carrier {
                hirsel_rt_kernel::sim_hooks::udp_abort(handle.id, token);
            }
        }
        if call.progress != 0 {
            count(call.progress)
        } else if reason == ABORT_DEADLINE {
            signal(6)
        } else {
            signal(7)
        }
    }
}

impl Call {
    unsafe fn run(
        &mut self,
        context: *mut Context,
        operation: u8,
        handle: u64,
        site: u64,
    ) -> Outcome {
        let mut request = Request {
            operation,
            mode: 0,
            handle,
            path: std::ptr::from_mut(self).cast(),
            path_len: 0,
            buffer: Buffer {
                data: ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site,
        };
        let provider = self.provider;
        // SAFETY: the typed request pins every operand and the resolved provider through the wait.
        unsafe { hirsel_core_host(context, &provider, &mut request) }
    }
}

struct Creation {
    endpoint: Address,
    options: hirsel_core_net::tcp_options::UdpOptionsAbi,
    group: Option<(NonZeroU16, Steer)>,
    output: *mut Buffer,
}

unsafe fn create(
    context: *mut Context,
    net: u64,
    create: Creation,
    operation: u8,
    site: u64,
) -> AddressOutcome {
    let Creation {
        endpoint,
        options: opts_abi,
        group,
        output,
    } = create;
    let fail = |outcome| AddressOutcome::new(outcome, Address::default());
    let Some((options, _stamp_clock)) = opts_abi.decode() else {
        return fail(error(libc::EINVAL));
    };
    if endpoint.family > 1 {
        return fail(DENIED);
    }
    // SAFETY: types pin the Net, its rule rows and the caller's exclusive context.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let files = host_file::files(context);
        let provider = *hirsel_core_capability_provider(context, net);
        let handle = hirsel_core_capability_handle(context, net);
        if !crate::port::grant_live(&provider, handle) {
            return fail(crate::provider::withdrawn(context, site));
        }
        let served = hirsel_rt_kernel::cell::owns(&provider);
        #[cfg(feature = "record")]
        let taped = hirsel_rt_kernel::recording::owns(&provider);
        #[cfg(not(feature = "record"))]
        let taped = false;
        #[cfg(feature = "sim-world")]
        let sim_world = crate::sim_world::owns_net(&provider);
        #[cfg(not(feature = "sim-world"))]
        let sim_world = false;
        if !served && !taped && !sim_world && !crate::os::owns(&provider) {
            return fail(DENIED);
        }
        #[cfg(feature = "record")]
        let rules_id = if taped {
            crate::recording::net_rules(&provider, handle)
        } else {
            handle
        };
        #[cfg(not(feature = "record"))]
        let rules_id = handle;
        let Some(rules_id) = crate::net::udp_rules_id(
            rules_id,
            options.recv_bytes(),
            options.send_bytes(),
            options.busy_poll_us(),
            options.stamps(),
        ) else {
            return fail(DENIED);
        };
        if let Err(outcome) = stamps::check_recording_gate(served, &provider, options) {
            return fail(outcome);
        }
        let measure_ingress = match hirsel_rt_reactor::udp_settings() {
            Ok(settings) => settings.ingress_measure,
            Err(problem) => return fail(transport(problem)),
        };
        let host_dscp = match hirsel_rt_reactor::udp_dscp() {
            Ok(set) => set,
            Err(problem) => return fail(transport(problem)),
        };
        let rules = {
            let mut cache = run_state((*files).registry.run_grants())
                .rules
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            cache
                .entry(rules_id)
                .or_insert_with(|| {
                    let grant = Rules::from_handle(rules_id);
                    let dscp = grant
                        .ceiling()
                        .map_or(host_dscp, |c| host_dscp & c.allowed_dscp);
                    Arc::new(UdpRules::new(
                        grant
                            .as_slice()
                            .iter()
                            .filter_map(hirsel_core_net::GrantRule::as_address),
                        dscp,
                        measure_ingress,
                    ))
                })
                .clone()
        };
        if operation != UDP_OPEN
            && let Some(reason) = rules.bind_denial(endpoint.into())
        {
            if reason == udp::BindDenial::MissingRule {
                let _ = crate::net::denials(
                    &*files,
                    &provider,
                    Some(handle),
                    Some(crate::net::Refusal::Missing(
                        hirsel_core_net::AddressDirection::UdpBind,
                        endpoint,
                    )),
                );
            }
            return fail(DENIED);
        }
        let members = group.map(|(members, _)| members);
        let bytes = options.charge(members) + 8 * members.map_or(1, |n| u64::from(n.get()));
        let payer = (*context).current.payer();
        if let Err(capacity) = payer.admit(Some(bytes)) {
            hirsel_rt_kernel::abi::hirsel_core_raise_capacity(
                context,
                site,
                capacity.requested,
                capacity.available,
            );
            return fail(Outcome {
                status: 1,
                ..Outcome::default()
            });
        }
        let charge = Charge::new(payer, bytes);
        let mut call = Call {
            operations: &OPERATIONS,
            files,
            provider,
            until: None,
            endpoint,
            options,
            group,
            rules,
            key: if served {
                let handles = members.map_or(1, |n| 1 + u64::from(n.get()));
                let ledger = &run_state((*files).registry.run_grants()).ledger;
                let Some(key) = ledger.handles.served(operation, handles) else {
                    return fail(signal(EXHAUSTED));
                };
                key
            } else {
                0
            },
            charge: Some(charge),
            bytes: ptr::null_mut(),
            packets: output,
            progress: 0,
            receive_deferred: false,
            served: served::Delivery::default(),
            #[cfg(feature = "record")]
            tape_start: (0, if output.is_null() { 0 } else { (*output).len }),
        };
        let mut outcome = if served && operation != UDP_OPEN && endpoint.port == 0 {
            #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
            let _attempts = hirsel_rt_kernel::io_sweep::Attempts::enter((&raw const call).addr());
            let mut outcome = signal(4);
            for candidate in call
                .rules
                .bind_ports(endpoint.into())
                .candidates(endpoint.hi ^ endpoint.lo)
            {
                call.endpoint.port = candidate;
                outcome = call.run(context, operation, handle, site);
                if outcome.status != 0 || outcome.error.tag != 4 {
                    break;
                }
            }
            outcome
        } else {
            call.run(context, operation, handle, site)
        };
        if served && outcome.status == 0 && outcome.error == IoError::OK {
            outcome = call.install_served(operation);
        }
        #[cfg(feature = "record")]
        if taped && outcome.status == 0 && outcome.error == IoError::OK {
            call.key = outcome.value;
            outcome = call.install_recorded(operation);
        }
        AddressOutcome::new(outcome, call.endpoint)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn existing(
    context: *mut Context,
    key: u64,
    operation: u8,
    bytes: *mut Buffer,
    packets: *mut Buffer,
    until_kind: u8,
    clock: u64,
    at: u64,
    site: u64,
) -> AddressOutcome {
    let fail = |outcome| AddressOutcome::new(outcome, Address::default());
    // SAFETY: the running task owns its socket and pins any carrier through delivery.
    unsafe {
        let files = host_file::files(context);
        #[expect(clippy::unwrap_used, reason = "the running task's key is live")]
        let resource = (*files).udp_sockets.get(&key).unwrap();
        if let Carrier::Served(socket) = &resource.carrier
            && !crate::port::socket_live(&resource.provider, socket.key())
        {
            return fail(crate::provider::withdrawn(context, site));
        }
        if operation != UDP_SEND && !resource.receiving {
            return fail(DENIED);
        }
        let charge = |steps| hirsel_rt_kernel::steps::take_many(context, steps, site);
        let out_of_time = || {
            fail(Outcome {
                status: 1,
                ..Outcome::default()
            })
        };
        if matches!(operation, UDP_RECV | UDP_TRY_RECV) {
            let entries = (*packets).capacity - (*packets).len;
            if entries == 0 {
                return fail(Outcome::default());
            }
            let room = (*bytes).capacity - (*bytes).len;
            let (entry_steps, byte_steps) =
                resource.options.receive_steps(room as u64, entries as u64);
            if !charge(entry_steps) || !charge(byte_steps) {
                return out_of_time();
            }
        }
        if operation == UDP_SEND {
            let packets = operands(packets);
            if !charge(udp::send_entry_steps(packets.len() as u64)) {
                return out_of_time();
            }
            let mut byte_steps = match udp::send_byte_steps(
                packets.iter().copied().map(TxPacket::from),
                (*bytes).len as u64,
                resource.v6,
                &resource.rules,
            ) {
                Ok(steps) => steps,
                Err(udp::SendRefusal::MissingRule(address)) => {
                    let _ = crate::net::denials(
                        &*files,
                        &resource.provider,
                        None,
                        Some(crate::net::Refusal::Missing(
                            hirsel_core_net::AddressDirection::UdpSend,
                            address.into(),
                        )),
                    );
                    return fail(DENIED);
                }
                Err(udp::SendRefusal::Denied) => return fail(DENIED),
                Err(udp::SendRefusal::Oversize(max)) => return fail(oversize(max)),
            };
            while byte_steps != 0 {
                let chunk = byte_steps.min(u128::from(u64::MAX)) as u64;
                if !charge(chunk) {
                    return out_of_time();
                }
                byte_steps -= u128::from(chunk);
            }
        }
        let until = (until_kind != 0).then(|| {
            (
                *hirsel_core_capability_provider(context, clock),
                hirsel_core_capability_handle(context, clock),
                at,
            )
        });
        let mut call = Call {
            operations: &OPERATIONS,
            files,
            provider: resource.provider,
            until,
            endpoint: Address {
                family: u8::from(resource.v6),
                ..Address::default()
            },
            options: resource.options,
            group: None,
            rules: resource.rules.clone(),
            key,
            charge: None,
            bytes,
            packets,
            progress: 0,
            receive_deferred: false,
            served: served::Delivery::default(),
            #[cfg(feature = "record")]
            tape_start: (
                if bytes.is_null() { 0 } else { (*bytes).len },
                if packets.is_null() { 0 } else { (*packets).len },
            ),
        };
        let port = match &resource.carrier {
            Carrier::Served(socket) => socket.key(),
            _ => key,
        };
        #[cfg(feature = "record")]
        let port = resource.tape_id.unwrap_or(port);
        call.served.ingress = !resource.bound;
        if port != key && operation == UDP_SEND {
            call.served.encode(operands(packets));
        }
        let outcome = call.run(context, operation, port, site);
        if port != key && operation == UDP_SEND && outcome.value != 0 {
            #[expect(clippy::unwrap_used, reason = "the running task's key is live")]
            let socket = (*files).udp_sockets.get_mut(&key).unwrap();
            socket.receiving = true;
        }
        AddressOutcome::new(outcome, call.endpoint)
    }
}
