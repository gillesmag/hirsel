//! FFI-13. One entry, irrespective of how often the fiber parks.
pub(super) const GRANULE: u64 = 16_384;
const CAP: u64 = u64::MAX - 2;
const RATE: u64 = 16;

#[derive(Debug)]
pub(super) struct Ledger {
    pub armed: u64,
    pub bounded: bool,
    used: u64,
    paid: u64,
}

impl Ledger {
    pub fn new(remaining: Option<u64>) -> Self {
        let mut ledger = Self {
            armed: u64::MAX,
            bounded: remaining.is_some(),
            used: 0,
            paid: 0,
        };
        ledger.resume(remaining);
        ledger
    }

    // Some(0) is distinct from an unbounded normal return at zero.
    pub fn exhausted(&self, left: u64, handoff: bool) -> bool {
        left == 0 && (self.bounded || handoff)
    }

    // On refusal the entire ledger is retired. Never retry a partial debit.
    pub fn settle(&mut self, left: u64, trap: bool) -> Option<u64> {
        self.used = self.used.checked_add(self.armed.checked_sub(left)?)?;
        self.armed = left;
        let total = if trap {
            self.used.saturating_add(GRANULE)
        } else {
            self.used
        };
        let steps = total.div_ceil(RATE);
        let debit = steps.checked_sub(self.paid)?;
        self.paid = steps;
        Some(debit)
    }

    pub fn resume(&mut self, remaining: Option<u64>) -> u64 {
        if let Some(steps) = remaining {
            // Products are at most 68 bits. A settled ledger pays ceil(U/16).
            let credit = u128::from(self.paid) * 16 - u128::from(self.used);
            let grant = u128::from(steps) * 16 + credit;
            self.armed = 1 + grant.min(u128::from(CAP - self.used)) as u64;
        }
        self.armed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_conservation() {
        for fuel in [
            0,
            1,
            15,
            16,
            17,
            GRANULE - 1,
            GRANULE,
            GRANULE + 1,
            5 * GRANULE + 7,
            2 * 65536 * 16 + 1,
        ] {
            let need = fuel.div_ceil(16);
            for r in need.saturating_sub(1)..=need + 1 {
                let mut m = Ledger::new(Some(r));
                let left = m.armed.saturating_sub(fuel);
                assert_eq!(m.exhausted(left, false), r < need);
                if r >= need {
                    assert_eq!(m.settle(left, false), Some(need));
                    assert_eq!(m.resume(Some(r - need)), left);
                }
            }
        }
        let mut m = Ledger::new(Some(17));
        for n in 1..=16 {
            assert_eq!(m.settle(m.armed - 1, false), Some(u64::from(n == 1)));
            m.resume(Some(16 - n));
        }
        assert_eq!((m.used, m.paid, m.armed), (16, 1, 1));
    }

    #[test]
    fn shared_resume() {
        for r in [0, 2] {
            for more in [9, 10] {
                let mut m = Ledger::new(Some(5));
                assert_eq!(m.armed, 81);
                assert_eq!(m.settle(74, false), Some(1));
                assert_eq!(m.resume(Some(r)), if r == 0 { 10 } else { 42 });
                let left = m.armed - more;
                assert_eq!(m.exhausted(left, false), r == 0 && more == 10);
                if left != 0 {
                    assert_eq!(m.settle(left, false), Some(u64::from(more == 10)));
                }
            }
        }
        let mut m = Ledger::new(Some(7));
        assert_eq!(m.settle(25, false), Some(6));
        assert_eq!(m.resume(Some(5)), 89);
        assert_eq!(m.settle(1, false), Some(5));
    }

    #[test]
    fn caps_and_traps() {
        let mut m = Ledger::new(Some(u64::MAX));
        assert_eq!(m.armed, u64::MAX - 1);
        assert_eq!(m.settle(2, false), Some(1 << 60));
        assert_eq!(m.resume(Some(u64::MAX)), 2);
        assert_eq!(m.settle(1, true), Some(0));
        let mut m = Ledger::new(None);
        assert_eq!(m.settle(4, false), Some(1 << 60));
        assert_eq!(m.resume(None), 4);
        assert!(m.exhausted(0, true));
        assert!(!m.exhausted(0, false));
        let mut m = Ledger::new(Some(2000));
        assert_eq!(m.settle(m.armed - 7, false), Some(1));
        m.resume(Some(1998));
        assert_eq!(m.settle(m.armed - 9, true), Some(1024));
    }
}
