//! A provided clock owns pending deadlines. A waiting task retains the arm
//! that withdraws its unique token before its next wait.
use crate::{provider::Provider, readiness::Readies};

use std::collections::BTreeMap;

#[derive(Default)]
pub struct Arms(BTreeMap<(u64, u64), Delivery>);

struct Delivery {
    readies: Readies,
    token: u64,
}

impl Arms {
    pub fn first(&self) -> Option<(u64, u64)> {
        self.0.first_key_value().map(|(&key, _)| key)
    }

    pub fn insert(&mut self, key: (u64, u64), target: &Readies, token: u64) {
        self.0.insert(
            key,
            Delivery {
                readies: target.clone(),
                token,
            },
        );
    }

    #[expect(clippy::unwrap_used, reason = "callers fire a pending entry")]
    pub fn pop_first(&mut self) -> (Readies, u64) {
        let (_, target) = self.0.pop_first().unwrap();
        (target.readies, target.token)
    }

    #[expect(clippy::unwrap_used, reason = "callers fire a pending entry")]
    pub fn fire_first(&mut self) {
        let (readies, token) = self.pop_first();
        readies.push(token);
    }

    pub fn retire(&mut self, key: (u64, u64), readies: &Readies, token: u64) {
        // A retired clock cell can already have a newer generation's arm at
        // this same deadline and sequence. A process-wide token is never reused.
        if let std::collections::btree_map::Entry::Occupied(entry) = self.0.entry(key)
            && entry.get().token == token
        {
            entry.remove();
        } else {
            readies.withdraw(token);
        }
    }
}

type Retire = unsafe fn(*const (), (u64, u64), u64, &Readies);

pub struct Arm {
    cell: *const (),
    key: (u64, u64),
    pub token: u64,
    retire: Retire,
}

impl Arm {
    pub fn new(cell: *const (), key: (u64, u64), token: u64, retire: Retire) -> Self {
        Self {
            cell,
            key,
            token,
            retire,
        }
    }

    /// # Safety
    /// The running task still owns this arm and pins the clock passed to `new`.
    pub unsafe fn retire(self, readies: &Readies) {
        // SAFETY: the clock owner supplied the operation when it armed the wait.
        unsafe { (self.retire)(self.cell, self.key, self.token, readies) };
    }
}

/// A provided clock pinned by a live run's capability registry, and the
/// generation the deadline's designation carries: its cell, its provider
/// state and that generation.
#[derive(Clone, Copy)]
pub struct ChannelClock(pub *const (), pub *mut u8, pub u64);

unsafe extern "Rust" {
    /// The provided clock `provider` designates, if it is one.
    /// # Safety
    /// The provider is live and belongs to a Clock capability.
    #[link_name = "hirsel_rt_channel_clock_of"]
    pub unsafe fn of(provider: &Provider, handle: u64) -> Option<ChannelClock>;
    /// Register a keyed wake, or return None when its deadline already passed.
    /// # Safety
    /// The waiting task owns this arm and the run pins this clock.
    #[link_name = "hirsel_rt_channel_clock_arm"]
    pub unsafe fn arm(
        clock: ChannelClock,
        at: u64,
        observed: bool,
        readies: &Readies,
        token: u64,
    ) -> Option<Arm>;
}
