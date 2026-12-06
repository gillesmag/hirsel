#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use crate::host_file;
use hirsel_core_net::{AddressDirection, Rule, RuleRow};
use std::{
    collections::BTreeMap,
    sync::{Mutex, OnceLock},
};

#[derive(Clone, Copy, Default)]
pub struct Counts {
    not_public: u64,
    own_address: u64,
    missing: u64,
    last: Option<(AddressDirection, Address)>,
}

#[derive(Clone, Copy)]
pub enum Refusal {
    NotPublic,
    OwnAddress,
    Missing(AddressDirection, Address),
}

impl Counts {
    pub fn record(&mut self, refusal: Refusal) {
        match refusal {
            Refusal::NotPublic => self.not_public += 1,
            Refusal::OwnAddress => self.own_address += 1,
            Refusal::Missing(dir, addr) => {
                self.missing += 1;
                self.last = Some((dir, addr));
            }
        }
    }
}

/// A provider's first refusal installs its counters for this run.
#[derive(Default)]
pub struct Denials(
    OnceLock<hirsel_rt_kernel::installed::Installed<Mutex<BTreeMap<usize, Counts>>>>,
);

pub fn denials(
    files: &host_file::Files,
    provider: &Provider,
    grant: Option<u64>,
    refusal: Option<Refusal>,
) -> Result<Counts, ()> {
    if let Some(counts) = crate::port::port_denials(provider, grant, refusal) {
        return counts;
    }
    let table = &files.registry.run_grants().denials.0;
    let key = provider.state as usize;
    if let Some(refusal) = refusal {
        let table =
            table.get_or_init(|| hirsel_rt_kernel::installed::Installed::new(Mutex::default()));
        let mut table = table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let counts = table.entry(key).or_default();
        counts.record(refusal);
        return Ok(*counts);
    }
    Ok(table
        .get()
        .and_then(|table| {
            table
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&key)
                .copied()
        })
        .unwrap_or_default())
}

/// Check an address before issue. A tape records the denial for its inner grant
/// and delivers it at its ordinary provider boundary.
pub unsafe fn authorize(
    context: *mut Context,
    provider: &Provider,
    request: &mut Request,
) -> Option<Outcome> {
    if unix_operation(request.operation) {
        // SAFETY: the adapter pins this extension through the provider call.
        return unsafe { !(*request.path.cast::<crate::unix_net::UnixRequest>()).authorized }
            .then_some(DENIED);
    }
    if request.operation == RESOLVE {
        // SAFETY: the resolve adapter pins its request and the Net grant.
        return unsafe { !crate::resolve::authorize(provider, request) }.then_some(DENIED);
    }
    if !matches!(request.operation, CONNECT | LISTEN) {
        return None;
    }
    // SAFETY: CONNECT and LISTEN carry the Net adapter's pinned extension.
    unsafe {
        #[cfg(feature = "record")]
        if hirsel_rt_kernel::recording::owns(provider) {
            if let Some((_, handle)) = hirsel_rt_kernel::recording::source(provider, request.handle)
            {
                let denial = request_denial(request, handle);
                count_refusal(context, provider, request, handle, denial);
                mark_public(request, handle, denial);
                (*request.path.cast_mut().cast::<NetworkRequest>()).denial = denial;
            } else {
                // Replay: the tape delivers the recorded answer. The counts and the
                // public-only mark come from the same check on the recorded rules.
                let handle = crate::recording::net_rules(provider, request.handle);
                let denial = request_denial(request, handle);
                count_refusal(context, provider, request, handle, denial);
                mark_public(request, handle, denial);
            }
            return None;
        }
        let denial = request_denial(request, request.handle);
        count_refusal(context, provider, request, request.handle, denial);
        mark_public(request, request.handle, denial);
        denial.map(crate::os_net::signal)
    }
}

/// NET-18 part 2: mark a permitted CONNECT that only `Public` rules cover, so
/// its provider refuses an address the host holds.
unsafe fn mark_public(request: &Request, handle: u64, denial: Option<u8>) {
    if request.operation != CONNECT || denial.is_some() {
        return;
    }
    // SAFETY: network adapters pin the scalar address and the grant's Rules.
    unsafe {
        let network = request.path.cast_mut().cast::<NetworkRequest>();
        let address = (*network).address;
        let rules = Rules::from_handle(handle).as_slice();
        (*network).public = hirsel_core_net::public_only(
            rules.iter().filter_map(GrantRule::as_address),
            address.family,
            address.hi,
            address.lo,
            address.port,
        );
    }
}

/// NET-18 part 2, counted from the delivery so a replay counts it too: a
/// served Net's `Denied` after issue to a public-only connect, or the host
/// provider's `Denied` marked `OWN_ADDRESS`.
pub(super) fn count_own_address(
    files: &host_file::Files,
    provider: &Provider,
    network: &NetworkRequest,
    outcome: &Outcome,
    served: bool,
    handle: u64,
) {
    if network.public
        && outcome.error.tag == 1
        && (served || outcome.error.code == hirsel_core_net::OWN_ADDRESS)
    {
        let _ = denials(files, provider, Some(handle), Some(Refusal::OwnAddress));
    }
}

/// NET-18: a connect refused because its address is not public, though a rule
/// covers its address and port, counts once against the provider's `not_public`.
unsafe fn count_refusal(
    context: *mut Context,
    provider: &Provider,
    request: &Request,
    handle: u64,
    denial: Option<u8>,
) {
    if denial != Some(1) {
        return;
    }
    // SAFETY: network adapters pin the scalar address and the grant's Rules.
    unsafe {
        let address = &(*request.path.cast::<NetworkRequest>()).address;
        let rules = Rules::from_handle(handle).as_slice();
        let refusal = if request.operation == CONNECT
            && hirsel_core_net::not_public(
                rules.iter().filter_map(GrantRule::as_address),
                AddressDirection::Connect,
                address.family,
                address.hi,
                address.lo,
                address.port,
            ) {
            Refusal::NotPublic
        } else {
            let dir = if request.operation == CONNECT {
                AddressDirection::Connect
            } else {
                AddressDirection::Listen
            };
            Refusal::Missing(dir, *address)
        };
        let _ = denials(
            &*host_file::files(context),
            provider,
            Some(handle),
            Some(refusal),
        );
    }
}

/// # Safety
/// `n` is a live Net designation. `missing` points to a writable u64.
/// The outcome snapshots counts and the last missing rule under one lock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_denials(
    context: *mut Context,
    n: u64,
    missing: *mut u64,
    site: u64,
) -> AddressOutcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let provider = &*crate::entry::hirsel_core_capability_provider(context, n);
        let handle = crate::entry::hirsel_core_capability_handle(context, n);
        if crate::provider::retired(provider) {
            return AddressOutcome::new(
                crate::provider::withdrawn(context, site),
                Address::default(),
            );
        }
        let Ok(counts) = denials(&*host_file::files(context), provider, Some(handle), None) else {
            return AddressOutcome::new(
                crate::provider::withdrawn(context, site),
                Address::default(),
            );
        };
        missing.write(counts.missing);
        let (direction, address) = counts.last.map_or((0, Address::default()), |(dir, addr)| {
            (
                match dir {
                    AddressDirection::Connect => 1,
                    AddressDirection::Listen => 2,
                    AddressDirection::UdpBind => 3,
                    AddressDirection::UdpSend => 4,
                },
                addr,
            )
        });
        AddressOutcome::new(
            Outcome {
                value: counts.not_public,
                written: counts.own_address,
                error: IoError {
                    tag: 0,
                    code: direction,
                },
                ..Outcome::default()
            },
            address,
        )
    }
}

unsafe fn request_denial(request: &Request, handle: u64) -> Option<u8> {
    // SAFETY: network adapters pin the scalar address and the grant's Rules.
    unsafe {
        let address = &(*request.path.cast::<NetworkRequest>()).address;
        let rules = Rules::from_handle(handle).as_slice();
        hirsel_core_net::address_denial(
            rules.iter().filter_map(GrantRule::as_address),
            if request.operation == LISTEN {
                AddressDirection::Listen
            } else {
                AddressDirection::Connect
            },
            address.family,
            address.hi,
            address.lo,
            address.port,
        )
    }
}

/// SAFETY: handle is the live Net grant's immutable rule slice.
pub unsafe fn permits_address(handle: u64, address: &Address, dir: AddressDirection) -> bool {
    unsafe {
        let rules = Rules::from_handle(handle);
        rules.permits(|r| {
            r.as_address().is_some_and(|rule| {
                rule.permits(dir, address.family, address.hi, address.lo, address.port)
            })
        })
    }
}

fn rule_view(_provider: &Provider, handle: u64) -> u64 {
    #[cfg(feature = "record")]
    if hirsel_rt_kernel::recording::owns(_provider) {
        return crate::recording::net_rules(_provider, handle);
    }
    handle
}

/// Query the Net grant's Connect rules for the given address.
///
/// # Safety
/// `context` is running and `n` is a typed Net designation from that run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_permits_connect(
    context: *mut Context,
    n: u64,
    family: u8,
    hi: u64,
    lo: u64,
    port: u16,
    site: u64,
) -> Outcome {
    // SAFETY: the run pins its Net designation and the grant's rule view.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let (provider, handle) = crate::entry::capability_provider_and_handle(context, n);
        let provider = &*provider;
        if !crate::port::grant_live(provider, handle) {
            return crate::provider::withdrawn(context, site);
        }
        let address = Address {
            family,
            hi,
            lo,
            port,
        };
        let allowed = permits_address(
            rule_view(provider, handle),
            &address,
            AddressDirection::Connect,
        );
        Outcome {
            value: u64::from(allowed),
            ..Outcome::default()
        }
    }
}

/// # Safety
/// A live TCP socket or listener from this run, borrowed through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_local_addr(
    context: *mut Context,
    key: u64,
    site: u64,
) -> AddressOutcome {
    // SAFETY: the caller pins the carrier for this operation.
    unsafe { query_address(context, key, LOCAL_ADDR, site) }
}

/// # Safety
/// A live socket from this run, borrowed through delivery.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_peer_addr(
    context: *mut Context,
    key: u64,
    site: u64,
) -> AddressOutcome {
    // SAFETY: the caller pins the carrier for this operation.
    unsafe { query_address(context, key, PEER_ADDR, site) }
}

unsafe fn query_address(context: *mut Context, key: u64, op: u8, site: u64) -> AddressOutcome {
    // SAFETY: the borrowed carrier belongs to this run. The operation has no
    // buffer or deadline.
    unsafe {
        owned_op(
            context,
            op,
            key,
            ptr::null_mut(),
            ptr::null(),
            0,
            0,
            0,
            0,
            site,
        )
    }
}

#[cfg(feature = "record")]
pub fn address_bytes(address: Address) -> [u8; 19] {
    let mut bytes = [0; 19];
    bytes[0] = address.family;
    bytes[1..9].copy_from_slice(&address.hi.to_le_bytes());
    bytes[9..17].copy_from_slice(&address.lo.to_le_bytes());
    bytes[17..].copy_from_slice(&address.port.to_le_bytes());
    bytes
}

#[cfg(feature = "record")]
pub unsafe fn denial(request: &Request) -> Option<u8> {
    if matches!(request.operation, CONNECT | LISTEN) {
        // SAFETY: the network adapter supplies this operand for address operations.
        unsafe { (*request.path.cast::<NetworkRequest>()).denial }
    } else {
        None
    }
}

/// # Safety
/// Live list narrow `builder` from `hirsel_core_net_narrow_begin`. Rule scalars
/// come from the caller's Rule.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_net_narrow(
    _context: *mut Context,
    builder: u64,
    dir: u8,
    family: u8,
    hi: u64,
    lo: u64,
    bits: u8,
    reach: u8,
    first: u16,
    last: u16,
    _site: u64,
) -> Outcome {
    let rule = Rule::from_core(RuleRow {
        dir,
        family,
        hi,
        lo,
        bits,
        reach,
        first,
        last,
    });
    unsafe { narrow_add(builder, rule.map(GrantRule::Address)) }
}

/// NET-6: each parent rule intersected with every rule of the list.
pub(crate) unsafe fn narrow(
    context: *mut Context,
    n: u64,
    list: &[GrantRule],
    site: u64,
) -> Outcome {
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        let provider = *hirsel_core_capability_provider(context, n);
        let parent = hirsel_core_capability_handle(context, n);
        if !crate::port::grant_live(&provider, parent) {
            return crate::provider::withdrawn(context, site);
        }
        let rules = Rules::from_handle(rule_view(&provider, parent)).as_slice();
        let intersections: Vec<_> = rules
            .iter()
            .flat_map(|r| list.iter().filter_map(move |rule| r.intersect(rule)))
            .collect();
        let charge = intersections
            .iter()
            .try_fold(0u64, |total, r| total.checked_add(r.logical_size()))
            .and_then(|n| n.checked_add(7))
            .map(|n| n & !7);
        let payer = (*context).current.payer();
        if let Err(capacity) = payer.admit_run_owned(charge) {
            return Outcome {
                value: capacity.requested,
                error: IoError { tag: 2, code: 0 },
                written: capacity.available,
                status: 0,
                kind: 0,
            };
        }
        #[expect(clippy::unwrap_used, reason = "admit_run_owned refuses a None charge")]
        let charge = charge.unwrap();
        let rules = RulesStorage::new(intersections);
        let handle = rules.handle();
        let files = host_file::files(context);
        (*files).registry.run_grants().net_grants.push(Grant {
            _rules: rules,
            payer,
            charge,
        });
        if !crate::port::grant_child(&provider, parent, handle) {
            return crate::provider::withdrawn(context, site);
        }
        #[cfg(feature = "record")]
        let value = if hirsel_rt_kernel::recording::owns(&provider) {
            let (handle, _group) = crate::recording::narrow_net(&provider, parent, handle);
            (*files).registry.grant(provider, handle)
        } else {
            (*files).registry.grant(provider, handle)
        };
        #[cfg(not(feature = "record"))]
        let value = (*files).registry.grant(provider, handle);
        Outcome {
            value,
            ..Outcome::default()
        }
    }
}

/// The request pins the validated grant through bind.
pub unsafe fn listen_ports(handle: u64, addr: Address) -> hirsel_core_net::BindPorts {
    let rules = unsafe { Rules::from_handle(handle).as_slice() };
    hirsel_core_net::listen_ports(
        rules.iter().filter_map(GrantRule::as_address),
        addr.family,
        addr.hi,
        addr.lo,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn address_op(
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
        let files = host_file::files(context);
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
        let served = hirsel_rt_kernel::cell::owns(&*provider);
        #[cfg(any(feature = "charge-observation", feature = "unit-check"))]
        let _attempts = (served && op == LISTEN && port == 0)
            .then(|| hirsel_rt_kernel::io_sweep::Attempts::enter((&raw const network).addr()))
            .flatten();
        let mut issue = |port| {
            request.mode = u8::from(served && op == LISTEN && address.port == 0 && port != 0);
            network.address.port = port;
            hirsel_core_host(context, provider, &mut request)
        };
        #[cfg_attr(not(feature = "record"), allow(unused_mut))]
        let mut outcome = if served && op == LISTEN && port == 0 {
            let handle = hirsel_core_capability_handle(context, n);
            if !crate::port::grant_live(&*provider, handle) {
                return AddressOutcome::new(crate::provider::withdrawn(context, site), address);
            }
            let mut outcome = DENIED;
            let mut attempted = false;
            for candidate in listen_ports(handle, address).candidates(hi ^ lo) {
                attempted = true;
                outcome = issue(candidate);
                if outcome.status != 0 || outcome.error.tag != 4 {
                    break;
                }
            }
            if attempted { outcome } else { issue(0) }
        } else {
            issue(port)
        };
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
        if ok && (op == CONNECT || op == LISTEN) {
            // A listener's route keeps its bound port, which the sockets it
            // accepts inherit as their local port (TLS-9).
            let origin = if op == CONNECT {
                TcpOrigin::Connected(address)
            } else {
                TcpOrigin::Listener(network.address.port)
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
