use super::*;

pub(super) struct Chan {
    pub(super) id: u64,
    pub(super) item: TypeRef,
    pub(super) cap: u64,
    pub(super) queue: VecDeque<Vec<u8>>,
    pub(super) senders: u64,
    pub(super) receiver: End,
    pub(super) charge: u64,
    pub(super) limit: Option<Limit>,
}
/// While `Cleaning`, queued Senders must not drop the channel before receiver cleanup finishes.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum End {
    Open,
    Cleaning,
    Gone,
}
impl Machine<'_> {
    pub(super) fn take(&mut self, i: usize, dest: u64) -> bool {
        let Some(bytes) = self.host.chans[i].queue.pop_front() else {
            return false;
        };
        self.put(dest, &bytes);
        self.event(RECEIVE, self.chan_id(i), 0);
        self.wake(Condition::Send(i));
        true
    }
    pub(super) fn publish(&mut self, i: usize, value: u64, item: TypeId) -> u64 {
        if self.host.chans[i].receiver != End::Open {
            return 2;
        }
        if self.host.chans[i].queue.len() as u64 == self.host.chans[i].cap {
            return 1;
        }
        let n = self.held(TypeRef(item.0)) as usize;
        let bytes = self.get(value, n).to_vec();
        self.host.chans[i].queue.push_back(bytes);
        self.event(PUBLISH, self.chan_id(i), 0);
        self.wake(Condition::Receive(i));
        0
    }
    pub(super) fn chan_freed(&mut self, i: usize) {
        let c = &mut self.host.chans[i];
        if c.senders == 0 && c.receiver == End::Gone {
            let (l, n) = (c.limit.take().unwrap(), c.charge);
            self.refund(l, n);
        }
    }
}
