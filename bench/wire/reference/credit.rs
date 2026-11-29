use crate::MAX_FRAME;
use crate::codec::{self, CallCredit, CallItem, Frame, WindowWant};

/// One session's call credit (RUNNER-SPEC §3 "Call credit"). The reference keeps the unspent
/// grant at the demand, capped at its admission slots, and tops it up as soon as credit is spent.
/// Its admission slots, not the credit, bound calls in flight.
pub(super) struct Credit {
    demand: WindowWant,
    pub granted: CallCredit,
    spent_calls: u64,
    spent_bytes: u64,
}

impl Credit {
    pub const EPOCH: u64 = 1;
    const CALLS: u64 = 1 + crate::Q as u64;
    const BYTES: u64 = (MAX_FRAME as u64) - codec::CALL_FRAME_HEADER_BYTES;

    fn well_formed(demand: WindowWant) -> bool {
        u64::from(demand.head_bytes) <= demand.byte_count
            && (demand.head_bytes == 0 || demand.calls > 0)
            && demand.calls <= codec::CALLS_MAX
    }
    pub fn open(demand: WindowWant) -> Option<Self> {
        let mut credit = Self {
            demand,
            granted: CallCredit::default(),
            spent_calls: 0,
            spent_bytes: 0,
        };
        Self::well_formed(demand).then(|| {
            credit.raise();
            credit
        })
    }
    /// Raise the cumulative grant to the target; returns whether it grew.
    fn raise(&mut self) -> bool {
        let share_calls = u64::from(self.demand.calls).min(Self::CALLS);
        let share_bytes = self.demand.byte_count.min(Self::BYTES);
        let target = CallCredit {
            calls: self.granted.calls.max(self.spent_calls + share_calls),
            byte_count: self.granted.byte_count.max(self.spent_bytes + share_bytes),
            share_calls: share_calls as u32,
            share_bytes,
        };
        let grew = target != self.granted;
        self.granted = target;
        grew
    }
    fn grant(&mut self) -> Option<Frame> {
        let grew = self.raise();
        grew.then_some(Frame::Credit(Self::EPOCH, self.granted))
    }
    /// A Window from the client: None closes the session, Some(None) changes no grant.
    pub fn window(
        &mut self,
        epoch: u64,
        demand: WindowWant,
        spent_calls: u64,
        spent_bytes: u64,
    ) -> Option<Option<Frame>> {
        if epoch != Self::EPOCH
            || !Self::well_formed(demand)
            || spent_calls > self.granted.calls
            || spent_bytes > self.granted.byte_count
        {
            return None;
        }
        self.demand = demand;
        self.spent_calls = self.spent_calls.max(spent_calls);
        self.spent_bytes = self.spent_bytes.max(spent_bytes);
        Some(self.grant())
    }
    /// Spend credit for a Call frame's items: None (overspent) closes the session.
    pub fn spend(&mut self, items: &[CallItem]) -> Option<Option<Frame>> {
        self.spent_calls += items.len() as u64;
        self.spent_bytes += items.iter().map(CallItem::credit_bytes).sum::<u64>();
        if self.spent_calls > self.granted.calls || self.spent_bytes > self.granted.byte_count {
            return None;
        }
        Some(self.grant())
    }
}
