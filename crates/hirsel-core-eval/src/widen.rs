use super::*;

impl Limit {
    pub(super) fn cap(&self) -> u64 {
        self.0.state.lock().unwrap().cap
    }

    pub(super) fn room(&self) -> u64 {
        let state = self.0.state.lock().unwrap();
        state.cap - state.used
    }

    pub(super) fn funder(&self) -> Option<Self> {
        let parent = self.0.state.lock().unwrap().parent.clone();
        parent.map(|parent| parent.find())
    }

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
    pub(super) fn widen(&mut self, cur: &Limit, i: usize, n: u64) -> Vec<u64> {
        let child = &self.host.children[i];
        if child.unit_owner.is_some() {
            self.event(CAPACITY, n, 0);
            return vec![0, 0];
        }
        if self.host.sched.tasks[i + 1].state == State::Ended {
            return vec![1, 0];
        }
        let own = child.own.clone();
        // Widened bytes return to the child's funder at exit, so they must come from within it and never from the child itself.
        if !own.funder().is_some_and(|funder| cur.within(&funder)) || cur.within(&own) {
            self.event(CAPACITY, n, 0);
            return vec![0, 0];
        }
        if let Err(room) = self.admit(cur, n) {
            return vec![0, room];
        }
        if n != 0 {
            let mut state = own.0.state.lock().unwrap();
            state.cap += n;
            state.used += n;
            drop(state);
            self.refund(own, n);
        }
        vec![1, 0]
    }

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
