//! A port's calls: bodies in reusable slots, ordered by id over slot indices,
//! so issuing, requeueing and forgetting a call moves an index, not its body.
use super::{Mutex, Outcome, Port, Request, call_until, lock, retire_deadline};
use std::collections::BTreeMap;

pub(super) struct PortCall {
    /// The caller's operation; 0 for a Released notice, which has none.
    pub(super) token: u64,
    /// The caller's request, pinned until the caller collects the outcome
    /// or its abort settles the call; read only while the call is unsettled.
    pub(super) request: *mut Request,
    /// A tape adapter restores its own handle after issue. Settlement keeps
    /// the provider-local handle even with the caller parked on the tape.
    pub(super) source_handle: u64,
    /// The call's `Op` as scalars, copied at issue: tag, then fields.
    pub(super) words: [u64; 11],
    pub(super) taken: bool,
    /// The server holds this call's `Call`.
    pub(super) held: bool,
    /// The reply, `Call` drop or seal that settled it, not yet collected.
    pub(super) answer: Option<hirsel_rt_kernel::provider::Outcome>,
    /// The caller collected the answer, or its abort settled the call.
    pub(super) finished: bool,
    /// Reply bytes `fill` staged in the room.
    pub(super) staged: Vec<u8>,
    pub(super) staged_packets: Vec<hirsel_core_net::udp::Packet>,
    /// A SendSecret's Secrets, narrowed to the stream's name at issue.
    pub(super) secret: Option<Vec<hirsel_rt_host::secret::Secret>>,
}

/// The order of calls and Released notices is their ids, the stamps the
/// port issues; `order` is its one owner.
#[derive(Default)]
pub(super) struct Calls {
    order: BTreeMap<u64, u32>,
    slots: Vec<Option<PortCall>>,
    free: Vec<u32>,
}

impl Calls {
    pub(super) fn get(&self, id: &u64) -> Option<&PortCall> {
        self.slots[*self.order.get(id)? as usize].as_ref()
    }

    pub(super) fn get_mut(&mut self, id: &u64) -> Option<&mut PortCall> {
        self.slots[*self.order.get(id)? as usize].as_mut()
    }

    /// Issue `call` under the new id `id`.
    #[expect(clippy::expect_used, reason = "port calls fit u32 slots")]
    pub(super) fn insert(&mut self, id: u64, call: PortCall) {
        let slot = match self.free.pop() {
            Some(slot) => {
                self.slots[slot as usize] = Some(call);
                slot
            }
            None => {
                self.slots.push(Some(call));
                u32::try_from(self.slots.len() - 1).expect("port calls fit u32 slots")
            }
        };
        let previous = self.order.insert(id, slot);
        debug_assert!(previous.is_none(), "call ids are issued once");
    }

    /// Forget call `id`, dropping its body in place.
    pub(super) fn remove(&mut self, id: &u64) {
        if let Some(slot) = self.order.remove(id) {
            self.slots[slot as usize] = None;
            self.free.push(slot);
        }
    }

    /// Requeue call `id` as the newer call `to`, keeping its body.
    #[expect(clippy::expect_used, reason = "a live call or handle is registered")]
    pub(super) fn reorder(&mut self, id: &u64, to: u64) {
        let slot = self.order.remove(id).expect("live call");
        let previous = self.order.insert(to, slot);
        debug_assert!(previous.is_none(), "call ids are issued once");
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &u64> {
        self.order.keys()
    }

    /// Every call in id order.
    #[expect(clippy::expect_used, reason = "a live call or handle is registered")]
    pub(super) fn iter(&self) -> impl Iterator<Item = (&u64, &PortCall)> {
        self.order.iter().map(|(id, &slot)| {
            (
                id,
                self.slots[slot as usize].as_ref().expect("ordered slot"),
            )
        })
    }
}

impl std::ops::Index<&u64> for Calls {
    type Output = PortCall;
    #[expect(clippy::expect_used, reason = "a live call or handle is registered")]
    fn index(&self, id: &u64) -> &PortCall {
        self.get(id).expect("live call")
    }
}

/// A caller's resume or abort: collect the answer, or with `end` settle the
/// unanswered call with it: cancelled (status 1, which `deliver` records) or
/// timed out. A reply to a call settled so is Withdrawn.
/// # Safety
/// `request` is the caller's pinned request on this port.
pub(super) unsafe fn collect(
    port: &Mutex<Port>,
    request: &Request,
    token: u64,
    end: Option<Outcome>,
) -> Option<Outcome> {
    // SAFETY: the caller keeps the request pinned.
    unsafe { settle(port, request, token, end.is_some()) }.and_then(|answer| answer.or(end))
}

/// Outer None is a missing or pending call. An inner None means this
/// collection withdrew the call before its server committed an answer.
#[expect(clippy::expect_used, reason = "a live call or handle is registered")]
pub(super) unsafe fn settle(
    port: &Mutex<Port>,
    request: &Request,
    token: u64,
    withdraw: bool,
) -> Option<Option<Outcome>> {
    let mut port = lock(port);
    let id = port.by_token(token)?;
    let call = port.calls.get_mut(&id).expect("live call");
    let outcome = match (call.answer, withdraw) {
        (Some(answer), _) => Some(answer),
        (None, true) => {
            port.free_staged(id);
            port.closed_call(id);
            None
        }
        (None, false) => return None,
    };
    port.calls.get_mut(&id).expect("live call").finished = true;
    port.prune(id);
    let vocab = port.vocab;
    drop(port);
    // SAFETY: the call still pins its adapter and clock through delivery.
    unsafe { retire_deadline(call_until(vocab, request), token) };
    Some(outcome)
}
