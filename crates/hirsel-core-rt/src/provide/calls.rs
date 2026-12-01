//! A port's calls: bodies in reusable slots, ordered by id over slot indices,
//! so issuing, requeueing and forgetting a call moves an index, not its body.
use super::Request;
use std::collections::BTreeMap;

pub(super) struct PortCall {
    /// The caller's operation; 0 for a Released notice, which has none.
    pub(super) token: u64,
    /// The caller's request, pinned until the caller collects the outcome
    /// or its abort settles the call; read only while the call is unsettled.
    pub(super) request: *mut Request,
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
    pub(super) fn reorder(&mut self, id: &u64, to: u64) {
        let slot = self.order.remove(id).expect("live call");
        let previous = self.order.insert(to, slot);
        debug_assert!(previous.is_none(), "call ids are issued once");
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &u64> {
        self.order.keys()
    }

    /// Every call in id order.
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
    fn index(&self, id: &u64) -> &PortCall {
        self.get(id).expect("live call")
    }
}
