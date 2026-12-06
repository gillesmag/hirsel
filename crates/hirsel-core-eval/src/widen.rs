//! MEM-19's two live limit changes, as the native kernel makes them
//! (`hirsel-rt-kernel/src/funding/widen.rs`): the same refusals, the same
//! CAPACITY and REFUND events, in the same order.
use super::*;

impl Limit {
    /// Its cap as it now stands.
    pub(super) fn cap(&self) -> u64 {
        self.0.state.lock().unwrap().cap
    }

    /// What it can still admit.
    pub(super) fn room(&self) -> u64 {
        let state = self.0.state.lock().unwrap();
        state.cap - state.used
    }

    /// The limit it was reserved from, as that limit now stands.
    pub(super) fn funder(&self) -> Option<Self> {
        let parent = self.0.state.lock().unwrap().parent.clone();
        parent.map(|parent| parent.find())
    }

    /// Whether this limit, as it now stands, is `funder` or was reserved from it
    /// at any depth.
    pub(super) fn within(&self, funder: &Self) -> bool {
        let mut limit = Some(self.find());
        while let Some(l) = limit {
            if Arc::ptr_eq(&l.0, &funder.0) {
                return true;
            }
            limit = l.funder();
        }
        false
    }
}

impl Machine<'_> {
    /// `task.widen`: `cur`, the holder's current limit, pays `n` and child `i`'s
    /// own limit grows by `n`, as room its owner sees at its next event. Returns
    /// the row: admitted, then the refusal's room.
    pub(super) fn widen(&mut self, cur: &Limit, i: usize, n: u64) -> Vec<u64> {
        let child = &self.host.children[i];
        // A helper's own limit is its Unit's root, which no limit here funded.
        if child.unit_owner.is_some() {
            self.event(CAPACITY, n, 0);
            return vec![0, 0];
        }
        if self.host.sched.tasks[i + 1].state == State::Ended {
            return vec![1, 0];
        }
        let own = child.own.clone();
        // The child's funder takes the widened bytes back at its end, so they
        // come from within it, and never from inside the child's own limit.
        if !own.funder().is_some_and(|funder| cur.within(&funder)) || cur.within(&own) {
            self.event(CAPACITY, n, 0);
            return vec![0, 0];
        }
        if let Err(room) = self.admit(cur, n) {
            return vec![0, room];
        }
        if n != 0 {
            // The capacity is the child's now; the room rides as a charge until
            // its refund drains.
            let mut state = own.0.state.lock().unwrap();
            state.cap += n;
            state.used += n;
            drop(state);
            self.refund(own, n);
        }
        vec![1, 0]
    }

    /// `task.give_back`: `own`, the running task's own limit, lowers by `n` of
    /// its room, which its funder (if any in this Unit) receives.
    pub(super) fn give_back(&mut self, own: &Limit, n: u64) -> Vec<u64> {
        let room = own.room();
        if room < n {
            self.event(CAPACITY, n, room);
            return vec![0, room];
        }
        own.0.state.lock().unwrap().cap -= n;
        if let Some(funder) = own.funder()
            && n != 0
        {
            self.refund(funder, n);
        }
        vec![1, 0]
    }
}
