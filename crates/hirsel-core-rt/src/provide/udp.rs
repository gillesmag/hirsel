use super::*;
use hirsel_rt_host::{
    net::Address,
    udp_net::served::{self, Retirement},
};

const OPEN: u64 = 21;
const BIND: u64 = 22;
pub(super) const RECV: u64 = 23;
pub(super) const SEND: u64 = 24;
const LOCAL: u64 = 25;
/// `NetOp::UdpTryRecv`, after the stream and TLS rows (26 to 28).
pub(super) const TRY_RECV: u64 = 29;
pub(super) const SOCKETS: u64 = 17;
const PACKETS: u64 = 18;

pub(super) fn operation(op: u64) -> bool {
    (OPEN..=LOCAL).contains(&op) || op == TRY_RECV
}

pub(super) fn packet_charge(count: usize) -> u64 {
    48 * count as u64
}

impl Port {
    pub(super) fn udp_words(&self, r: &Request) -> Option<[u64; 11]> {
        // SAFETY: the provider only admits this row for a typed UDP request.
        let input = unsafe { served::inputs(r) };
        let a = input.endpoint;
        let mut words = [0; 11];
        match r.operation {
            UDP_OPEN => {
                words[..6].copy_from_slice(&[
                    OPEN,
                    u64::from(a.family),
                    input.slots,
                    input.slot_bytes,
                    input.recv_bytes,
                    input.send_bytes,
                ]);
            }
            UDP_BIND | UDP_BIND_GROUP => {
                words = [
                    BIND,
                    u64::from(a.family),
                    a.hi,
                    a.lo,
                    u64::from(a.port),
                    input.slots,
                    input.slot_bytes,
                    input.recv_bytes,
                    input.send_bytes,
                    input.members,
                    input.steer,
                ];
            }
            UDP_RECV | UDP_TRY_RECV | UDP_SEND | UDP_LOCAL_ADDR => {
                let id = self.socket(r.handle, Kind::Udp)?;
                let op = match r.operation {
                    UDP_RECV => RECV,
                    UDP_TRY_RECV => TRY_RECV,
                    UDP_SEND => SEND,
                    _ => LOCAL,
                };
                words[..4].copy_from_slice(&[op, id, input.room, input.entries]);
            }
            _ => return None,
        }
        Some(words)
    }
}

fn address(w: [u64; 6]) -> Option<Address> {
    let v4 = w[1] == 0 && w[2] == 0 && w[3] <= u64::from(u32::MAX);
    if !(v4 || w[1] == 1) {
        return None;
    }
    Some(Address {
        family: w[1] as u8,
        hi: w[2],
        lo: w[3],
        port: u16::try_from(w[4]).ok()?,
    })
}

pub(super) fn answer(p: &Port, call: &PortCall, tag: u64, w: [u64; 6]) -> Option<Outcome> {
    let op = call.words[0];
    let mut out = Outcome::default();
    match (op, tag) {
        (_, R_FAILED) => {
            let ordinary = (1..=8).contains(&w[0]);
            let oversize = op == SEND && w[0] == 12 && w[1] == 0;
            if !(ordinary || oversize) || (w[0] != 8 && w[1] != 0) {
                return None;
            }
            out.error = IoError {
                tag: w[0] as u8,
                code: u32::try_from(w[1]).ok()?,
            };
        }
        (OPEN | BIND, SOCKETS) => {
            let actual = address(w)?;
            let count = if op == OPEN { 1 } else { call.words[9] };
            // SAFETY: the unsettled call pins the endpoint used for this admission.
            let requested = unsafe { served::inputs(&*call.request).endpoint };
            if !hirsel_rt_host::udp_net::valid_creation(
                requested,
                actual,
                op == BIND,
                w[0],
                w[5],
                count,
                |range| p.handles.range(range).next().is_none(),
            ) {
                return None;
            }
            out.value = w[0];
        }
        // A try-receive's server answers at once, with zero packets when none are queued.
        (TRY_RECV, PACKETS)
            if w[0] == 0 && call.staged_packets.is_empty() && call.staged.is_empty() => {}
        (RECV | TRY_RECV, PACKETS) => {
            // SAFETY: answer holds the port lock and the live call pins its request.
            let valid =
                unsafe { served::valid(&*call.request, &call.staged_packets, call.staged.len()) };
            if !valid || w[0] != call.staged_packets.len() as u64 {
                return None;
            }
            out.value = w[0];
        }
        (SEND, R_COUNT) if w[0] <= call.words[3] => out.value = w[0],
        (LOCAL, R_ADDRESS) => {
            let a = address(w)?;
            // SAFETY: the unsettled call pins its request and expected family.
            let family = unsafe { served::inputs(&*call.request).endpoint.family };
            if family != a.family || a.port == 0 {
                return None;
            }
        }
        _ => return None,
    }
    Some(out)
}

#[expect(clippy::expect_used, reason = "a live call or handle is registered")]
pub(super) fn reply(
    mut p: MutexGuard<'_, Port>,
    id: u64,
    tag: u64,
    w: [u64; 6],
    mut outcome: Outcome,
    sequence: std::ops::Range<u64>,
) -> Outcome {
    if deliver(&mut p, id, tag, w, &mut outcome, sequence) {
        // Requeue a receive whose entire batch failed ingress.
        p.free_staged(id);
        p.calls.get_mut(&id).expect("live UDP receive").taken = false;
        let next = p.next_id;
        p.next_id += 1;
        p.calls.reorder(&id, next);
        ready_servers(p);
    } else {
        let token = p.settle(id, outcome);
        drop(p);
        ready_all(token);
    }
    Outcome::default()
}

/// True when the receive must wait again because ingress discarded its entire batch.
#[expect(
    clippy::unwrap_used,
    reason = "a delivered address was checked on receipt"
)]
fn deliver(
    p: &mut Port,
    id: u64,
    tag: u64,
    w: [u64; 6],
    outcome: &mut Outcome,
    sequence: std::ops::Range<u64>,
) -> bool {
    let call = &p.calls[&id];
    // SAFETY: the reply was validated and the caller cannot collect until settlement.
    unsafe {
        let request = &*call.request;
        match tag {
            SOCKETS => {
                let mut keys = Vec::with_capacity(w[5] as usize);
                for (offset, seq) in (0..w[5]).zip(sequence) {
                    let server_id = w[0] + offset;
                    p.handles.insert(server_id, Handle::new(Kind::Udp));
                    keys.push(p.issue_key(server_id, seq));
                }
                served::deliver_address(request, address(w).unwrap(), keys);
            }
            R_ADDRESS => served::deliver_address(request, address(w).unwrap(), Vec::new()),
            PACKETS => {
                outcome.value =
                    served::deliver_receive(request, &call.staged_packets, &call.staged);
                // A try-receive never waits, so a batch ingress discarded settles as Ok(0).
                return outcome.value == 0 && call.words[0] == RECV;
            }
            _ => {}
        }
    }
    false
}

#[unsafe(export_name = "hirsel_rt_port_release_udp")]
#[expect(
    clippy::unwrap_used,
    reason = "a released UDP handle belongs to a net port"
)]
fn release_udp(provider: &Provider, key: u64, retirement: Retirement) {
    let port = net_port(provider).unwrap();
    let mut p = lock(port);
    // A withdrawn port forgot its keys and handles with their room.
    let Some(id) = p.keys.remove(&key) else {
        drop(p);
        drop(retirement);
        return;
    };
    if p.sealed {
        p.handles.remove(&id);
        p.used -= HANDLE_ROOM;
        drop(p);
        drop(retirement);
        return;
    }
    let stamp = p.next_id;
    p.next_id += 1;
    p.handles.get_mut(&id).unwrap().state = State::Released(stamp);
    p.udp_retired.insert(id, retirement);
    ready_servers(p);
}

/// # Safety
/// The server owns the typed port, call, and staged packet list.
#[unsafe(no_mangle)]
#[expect(clippy::unwrap_used, reason = "a live call or handle is registered")]
pub unsafe extern "C" fn hirsel_core_udp_fill_packets(
    context: *mut Context,
    served_key: u64,
    call_key: u64,
    packets: *const Buffer,
    _site: u64,
) -> Outcome {
    // SAFETY: as above. The port lock pins the unsettled caller.
    unsafe {
        let (port, id, state) = call_of(context, call_key);
        let (own, root) = files(context).registry.resolve(served_key);
        let mut p = lock(port);
        let call = &p.calls[&id];
        if own.state != state
            || root != p.root
            || call.finished
            || call.answer.is_some()
            || !matches!(call.words[0], RECV | TRY_RECV)
        {
            return Outcome::default();
        }
        let take = (call.words[3] as usize - call.staged_packets.len()).min((*packets).len);
        let needed = packet_charge(take);
        let available = p.room - p.used;
        if needed > available {
            return refused(needed, available);
        }
        p.used += needed;
        served::stage(
            &*packets,
            take,
            &mut p.calls.get_mut(&id).unwrap().staged_packets,
        );
        Outcome {
            value: take as u64,
            ..Outcome::default()
        }
    }
}
