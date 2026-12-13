use crate::{
    CORES_BASE, EvalCoresNode, Limit, Machine, Module, Report, State, Task, WorldInput, charge,
    cleanup, run_world,
};
use hirsel_core_ir::FuncId;
use hirsel_core_layout::TypeRef;

pub fn run_cores(m: &Module, f: FuncId, args: &[u64], limit: u64, cores: u32) -> Report {
    run_world(
        m,
        f,
        args,
        limit,
        WorldInput {
            cores: Some(cores),
            ..WorldInput::default()
        },
    )
    .0
}

impl Machine<'_> {
    pub(super) fn rt_cores_available(&self, handle: u64) -> Vec<u64> {
        let i = (handle - CORES_BASE) as usize;
        vec![u64::from(self.host.world.cores[i].available)]
    }

    pub(super) fn rt_cores_split(&mut self, cur: &Limit, handle: u64, n: u32) -> Vec<u64> {
        let parent = (handle - CORES_BASE) as usize;
        let avail = self.host.world.cores[parent].available;
        if avail < n {
            vec![0, u64::from(n), u64::from(avail)]
        } else if let Err(room) = self.admit(cur, charge::CORES_HANDLE) {
            vec![0, charge::CORES_HANDLE, room]
        } else {
            self.host.world.cores[parent].available = avail - n;
            let idx = self.host.world.cores.len() as u64;
            self.host.world.cores.push(EvalCoresNode {
                parent: Some(parent),
                available: n,
                alive: true,
                charge: Some((cur.clone(), charge::CORES_HANDLE)),
            });
            vec![CORES_BASE + idx, 0, 0]
        }
    }

    pub(super) fn drop_cores_handle(&mut self, at: u64) {
        let i = (self.load(at, 8) - CORES_BASE) as usize;
        let (parent, rem, charge) = {
            let node = &mut self.host.world.cores[i];
            node.alive = false;
            let rem = std::mem::replace(&mut node.available, 0);
            (node.parent, rem, node.charge.take())
        };
        if let Some((payer, bytes)) = charge {
            self.refund(payer, bytes);
        }
        if rem > 0
            && let Some(p) = parent
        {
            self.refund_cores_to_live_ancestor(p, rem);
        }
    }

    pub(super) fn refund_cores_to_live_ancestor(&mut self, start: usize, amount: u32) {
        let mut cur = Some(start);
        while let Some(idx) = cur {
            let node = &mut self.host.world.cores[idx];
            if node.alive {
                node.available = node
                    .available
                    .checked_add(amount)
                    .expect("cores budget overflow");
                return;
            }
            cur = node.parent;
        }
    }

    pub(super) fn child_end_taken(&mut self, child: usize) -> bool {
        if self.host.children[child].unit_owner.is_none() {
            return self.host.sched.tasks[child + 1].state == State::Ended;
        }
        if !self.host.children[child].end_taken {
            self.take_unit_notices();
        }
        self.host.children[child].end_taken
    }

    pub(super) fn settle_child(&mut self, i: usize, moved: u64) -> Vec<(Limit, u64)> {
        let c = &mut self.host.children[i];
        assert!(!c.joined, "task handle used twice");
        c.joined = true;
        let n = if c.unit_owner.is_some() {
            c.end_kept - moved
        } else {
            c.charge - c.n - charge::CAUSE_CELL
        };
        let l = c.limit.take().unwrap();
        let cells = std::mem::take(&mut c.cells);
        let primary = c.primary.take();
        let steps = c.steps.take();
        let cores_loan = c.cores_loan.take();
        self.refund(l, n);
        if let Some(lender) = cores_loan {
            self.refund_cores_to_live_ancestor(lender, 1);
        }
        if let Some(grant) = steps {
            self.settle_steps(grant);
        }
        if let Some(p) = primary {
            self.refund(p.limit, p.amount);
        }
        cells
    }

    pub(super) fn release_latest_holder(&mut self, t: &mut Task, node: u64, item: TypeRef) {
        let place = self.block(8, None, 0, None);
        self.put(place, &node.to_le_bytes());
        assert!(
            !self
                .clean(t, cleanup::CleanupWork::value(place, item))
                .expect("world cleanup"),
            "a shareable root's release failed"
        );
    }
}
