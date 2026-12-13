//! Independent FFI-13/14 equations for one entry. Inputs are exact engine
//! balances and a deterministic schedule, with no runtime or engine code.
use Boundary::*;
use Cause::*;

const G: u64 = 16_384;
const CAP: u64 = u64::MAX - 2;
const SLICE: u64 = 65_536;
const INTERVAL: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Boundary {
    Fuel,
    Import,
    Return,
    Trap,
    OutOfFuel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    OuterLimit,
    HostLimit,
    GuestTrap,
    FuelTrap,
    HostStop,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Protection {
    #[default]
    Open,
    Shield,
    Release,
    Cleanup,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OnSlice {
    #[default]
    Continue,
    Drain,
    Refund(u64),
    Cancel,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Entry {
    remaining: Option<u64>,
    u: u64,
    d: u64,
    armed: u64,
    host: u64,
    dispatches: u64,
    phase: u64,
    slices: u64,
    on_slice: OnSlice,
    sibling: u64,
    refusals: u64,
    countdown: u64,
    pending: bool,
    protection: Protection,
    observations: u64,
    cause: Option<Cause>,
    issued: bool,
    discarded: bool,
    published: bool,
    copied: bool,
}

impl Entry {
    fn start(remaining: Option<u64>, pending: bool, protection: Protection) -> Self {
        let mut e = Self {
            remaining,
            pending,
            protection,
            ..Self::default()
        };
        if e.checkpoint() {
            e.issued = true;
            e.arm(u64::MAX);
        }
        e
    }

    fn bounded(steps: u64) -> Self {
        Self::start(Some(steps), false, Protection::Open)
    }

    fn stop(&mut self, cause: Cause) {
        self.cause.get_or_insert(cause);
        self.discarded = self.issued;
    }

    fn checkpoint(&mut self) -> bool {
        if self.cause.is_none() && self.pending && self.protection == Protection::Open {
            self.pending = false;
            self.observations += 1;
            self.stop(Cancelled);
        }
        self.cause.is_none()
    }

    fn arm(&mut self, left: u64) {
        self.armed = match self.remaining {
            None => left,
            Some(r) => {
                let p = 16 * u128::from(self.d) - u128::from(self.u);
                assert!(p < 16);
                1 + (16 * u128::from(r) + p).min(u128::from(CAP - self.u)) as u64
            }
        };
    }

    // A scheduled sibling can drain all shared credit at the very first
    // slice, including one in the middle of settling a single bulk debit.
    fn debit(&mut self, n: u64, site: Cause) -> u64 {
        let Some(r) = self.remaining else { return n };
        let mut paid = n.min(r);
        if self.on_slice == OnSlice::Drain {
            paid = paid.min(SLICE - self.phase);
        }
        self.remaining = Some(r - paid);
        let total = u128::from(self.phase) + u128::from(paid);
        self.slices += (total / u128::from(SLICE)) as u64;
        self.phase = (total % u128::from(SLICE)) as u64;
        if total >= u128::from(SLICE) {
            match std::mem::take(&mut self.on_slice) {
                OnSlice::Continue => {}
                OnSlice::Cancel => self.pending = true,
                OnSlice::Refund(residual) => self.remaining = Some(r - paid + residual),
                OnSlice::Drain => {
                    self.sibling += r - paid;
                    self.remaining = Some(0);
                }
            }
        }
        if paid < n {
            self.refusals += 1;
            self.stop(site);
        }
        paid
    }

    fn exhaust(&mut self) {
        if let Some(r) = self.remaining {
            self.debit(r, OuterLimit);
            if self.cause.is_none() {
                self.debit(1, OuterLimit);
            }
        } else {
            self.stop(FuelTrap);
        }
    }

    fn settle(&mut self, boundary: Boundary, left: u64) {
        if self.cause.is_some() {
            return;
        }
        assert!(left <= self.armed);
        if boundary == OutOfFuel
            || (left == 0 && (self.remaining.is_some() || matches!(boundary, Fuel | Import)))
        {
            self.exhaust();
            return;
        }
        self.u += self.armed - left;
        self.armed = left;
        if boundary == Trap {
            let due = self.u.saturating_add(G).div_ceil(16) - self.d;
            self.stop(GuestTrap);
            self.d += self.debit(due.min(self.remaining.unwrap_or(due)), OuterLimit);
            return;
        }
        let due = self.u.div_ceil(16) - self.d;
        self.d += self.debit(due, OuterLimit);
        if !self.checkpoint() {
            return;
        }
        match boundary {
            Fuel => self.arm(left),
            Import => {
                self.countdown = INTERVAL;
                self.work(1);
                if self.cause.is_none() {
                    self.dispatches += 1;
                }
            }
            Return => {
                self.published = true;
                self.copied = true;
            }
            Trap | OutOfFuel => unreachable!("both trap paths returned before settlement"),
        }
    }

    fn work(&mut self, mut n: u64) {
        while n > 0 && self.cause.is_none() {
            assert!(self.countdown > 0);
            let chunk = n.min(self.countdown);
            let paid = self.debit(chunk, HostLimit);
            self.host += paid;
            self.countdown -= paid;
            n -= paid;
            if self.countdown == 0 {
                self.checkpoint();
                self.countdown = INTERVAL;
            }
        }
    }

    fn reply(&mut self) {
        if self.checkpoint() {
            self.arm(self.armed);
        }
    }

    // A checked bulk instruction may not consume the bounded sentinel.
    fn bulk(&mut self, cost: u64) -> bool {
        if self.cause.is_some() {
            return false;
        }
        if cost >= self.armed {
            self.exhaust();
            return false;
        }
        self.settle(Fuel, self.armed - cost);
        self.cause.is_none()
    }
}

#[test]
fn step_conservation() {
    for fuel in [0, 1, 15, 16, 17, G - 1, G, G + 1, 5 * G + 7] {
        let steps = (fuel + 15) / 16;
        for r in steps.saturating_sub(1)..=steps + 1 {
            let mut e = Entry::bounded(r);
            e.settle(Fuel, e.armed.saturating_sub(fuel));
            e.settle(Return, e.armed);
            assert_eq!(e.remaining, Some(r.saturating_sub(steps)));
            assert_eq!(e.cause, (r < steps).then_some(OuterLimit));
            assert_eq!((e.published, e.copied), (r >= steps, r >= steps));
            if r >= steps {
                assert_eq!((e.u, e.d, e.armed), (fuel, steps, 16 * r + 1 - fuel));
            }
        }
    }
}

fn five_steps() -> Entry {
    let mut e = Entry::bounded(5);
    assert_eq!(e.armed, 81);
    e.settle(Import, 74);
    assert_eq!((e.u, e.d, 16 * e.d - e.u), (7, 1, 9));
    e.work(1);
    assert_eq!((e.host, e.remaining), (2, Some(2)));
    e
}

#[test]
fn five_step_rearm_and_sentinel() {
    for drain in [false, true] {
        for more in [9, 10] {
            let mut e = five_steps();
            if drain {
                e.remaining = Some(0);
            }
            e.reply();
            assert_eq!(e.armed, if drain { 10 } else { 42 });
            e.settle(Return, e.armed - more);
            let exhausted = drain && more == 10;
            assert_eq!(e.cause, exhausted.then_some(OuterLimit));
            assert_eq!((e.published, e.copied), (!exhausted, !exhausted));
            assert_eq!(e.refusals, u64::from(exhausted));
            assert_eq!(
                e.remaining,
                Some(if drain { 0 } else { 2 - u64::from(more == 10) })
            );
        }
    }
}

#[test]
fn tiny_imports_share_one_rounded_step() {
    for r in [16, 17, 18] {
        let mut e = Entry::bounded(r);
        for _ in 0..16 {
            e.settle(Import, e.armed - 1);
            e.reply();
        }
        e.settle(Return, e.armed);
        assert_eq!((e.u, e.d, e.dispatches), (16, 1, (r - 1).min(16)));
        assert_eq!(e.cause, (r == 16).then_some(HostLimit));
        assert_eq!(e.remaining, Some(r.saturating_sub(17)));
        assert_eq!(e.published, r >= 17);
    }
}

#[test]
fn representability_and_unbounded_resume() {
    let mut e = Entry::bounded(u64::MAX);
    assert_eq!(e.armed, u64::MAX - 1);
    e.settle(Import, 2);
    e.reply();
    assert_eq!((e.u, e.armed), (CAP - 1, 2));
    e.settle(Fuel, 1);
    assert_eq!((e.u, e.armed), (CAP, 1));
    e.settle(Return, 0);
    assert_eq!(
        (e.remaining, e.refusals, e.cause),
        (Some(0), 1, Some(OuterLimit))
    );

    let mut e = Entry::start(None, false, Protection::Open);
    assert_eq!(e.armed, u64::MAX);
    e.settle(Import, 4);
    e.work(2048);
    e.reply();
    assert_eq!(e.armed, 4);
    e.settle(Fuel, 1);
    assert_eq!(e.armed, 1);
    e.settle(Import, 0);
    assert_eq!(
        (e.cause, e.remaining, e.slices, e.dispatches),
        (Some(FuelTrap), None, 0, 1)
    );
}

#[test]
fn trap_rounds_cumulative_fuel_once_and_host_stop_adds_nothing() {
    let mut e = Entry::bounded(2000);
    e.settle(Import, e.armed - 7);
    e.reply();
    e.settle(Trap, e.armed - 9);
    assert_eq!(
        (e.cause, e.remaining),
        (Some(GuestTrap), Some(2000 - 1025 - 1))
    );
    let mut e = five_steps();
    e.reply();
    e.settle(Trap, 1);
    assert_eq!(
        (e.remaining, e.cause, e.refusals),
        (Some(0), Some(GuestTrap), 0)
    );
    for end in [Trap, Return, Fuel, Import, OutOfFuel] {
        let mut e = five_steps();
        e.reply();
        e.settle(end, 0);
        assert_eq!(
            (e.cause, e.refusals, e.dispatches),
            (Some(OuterLimit), 1, 1)
        );
    }
    let mut e = five_steps();
    e.stop(HostStop);
    e.reply();
    e.settle(Trap, 0);
    assert_eq!(
        (e.cause, e.remaining, e.refusals),
        (Some(HostStop), Some(2), 0)
    );
}

#[test]
fn shared_resume() {
    for host in [false, true] {
        let mut e = Entry::bounded(4096);
        e.phase = SLICE - if host { 1026 } else { 1024 };
        e.on_slice = OnSlice::Drain;
        if host {
            e.settle(Import, e.armed - G);
            e.work(1);
            e.reply();
        } else {
            e.settle(Fuel, e.armed - G);
        }
        assert_eq!((e.slices, e.remaining, e.armed), (1, Some(0), 1));
        assert_eq!(e.sibling + e.d + e.host, 4096);
        assert!(!e.bulk(2 * G));
        e.settle(Return, 1);
        assert_eq!(
            (e.cause, e.refusals, e.published),
            (Some(OuterLimit), 1, false)
        );
    }
}

#[test]
fn shared_drain_during_debit() {
    let mut e = Entry::bounded(6000);
    e.phase = SLICE - 100;
    e.on_slice = OnSlice::Drain;
    e.settle(Fuel, e.armed - 3 * G);
    assert_eq!(
        (e.d, e.sibling, e.refusals, e.cause),
        (100, 5900, 1, Some(OuterLimit))
    );
    let mut e = Entry::bounded(10);
    e.phase = SLICE - 4;
    e.on_slice = OnSlice::Drain;
    e.settle(Import, e.armed - 7);
    e.work(8);
    e.reply();
    assert_eq!(
        (e.host, e.sibling, e.cause, e.refusals),
        (3, 6, Some(HostLimit), 1)
    );
}

#[test]
fn nested_bound_and_separate_unit() {
    // Fund an inner bound from an outer 23 and grant half of 13 to a Unit.
    let outer = 23;
    let inner = 13;
    let grant = inner / 2;
    let mut helper = Entry::bounded(grant);
    let mut caller = Entry::bounded(inner - grant);
    helper.settle(Return, helper.armed - 32);
    assert_eq!(helper.remaining, Some(4));
    caller.phase = SLICE - 2;
    caller.on_slice = OnSlice::Drain;
    caller.settle(Import, caller.armed - 7);
    caller.reply();
    assert_eq!((caller.sibling, caller.armed), (5, 10));
    assert!(!caller.bulk(10));
    assert_eq!(caller.cause, Some(OuterLimit));
    // The helper residual is unavailable until join, even after helper exit.
    let returned = outer - inner + helper.remaining.unwrap();
    assert_eq!(
        returned + helper.d + caller.d + caller.host + caller.sibling,
        outer
    );

    // In a different schedule a sibling joins at a fuel checkpoint.
    let mut e = Entry::bounded(inner - grant);
    e.phase = SLICE - 6;
    e.on_slice = OnSlice::Refund(helper.remaining.unwrap());
    e.settle(Fuel, e.armed - 88);
    assert_eq!((e.d, e.remaining, e.armed), (6, Some(5), 89));
    assert!(e.bulk(88));
    assert_eq!(e.remaining, Some(0));
    assert_eq!(e.d + helper.d, inner);
}

#[test]
fn replay_cancellation_on_resumption() {
    // Identical charge sites with batched work or single backedge steps.
    fn run(chunk: u64) -> Entry {
        let mut e = Entry::bounded(4096);
        e.phase = SLICE - 1025;
        e.on_slice = OnSlice::Cancel;
        e.settle(Import, e.armed - 7);
        while e.cause.is_none() && e.host < 2048 {
            e.work(chunk);
        }
        e.reply();
        e.settle(Return, e.armed);
        e
    }
    let trace = run(1);
    assert_eq!((trace.slices, trace.host, trace.observations), (1, 1024, 1));
    assert_eq!(
        (trace.cause, trace.published, trace.copied),
        (Some(Cancelled), false, false)
    );
    assert_eq!(trace, run(4096));
}

#[test]
fn trap_saturates_and_bulk_settles_multiple_slices() {
    let mut e = Entry::bounded(u64::MAX);
    e.settle(Trap, 1);
    assert_eq!(e.d, 1 << 60);
    assert_eq!(e.remaining, Some(u64::MAX - (1 << 60)));
    let mut e = Entry::bounded(SLICE * 3);
    e.phase = SLICE - 1;
    assert!(e.bulk(2 * SLICE * 16 + 1));
    assert_eq!((e.slices, e.phase, e.d), (3, 0, 2 * SLICE + 1));
    assert_eq!(e.armed, SLICE * 16);
}

#[test]
fn cancellation_checkpoints() {
    let e = Entry::start(Some(3), true, Protection::Open);
    assert_eq!(
        (e.issued, e.discarded, e.observations, e.cause),
        (false, false, 1, Some(Cancelled))
    );
    for bound in [None, Some(4096)] {
        for point in [Fuel, Import, Return] {
            let mut e = Entry::start(bound, false, Protection::Open);
            e.pending = true;
            e.settle(point, e.armed - G);
            assert_eq!((e.d, e.dispatches, e.observations), (1024, 0, 1));
            assert_eq!(e.cause, Some(Cancelled));
            assert!(e.discarded && !e.pending && !e.published && !e.copied);
        }
    }
    let mut e = five_steps();
    e.pending = true;
    e.reply();
    e.settle(Return, 74);
    assert_eq!(
        (e.cause, e.observations, e.published, e.copied),
        (Some(Cancelled), 1, false, false)
    );
}

#[test]
fn callback_countdown_spans_work_and_backedges() {
    for bound in [None, Some(4096)] {
        let mut e = Entry::start(bound, false, Protection::Open);
        e.settle(Import, e.armed - 1);
        e.work(1024);
        e.pending = true;
        for _ in 0..1022 {
            e.work(1);
        }
        assert_eq!((e.host, e.cause), (2047, None));
        e.work(10_000);
        assert_eq!((e.host, e.slices, e.cause), (2048, 0, Some(Cancelled)));
        assert_eq!(e.remaining, bound.map(|r| r - 2049));
        e.reply();
        assert_eq!(e.observations, 1);
    }
}

#[test]
fn protection_and_prior_cause() {
    for protection in [Protection::Shield, Protection::Release, Protection::Cleanup] {
        let mut e = Entry::start(None, true, protection);
        e.settle(Import, e.armed - 7);
        e.work(3000);
        e.reply();
        assert!(e.pending && e.cause.is_none());
        e.protection = Protection::Open;
        e.settle(Return, e.armed);
        assert_eq!((e.cause, e.observations), (Some(Cancelled), 1));
        e.protection = Protection::Cleanup;
        e.pending = true;
        e.checkpoint();
        assert!(e.pending && e.observations == 1);
    }
    for (left, cause) in [(0, OuterLimit), (1, GuestTrap)] {
        let mut e = Entry::bounded(2);
        e.pending = true;
        e.settle(Trap, left);
        e.checkpoint();
        assert_eq!((e.cause, e.observations, e.pending), (Some(cause), 0, true));
    }
    let mut e = Entry::bounded(2);
    e.settle(Import, 33);
    e.pending = true;
    e.work(2);
    e.reply();
    assert_eq!((e.cause, e.host, e.refusals), (Some(HostLimit), 2, 1));
    assert!(e.pending);
}
