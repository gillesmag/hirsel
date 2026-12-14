//! HC-6 same-host Place links (`places.wire`, `places.accept`). An open checks the
//! designation and the `Net` here, then asks the launcher with a numbered `0c`; the Hub
//! decides scope and base, and the launcher mints the carrier. An accept takes the next
//! `81` offer. Each link gets the run's next ordinal when its op retires; send and receive
//! carry one frame per op on the link that ordinal names.
use super::{
    Call, DENIED, Designation, OK, Outgoing, Partition, Slot, UNAVAILABLE, carrier, delegate, link,
};
use crate::{
    entry,
    net::{Address, NetworkRequest, Rules},
    provider::*,
    resolve::ResolveRequest,
};
use hirsel_core_ids::launch::{GrantKind, exchange};
use hirsel_core_net::{GrantRule, Ip, Name};
use hirsel_rt_kernel::{
    Context,
    funding::charge::{Charge, ChargeCell},
    process::View,
    provider::{Buffer, IoError, Outcome, Provider, Request},
};
use std::{
    mem::MaybeUninit,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::{Duration, Instant},
};

pub(super) const PUBLIC: u8 = 1;
pub(super) const GONE: u8 = 3;
pub(super) const BUSY: u8 = 10;
pub(super) const TOO_LARGE: u8 = 21;
/// The addresses one host name lookup may return before the first is kept.
const LOOKUP: usize = 16;

fn status(value: u8) -> Outcome {
    Outcome {
        value: u64::from(value),
        ..Outcome::default()
    }
}

/// # Safety
/// A live view's bytes.
pub(super) unsafe fn bytes<'a>(view: *const View) -> &'a [u8] {
    unsafe {
        let view = *view;
        if view.len == 0 {
            &[]
        } else {
            std::slice::from_raw_parts(view.data, view.len)
        }
    }
}

/// The run's attachment, found through any Places, Hub or ChildCall grant it holds, or
/// through its `Args` grant when the run took a `places` stream without one, and that
/// grant's provider: 226–228 name no Places grant of their own.
///
/// # Safety
/// `context` is running.
unsafe fn service(context: *mut Context) -> Option<(&'static Designation, *const Provider)> {
    unsafe {
        let run = &*(*context).run;
        if !run.provider.is_null() && recorded(run.provider) {
            return None;
        }
        (0..run.capabilities_len)
            .map(|at| &*run.capabilities.add(at))
            .find(|g| {
                g.is(GrantKind::Places)
                    || g.is(GrantKind::Hub)
                    || g.is(GrantKind::ChildCall)
                    || (g.is(GrantKind::Args) && g.handle != 0)
            })
            .filter(|g| !recorded(g.provider))
            .map(|g| (&*(g.handle as *const Designation), g.provider))
    }
}

/// Whether `provider` is the recording provider: links have no tape rows, so 225–228
/// refuse under recording before any side effect.
fn recorded(_provider: *const Provider) -> bool {
    #[cfg(feature = "record")]
    // SAFETY: a grant's provider lives as long as the run.
    if unsafe { hirsel_rt_kernel::recording::owns(&*_provider) } {
        return true;
    }
    false
}

/// The endpoint of a `ws`/`wss` base, or of an `http`/`https` origin base read as
/// `ws`/`wss`: whether it is secure, its host and its port. A userinfo, query, fragment,
/// whitespace or empty host leaves none.
fn endpoint(base: &[u8]) -> Option<(bool, &str, u16)> {
    let text = std::str::from_utf8(base).ok()?;
    let (secure, rest) = if let Some(rest) = text
        .strip_prefix("wss://")
        .or_else(|| text.strip_prefix("https://"))
    {
        (true, rest)
    } else {
        let rest = text
            .strip_prefix("ws://")
            .or_else(|| text.strip_prefix("http://"))?;
        (false, rest)
    };
    if rest
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'@' | b'?' | b'#'))
    {
        return None;
    }
    let authority = rest.split('/').next()?;
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (host, after) = v6.split_once(']')?;
        let port = match after {
            "" => None,
            _ => Some(after.strip_prefix(':')?),
        };
        (host, port)
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port = match port {
        None => {
            if secure {
                443
            } else {
                80
            }
        }
        Some(port) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            port.parse::<u16>().ok().filter(|p| *p != 0)?
        }
        Some(_) => return None,
    };
    (!host.is_empty()).then_some((secure, host, port))
}

fn address(ip: IpAddr, port: u16) -> Address {
    match ip {
        IpAddr::V4(v4) => Address {
            family: 0,
            hi: 0,
            lo: u64::from(u32::from(v4)),
            port,
        },
        IpAddr::V6(v6) => {
            let raw = u128::from(v6);
            Address {
                family: 1,
                hi: (raw >> 64) as u64,
                lo: raw as u64,
                port,
            }
        }
    }
}

/// `route()`'s address choice and the Connect check, before any stream byte: an IP
/// literal, or the first address the `Net`'s Resolve rule returns; a `wss` base also needs
/// a Tls rule for the host name. Err is the op value: `Denied`, or `Unavailable` for a
/// lookup that found nothing; Ok(Err) is a stopping outcome to return as it is.
///
/// # Safety
/// `net` is a live Net designation of the running context.
unsafe fn net_permits(
    context: *mut Context,
    net: u64,
    base: &[u8],
    site: u64,
) -> Result<Result<(), Outcome>, u8> {
    let denied = DENIED as u8;
    let Some((secure, host, port)) = endpoint(base) else {
        return Err(denied);
    };
    unsafe {
        let (provider, handle) = entry::capability_provider_and_handle(context, net);
        if !crate::port::grant_live(&*provider, handle) {
            return Ok(Err(crate::provider::withdrawn(context, site)));
        }
        let rules = crate::net::rule_view(&*provider, handle);
        if secure {
            let Some(name) = Name::parse(host) else {
                return Err(denied);
            };
            let tls = Rules::from_handle(rules)
                .permits(|r| matches!(r, GrantRule::Tls(rule) if rule.covers(&name, port)));
            if !tls {
                return Err(denied);
            }
        }
        let literal = host
            .parse::<Ipv4Addr>()
            .map(IpAddr::from)
            .or_else(|_| host.parse::<Ipv6Addr>().map(IpAddr::from))
            .ok();
        let ip = match literal {
            Some(ip) => ip,
            None => match lookup(context, net, host, site) {
                Ok(Ok(ip)) => ip,
                Ok(Err(stop)) => return Ok(Err(stop)),
                Err(value) => return Err(value),
            },
        };
        let address = address(ip, port);
        if crate::net::permits_address(rules, &address, hirsel_core_net::AddressDirection::Connect)
        {
            Ok(Ok(()))
        } else {
            Err(denied)
        }
    }
}

/// The first address `host` resolves to under the `Net`'s Resolve rule, with no cutoff.
///
/// # Safety
/// As for [`net_permits`].
unsafe fn lookup(
    context: *mut Context,
    net: u64,
    host: &str,
    site: u64,
) -> Result<Result<IpAddr, Outcome>, u8> {
    let mut found: [MaybeUninit<Ip>; LOOKUP] = [MaybeUninit::uninit(); LOOKUP];
    unsafe {
        let mut resolve = ResolveRequest {
            network: NetworkRequest {
                send_tail: std::ptr::null(),
                address: Address::default(),
                sockets: std::ptr::null_mut(),
                until: None,
                backlog: 0,
                connecting: None,
                denial: None,
                public: false,
                direction: 0,
                os: &crate::os_resolve::OPERATIONS,
                tls: std::ptr::null_mut(),
                tls_send_pending: false,
                max_receive: 0,
            },
            raw_name: Buffer {
                data: host.as_ptr().cast_mut(),
                len: host.len(),
                capacity: host.len(),
            },
            name: None,
            broker: Default::default(),
            job: None,
        };
        let mut request = Request {
            operation: RESOLVE,
            mode: 0,
            handle: entry::hirsel_core_capability_handle(context, net),
            path: (&raw mut resolve).cast(),
            path_len: size_of::<ResolveRequest>(),
            buffer: Buffer {
                data: found.as_mut_ptr().cast(),
                len: 0,
                capacity: LOOKUP,
            },
            site,
        };
        let provider = entry::hirsel_core_capability_provider(context, net);
        let outcome = hirsel_core_host(context, provider, &mut request);
        if outcome.status != 0 {
            return Ok(Err(outcome));
        }
        if outcome.error.tag == 1 {
            return Err(DENIED as u8);
        }
        if outcome.error != IoError::OK || request.buffer.len == 0 {
            return Err(UNAVAILABLE);
        }
        Ok(Ok(IpAddr::from(found[0].assume_init_read())))
    }
}

/// Charge the running task's current limit for an end with `room` bytes a direction
/// ([`carrier::carrier_room`]). Err is the capacity refusal to answer, before any effect.
///
/// # Safety
/// `context` is running.
unsafe fn pay(context: *mut Context, room: u64) -> Result<carrier::Room, Outcome> {
    let refused = |requested: u64, available: u64| Outcome {
        value: requested,
        written: available,
        error: IoError { tag: 1, code: 0 },
        ..Outcome::default()
    };
    let Some(bytes) = carrier::carrier_room(room) else {
        return Err(refused(u64::MAX, 0));
    };
    // SAFETY: the running task's current limit stays pinned through the admission, and
    // the charge's outstanding bytes pin it until the refund.
    let payer = unsafe { (*context).current.payer() };
    if let Err(capacity) = payer.admit(Some(bytes)) {
        return Err(refused(capacity.requested, capacity.available));
    }
    Ok(carrier::Room {
        bytes: room,
        paid: Some(ChargeCell::new(Charge::new(payer, bytes))),
    })
}

/// The `0c` tail of a designation: a manager grant's own frame suffix, or a delegated
/// grant's reduced scope. Any other grant, or a contradicted partition, is `Denied`.
fn tail(d: &Designation) -> Result<Vec<u8>, u8> {
    if d.partition == Partition::Contradicted {
        return Err(DENIED as u8);
    }
    match d.slot {
        Slot::Manager => Ok(d.frame(&[])),
        Slot::Called(_) => delegate::link_tail(d),
        Slot::Hub { .. } | Slot::ChildCall | Slot::Accept => Err(DENIED as u8),
    }
}

/// Open a same-host link to `place` with `room` bytes a direction. Op value 0 installs
/// `ordinal ‖ birth ‖ registration`; 1 is `Public`; 3, 4, 5, 10 and 20 are the launcher's
/// or the host's refusals. A policy that may mint a link charges [`carrier::carrier_room`]
/// first, a capacity failure when it does not fit; any answer but a link refunds it.
///
/// # Safety
/// The execution owns both grants, borrows the two views and lends an empty reply carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_link_open(
    context: *mut Context,
    places: u64,
    net: u64,
    place: *const View,
    base: *const View,
    room: u64,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    let start = Instant::now();
    unsafe {
        if recorded(entry::hirsel_core_capability_provider(context, places)) {
            return status(UNAVAILABLE);
        }
        let d = super::designation(context, places);
        let tail = match tail(d) {
            Ok(tail) => tail,
            Err(value) => return status(value),
        };
        let Some((&mode, place)) = bytes(place).split_last() else {
            return status(DENIED as u8);
        };
        let Some(policy) = exchange::LinkPolicy::parse(mode) else {
            return status(DENIED as u8);
        };
        let Ok(birth) = <[u8; 41]>::try_from(place) else {
            return status(DENIED as u8);
        };
        let base = bytes(base);
        if !exchange::valid_birth(&birth) || base.len() + tail.len() > exchange::MAX_ARGUMENT {
            return status(DENIED as u8);
        }
        match net_permits(context, net, base, site) {
            Ok(Ok(())) => {}
            Ok(Err(stop)) => return stop,
            Err(value) => return status(value),
        }
        let room = if policy == exchange::LinkPolicy::Public {
            None
        } else {
            match pay(context, room) {
                Ok(room) => Some(room),
                Err(refused) => return refused,
            }
        };
        let end = start + Duration::from_millis(u64::from(exchange::MAX_TIMEOUT_MS));
        let mut call = Call::new(Outgoing::Link {
            policy,
            birth,
            base: base.to_vec(),
            tail,
            end,
        });
        let outcome = issue(
            context,
            d,
            entry::hirsel_core_capability_provider(context, places),
            &mut call,
            site,
        );
        if outcome.status != 0 {
            return outcome;
        }
        if outcome.error != IoError::OK {
            return status(UNAVAILABLE);
        }
        let Ok(tag) = u8::try_from(outcome.value) else {
            return status(UNAVAILABLE);
        };
        let carried = call.carried.take();
        let (registration, end) = match (tag, call.reply.as_slice(), carried, room) {
            (OK, [0], None, _) => return status(PUBLIC),
            (OK, [1, rest @ ..], None, room) if rest.len() == 24 => {
                let (registration, token) = rest.split_at(8);
                #[expect(clippy::unwrap_used, reason = "lengths checked above")]
                let token: [u8; 16] = token.try_into().unwrap();
                let Some(room) = room else {
                    carrier::abandon(token);
                    return status(UNAVAILABLE);
                };
                (registration, carrier::meet(token, true, room))
            }
            (OK, [2, registration @ ..], Some(fd), Some(room))
                if registration.len() == 8 && policy == exchange::LinkPolicy::AnyHostLink =>
            {
                (registration, carrier::pump(fd, room))
            }
            (3 | 4 | 5 | 10 | 20, [], None, _) => return status(tag),
            _ => return status(UNAVAILABLE),
        };
        let mut reply = Vec::with_capacity(8 + 41 + 8);
        reply.extend(d.service.bind(end).to_le_bytes());
        reply.extend_from_slice(&birth);
        reply.extend_from_slice(registration);
        crate::host_ops::install_reply(context, &reply, output, Outcome::default())
    }
}

/// Run `call` through the provider that holds the run's attachment.
///
/// # Safety
/// `d` is a designation of the running context and `provider` its grant's provider.
unsafe fn issue(
    context: *mut Context,
    d: &Designation,
    provider: *const Provider,
    call: &mut Call,
    site: u64,
) -> Outcome {
    let mut row = Request {
        operation: crate::provider::PLACES_CALL,
        mode: 0,
        handle: d.handle(),
        path: std::ptr::from_mut(call).cast(),
        path_len: 0,
        buffer: Buffer {
            data: std::ptr::null_mut(),
            len: 0,
            capacity: 0,
        },
        site,
    };
    unsafe { crate::provider::hirsel_core_host(context, provider, &mut row) }
}

/// Queue one frame toward the peer: 0 once queued (parking, with no copy, until the
/// outbound room holds it), `Gone` (3) on an unissued or closed link, `Busy` (10) while
/// another send already waits on this link, or `TooLarge` (21) for a frame longer than
/// the link's room or the carrier's frame limit.
///
/// # Safety
/// The execution owns the link and borrows the frame.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_link_send(
    context: *mut Context,
    link: u64,
    frame: *const View,
    site: u64,
) -> Outcome {
    unsafe {
        let Some((d, provider)) = service(context) else {
            return status(GONE);
        };
        let Some(end) = d.service.end(link) else {
            return status(GONE);
        };
        if end.is_closed(carrier::CLOSE_OUT) {
            return status(GONE);
        }
        if (*frame).len > carrier::FRAME_LIMIT {
            return status(TOO_LARGE);
        }
        let mut call = Call::new(Outgoing::Send(end, *frame));
        issue(context, d, provider, &mut call, site)
    }
}

/// Receive the next frame: 0 installs it; `Gone` (3) once the link is unissued, or
/// closed with nothing left; `Busy` (10) while another receive waits on it.
///
/// # Safety
/// The execution owns the link and lends an empty frame carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_link_recv(
    context: *mut Context,
    link: u64,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    unsafe {
        let Some((d, provider)) = service(context) else {
            return status(GONE);
        };
        let Some(end) = d.service.end(link) else {
            return status(GONE);
        };
        if end.is_closed(carrier::CLOSE_IN) {
            return status(GONE);
        }
        let mut call = Call::new(Outgoing::Recv(end));
        let outcome = issue(context, d, provider, &mut call, site);
        if outcome.status != 0 || outcome.error != IoError::OK || outcome.value != u64::from(OK) {
            return outcome;
        }
        let frame = call
            .received
            .as_ref()
            .map_or(&[][..], carrier::Frame::bytes);
        crate::host_ops::install_reply(context, frame, output, outcome)
    }
}

/// Take the next inbound link the launcher offered this run, with `room` bytes a
/// direction. Op value 0 installs `ordinal ‖ kind ‖ registration ‖ source`: `Denied` (4)
/// unless the run serves, `Unavailable` (5) without a stream, `Busy` (10) while another
/// accept waits, and `Gone` (3) once the stream closed. The accept charges
/// [`carrier::carrier_room`] before it waits, a capacity failure when it does not fit;
/// any answer but a link refunds it.
///
/// # Safety
/// The execution passes its own Args and lends an empty accept carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_link_accept(
    context: *mut Context,
    args: u64,
    room: u64,
    output: *mut Buffer,
    site: u64,
) -> Outcome {
    #[cfg(not(feature = "record"))]
    let _ = args;
    unsafe {
        let launch = (*(*context).run).launch;
        if launch.is_null() || (*launch).serving_generation() == 0 {
            return status(DENIED as u8);
        }
        #[cfg(feature = "record")]
        if args & crate::host_file::DYNAMIC_GRANT != 0 {
            return status(UNAVAILABLE);
        }
        let Some((d, provider)) = service(context) else {
            return status(UNAVAILABLE);
        };
        let room = match pay(context, room) {
            Ok(room) => room,
            Err(refused) => return refused,
        };
        let mut call = Call::new(Outgoing::Accept);
        let outcome = issue(context, d, provider, &mut call, site);
        if outcome.status != 0 || outcome.error != IoError::OK || outcome.value != u64::from(OK) {
            return outcome;
        }
        let Some(offer) = call.accepted.take() else {
            return status(UNAVAILABLE);
        };
        let end = match offer.carried {
            link::Carried::Token(token) => carrier::meet(token.claim(), false, room),
            link::Carried::Socket(fd) => carrier::pump(fd, room),
        };
        let mut reply = Vec::with_capacity(8 + 1 + 8 + 42);
        reply.extend(d.service.bind(end).to_le_bytes());
        reply.push(offer.kind as u8);
        reply.extend(offer.registration.to_le_bytes());
        match offer.source {
            link::Source::Hub => reply.push(0),
            link::Source::Child(birth) => {
                reply.push(1);
                reply.extend_from_slice(&birth);
            }
            link::Source::Host => reply.push(2),
        }
        crate::host_ops::install_reply(context, &reply, output, outcome)
    }
}

/// Close one or both halves of a same-host link (`mask`: `1 = IN`, `2 = OUT`, `3 = BOTH`).
/// Non-blocking, zero heap allocations, idempotent on already-closed or unknown ordinals,
/// and a no-op under recording. Frees the link slot immediately once both
/// halves have been closed.
///
/// # Safety
/// `context` is running.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_place_link_close(
    context: *mut Context,
    link: u64,
    mask: u64,
    _site: u64,
) -> Outcome {
    let bits = (mask & u64::from(carrier::CLOSE_BOTH)) as u8;
    if bits == 0 {
        return status(OK);
    }
    // SAFETY: `context` is running; `service` returns `None` under recording.
    if let Some((d, _)) = unsafe { service(context) } {
        d.service.close_link(link, bits);
    }
    status(OK)
}

#[cfg(feature = "unit-check")]
pub(super) fn check_endpoints() {
    for (base, expected) in [
        (&b"ws://h/place/x/hirsel"[..], Some((false, "h", 80))),
        (b"wss://h:8443/place/x/hirsel", Some((true, "h", 8443))),
        (b"ws://[::1]:9/p", Some((false, "::1", 9))),
        (b"ws://[::1]/p", Some((false, "::1", 80))),
        (b"ws://u@h/p", None),
        (b"ws://h/p?q", None),
        (b"ws://h:0/p", None),
        (b"ws://h:/p", None),
        (b"http://h/place/x/hirsel", Some((false, "h", 80))),
        (
            b"http://127.0.0.1:7301/place/x/hirsel",
            Some((false, "127.0.0.1", 7301)),
        ),
        (b"https://h/place/x/hirsel", Some((true, "h", 443))),
        (b"https://[::1]:8443/p", Some((true, "::1", 8443))),
        (b"http://u@h/p", None),
        (b"ftp://h/p", None),
        (b"ws:///p", None),
        (b"http:///p", None),
    ] {
        assert_eq!(
            endpoint(base),
            expected,
            "{}",
            String::from_utf8_lossy(base)
        );
    }
}
