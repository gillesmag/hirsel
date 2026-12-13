//! Refused steps latch an account exhausted; late credits still settle at close but cannot fund new steps.

use super::*;

#[derive(Default)]
pub(super) struct StepBook {
    next: u64,
    open: HashMap<u64, Account>,
    constant: Option<Account>,
    residuals: HashMap<u64, u64>,
}

struct Account {
    budget: u64,
    left: u64,
    parent: Option<u64>,
    interest: u32,
    exhausted: bool,
}

impl Account {
    fn available(&self) -> u64 {
        if self.exhausted { 0 } else { self.left }
    }
}

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn open_steps(&mut self, id: Option<u64>, left: u64, parent: Option<u64>) -> u64 {
        let book = &mut self.step_book;
        let id = id.unwrap_or_else(|| {
            book.next += 1;
            book.next
        });
        let account = Account {
            budget: left,
            left,
            parent,
            interest: 1,
            exhausted: false,
        };
        assert!(
            if id == pure::ROOT_STEPS {
                book.constant.replace(account)
            } else {
                book.open.insert(id, account)
            }
            .is_none(),
            "a step account reopened"
        );
        id
    }

    fn account(&mut self, id: u64) -> &mut Account {
        if id == pure::ROOT_STEPS {
            return self.step_book.constant.as_mut().expect("constant root");
        }
        self.step_book
            .open
            .get_mut(&id)
            .expect("an open step account")
    }

    pub(super) fn release_steps(&mut self, mut id: u64) {
        loop {
            let account = self.account(id);
            account.interest -= 1;
            if account.interest != 0 {
                return;
            }
            let account = if id == pure::ROOT_STEPS {
                self.step_book.constant.take()
            } else {
                self.step_book.open.remove(&id)
            }
            .unwrap();
            let Some(parent) = account.parent else {
                self.step_book.residuals.insert(id, account.left);
                return;
            };
            self.account(parent).left += account.left;
            id = parent;
        }
    }

    pub(super) fn take_steps(&mut self, t: &mut Task, mut count: u64) -> X<()> {
        self.host.admit_operation(PureOperation::Steps(count))?;
        while count != 0 {
            let Some(&StepBound { id }) = t.step_bounds.last() else {
                self.steps = self.steps.saturating_add(count);
                break;
            };
            let account = self.account(id);
            if account.available() == 0 {
                account.exhausted = true;
                let budget = account.budget;
                if id == pure::ROOT_STEPS {
                    return Err(Stop::Run(PureStop::OutOfTime));
                }
                let site = self.site(t);
                if self.observe_steps && self.step_refusal.is_none() {
                    self.step_refusal = site;
                }
                self.record(
                    t,
                    Cause {
                        kind: "OutOfTime",
                        message: [budget, id, 0],
                        site,
                        detail: Default::default(),
                    },
                );
                return Err(Stop::Chained);
            }
            let amount = count.min(account.left).min(65_536 - t.slice_steps);
            account.left -= amount;
            count -= amount;
            t.slice_steps += amount;
            self.steps = self.steps.saturating_add(amount);
            if t.slice_steps == 65_536 {
                t.slice_steps = 0;
                H::slice_end(self);
            }
        }
        Ok(())
    }

    pub(super) fn work_steps(&mut self, t: &mut Task, a: &[u64]) -> X<Vec<u64>> {
        let work = hirsel_core_ids::work_steps::Work::from_operands(a[1], a[2]);
        self.take_work(t, work, &a[..1])?;
        Ok(vec![])
    }

    pub(super) fn step_room(&mut self, t: &Task, count: u64) -> bool {
        let window = t.step_bounds.last().map_or(i64::MAX as u64, |bound| {
            self.account(bound.id)
                .available()
                .min(65_536 - t.slice_steps)
        });
        window > count && self.steps.checked_add(count).is_some()
    }

    pub(super) fn available_steps(&mut self, t: &Task) -> Option<u64> {
        t.step_bounds.last().map(|b| self.account(b.id).available())
    }

    pub(super) fn steps_left(&mut self, t: &Task) -> Option<u64> {
        let &StepBound { id } = t.step_bounds.last()?;
        Some(self.account(id).left)
    }

    pub(super) fn step_enter(&mut self, t: &mut Task, n: u64) -> X<bool> {
        self.host.admit_operation(PureOperation::Steps(n))?;
        let n = self.step_injection.take().unwrap_or(n);
        let parent = t.step_bounds.last().map(|b| b.id);
        if let Some(p) = parent {
            let account = self.account(p);
            if account.available() < n {
                if p == pure::ROOT_STEPS {
                    return Err(Stop::Run(PureStop::OutOfTime));
                }
                if self.observe_steps && self.step_refusal.is_none() {
                    self.step_refusal = self.site(t);
                }
                return Ok(false);
            }
        }
        self.push_step_scope(t, n, parent);
        Ok(true)
    }

    pub(super) fn step_enter_clamped(&mut self, t: &mut Task, maximum: u64) -> X<u64> {
        let maximum = self.step_injection.take().unwrap_or(maximum);
        let parent = t.step_bounds.last().map(|b| b.id);
        let n = parent.map_or(maximum, |p| maximum.min(self.account(p).available()));
        self.host.admit_operation(PureOperation::Steps(n))?;
        self.push_step_scope(t, n, parent);
        Ok(n)
    }

    fn push_step_scope(&mut self, t: &mut Task, n: u64, parent: Option<u64>) {
        if let Some(p) = parent {
            let account = self.account(p);
            account.left -= n;
            account.interest += 1;
        }
        let id = self.open_steps(None, n, parent);
        t.step_bounds.push(StepBound { id });
        if super::work_tally::enabled() {
            super::work_tally::open(id, n, self.instructions);
        }
    }

    pub(super) fn step_leave(&mut self, t: &mut Task) -> u64 {
        let StepBound { id } = t.step_bounds.pop().expect("an open step scope");
        if super::work_tally::enabled() {
            let left = self.account(id).left;
            super::work_tally::close(id, left, self.instructions);
        }
        self.release_steps(id);
        id
    }

    pub(super) fn step_catch(&mut self, t: &mut Task) -> (bool, u64) {
        let id = self.step_leave(t);
        let caught = !t.chain.is_empty()
            && t.chain
                .iter()
                .all(|c| c.kind == "OutOfTime" && c.message[1] == id);
        let site = self.site_word(t.chain.first().and_then(|c| c.site));
        if caught {
            t.chain.clear();
            let mut cells = std::mem::take(&mut t.cells).into_iter();
            if t.obligations.last().is_some_and(Option::is_none) {
                let (limit, amount) = cells.next().expect("a cause's prepaid cell");
                *t.obligations.last_mut().unwrap() = Some(Cell {
                    limit,
                    amount,
                    resource: t.obligations.len() > 1,
                });
            }
            for (limit, amount) in cells {
                self.refund(limit, amount);
            }
        }
        (caught, site)
    }

    pub(super) fn share_steps(&mut self, t: &Task) -> Vec<StepBound> {
        let Some(&StepBound { id }) = t.step_bounds.last() else {
            return Vec::new();
        };
        self.account(id).interest += 1;
        vec![StepBound { id }]
    }

    pub(super) fn grant_steps(&mut self, t: &Task) -> (Vec<StepBound>, Option<(u64, u64)>) {
        let Some(&StepBound { id: donor }) = t.step_bounds.last() else {
            return (Vec::new(), None);
        };
        let account = self.account(donor);
        let grant = account.available() / 2;
        account.left -= grant;
        account.interest += 1;
        let id = self.open_steps(None, grant, None);
        (vec![StepBound { id }], Some((donor, id)))
    }

    pub(super) fn settle_steps(&mut self, (donor, grant): (u64, u64)) {
        let residual = self
            .step_book
            .residuals
            .remove(&grant)
            .expect("a helper's step grant settled before it closed");
        self.account(donor).left += residual;
        self.release_steps(donor);
    }

    pub(super) fn end_steps(&mut self, t: &mut Task) {
        while !t.step_bounds.is_empty() {
            self.step_leave(t);
        }
    }
}
