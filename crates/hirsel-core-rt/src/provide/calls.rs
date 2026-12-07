//! A port's calls: bodies in reusable slots, ordered by id over slot indices,
//! so issuing, requeueing and forgetting a call moves an index, not its body.
use super::{Mutex, Outcome, Port, Request, call_until, lock, retire_deadline};
use std::{
    collections::{BTreeMap, BTreeSet},
    ptr,
};

pub(super) struct PortCall {
    /// The caller's operation; 0 for a Released notice, which has none.
    token: u64,
    /// The caller's request, pinned until the caller collects the outcome
    /// or its abort settles the call; read only while the call is unsettled.
    pub(super) request: *mut Request,
    /// A tape adapter restores its own handle after issue. Settlement keeps
    /// the provider-local handle even with the caller parked on the tape.
    pub(super) source_handle: u64,
    /// The call's `Op` as scalars, copied at issue: tag, then fields.
    pub(super) words: [u64; 11],
    taken: bool,
    /// The server holds this call's `Call`.
    pub(super) held: bool,
    /// The reply, `Call` drop or seal that settled it, not yet collected.
    answer: Option<hirsel_rt_kernel::provider::Outcome>,
    /// The caller collected the answer, or its abort settled the call.
    finished: bool,
    /// Reply bytes `fill` staged in the room.
    pub(super) staged: Vec<u8>,
    pub(super) staged_packets: Vec<hirsel_core_net::udp::Packet>,
    /// A SendSecret's Secrets, narrowed to the stream's name at issue.
    pub(super) secret: Option<Vec<hirsel_rt_host::secret::Secret>>,
}

impl PortCall {
    /// A caller's unsettled call, queued for the server.
    pub(super) fn new(
        token: u64,
        request: *mut Request,
        source_handle: u64,
        words: [u64; 11],
        secret: Option<Vec<hirsel_rt_host::secret::Secret>>,
    ) -> Self {
        Self {
            token,
            request,
            source_handle,
            words,
            taken: false,
            held: false,
            answer: None,
            finished: false,
            staged: Vec::new(),
            staged_packets: Vec::new(),
            secret,
        }
    }

    /// A Released notice the server has taken: a `Call` needing no reply.
    pub(super) fn notice(words: [u64; 11]) -> Self {
        Self {
            taken: true,
            held: true,
            finished: true,
            ..Self::new(0, ptr::null_mut(), 0, words, None)
        }
    }

    pub(super) fn token(&self) -> u64 {
        self.token
    }

    pub(super) fn taken(&self) -> bool {
        self.taken
    }

    pub(super) fn answer(&self) -> Option<Outcome> {
        self.answer
    }

    pub(super) fn finished(&self) -> bool {
        self.finished
    }

    /// Answered, or collected or abandoned by its caller.
    pub(super) fn settled(&self) -> bool {
        self.finished || self.answer.is_some()
    }

    /// Waiting for the server to take it.
    fn queued(&self) -> bool {
        !self.taken && !self.settled()
    }

    /// Its caller can still collect it by token.
    fn open(&self) -> bool {
        self.token != 0 && !self.finished
    }
}

/// The order of calls and Released notices is their ids, the stamps the
/// port issues; `order` is its one owner. `queued` holds the ids of the
/// calls waiting for the server and `open` the `(token, id)` of those a
/// caller can still collect, so `next` and a caller's resume each pay a
/// lookup, not a walk over every call a busy port holds. Every change to a
/// call's token, taken, answer or finished goes through this type.
#[derive(Default)]
pub(super) struct Calls {
    order: BTreeMap<u64, u32>,
    slots: Vec<Option<PortCall>>,
    free: Vec<u32>,
    queued: BTreeSet<u64>,
    open: BTreeSet<(u64, u64)>,
}

impl Calls {
    pub(super) fn get(&self, id: &u64) -> Option<&PortCall> {
        self.slots[*self.order.get(id)? as usize].as_ref()
    }

    pub(super) fn get_mut(&mut self, id: &u64) -> Option<&mut PortCall> {
        self.slots[*self.order.get(id)? as usize].as_mut()
    }

    fn index(&mut self, id: u64, call: &PortCall) {
        if call.queued() {
            self.queued.insert(id);
        }
        if call.open() {
            self.open.insert((call.token, id));
        }
    }

    fn unindex(&mut self, id: u64, call: &PortCall) {
        self.queued.remove(&id);
        self.open.remove(&(call.token, id));
    }

    /// Change call `id`'s state; None when there is no such call.
    fn change<R>(&mut self, id: &u64, change: impl FnOnce(&mut PortCall) -> R) -> Option<R> {
        let slot = *self.order.get(id)? as usize;
        let mut call = self.slots[slot].take()?;
        self.unindex(*id, &call);
        let result = change(&mut call);
        self.index(*id, &call);
        self.slots[slot] = Some(call);
        Some(result)
    }

    /// Issue `call` under the new id `id`.
    #[expect(clippy::expect_used, reason = "port calls fit u32 slots")]
    pub(super) fn insert(&mut self, id: u64, call: PortCall) {
        self.index(id, &call);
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
            if let Some(call) = self.slots[slot as usize].take() {
                self.unindex(*id, &call);
            }
            self.free.push(slot);
        }
    }

    /// The server takes queued call `id`, and holds its `Call`.
    pub(super) fn take(&mut self, id: &u64) -> Option<&mut PortCall> {
        self.change(id, |call| {
            call.taken = true;
            call.held = true;
        })?;
        self.get_mut(id)
    }

    /// Requeue taken call `id` as the newer call `to`, keeping its body.
    #[expect(clippy::expect_used, reason = "a live call or handle is registered")]
    pub(super) fn requeue(&mut self, id: &u64, to: u64) {
        self.change(id, |call| call.taken = false)
            .expect("live call");
        let slot = self.order.remove(id).expect("live call");
        let previous = self.order.insert(to, slot);
        debug_assert!(previous.is_none(), "call ids are issued once");
        if self.queued.remove(id) {
            self.queued.insert(to);
        }
        if let Some(call) = self.slots[slot as usize].as_ref()
            && self.open.remove(&(call.token, *id))
        {
            self.open.insert((call.token, to));
        }
    }

    /// Record call `id`'s answer for its caller to collect.
    pub(super) fn answer(&mut self, id: &u64, outcome: Outcome) {
        self.change(id, |call| call.answer = Some(outcome));
    }

    /// Call `id`'s caller collected its answer, or its abort settled it.
    pub(super) fn finish(&mut self, id: &u64) {
        self.change(id, |call| call.finished = true);
    }

    /// The oldest call waiting for the server.
    pub(super) fn first_queued(&self) -> Option<u64> {
        let first = self.queued.first().copied();
        #[cfg(test)]
        assert_eq!(
            first,
            self.iter().find(|(_, c)| c.queued()).map(|(&id, _)| id),
            "the queue index names exactly the queued calls"
        );
        first
    }

    /// The oldest call `token`'s caller can still collect.
    pub(super) fn by_token(&self, token: u64) -> Option<u64> {
        let found = (token != 0)
            .then(|| self.open.range((token, 0)..=(token, u64::MAX)).next())
            .flatten()
            .map(|&(_, id)| id);
        #[cfg(test)]
        assert_eq!(
            found,
            self.iter()
                .find(|(_, c)| c.token == token && c.open())
                .map(|(&id, _)| id),
            "the token index names exactly the open calls"
        );
        found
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
    port.calls.finish(&id);
    port.prune(id);
    let vocab = port.vocab;
    drop(port);
    // SAFETY: the call still pins its adapter and clock through delivery.
    unsafe { retire_deadline(call_until(vocab, request), token) };
    Some(outcome)
}
