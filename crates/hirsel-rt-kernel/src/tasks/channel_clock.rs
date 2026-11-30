//! Virtual clocks keep intrusive arms in each waiting task's timer slot.
//! Expiry publishes the arm's unique token to the ordinary ready inbox.
use crate::{provider::Provider, readiness::Readies};
use std::ptr;

pub struct Arm {
    next: *mut Arm,
    at: u64,
    sequence: u64,
    token: u64,
    readies: *const Readies,
}

impl Arm {
    /// An arm outside every list: `token` is readied on `readies` at `at`.
    pub fn new(at: u64, token: u64, readies: *const Readies) -> Self {
        Self {
            next: ptr::null_mut(),
            at,
            sequence: 0,
            token,
            readies,
        }
    }

    pub fn token(&self) -> u64 {
        self.token
    }
}

pub type Link = *mut Arm;

#[derive(Default)]
pub struct Arms(Link);

// SAFETY: the clock mutex owns the links. A parked task pins its own arm and
// its scheduler until the task takes the same lock to retire it.
unsafe impl Send for Arms {}

impl Arms {
    pub fn first(&self) -> Option<(u64, u64)> {
        // SAFETY: the clock lock pins the list.
        unsafe { self.0.as_ref().map(|arm| (arm.at, arm.sequence)) }
    }

    /// # Safety
    /// The clock lock is held and the given arm has just been initialized.
    pub unsafe fn insert(&mut self, arm: Link, sequence: u64) {
        // SAFETY: the clock lock controls these links and the new arm is private.
        unsafe {
            (*arm).sequence = sequence;
            let mut link = &raw mut self.0;
            while !(*link).is_null() && (**link).at <= (*arm).at {
                link = &raw mut (**link).next;
            }
            (*arm).next = *link;
            *link = arm;
        }
    }

    /// # Safety
    /// The clock lock pins all these arms, including the nonempty head.
    pub unsafe fn fire_first(&mut self) {
        // SAFETY: readiness is posted before the arm can be retired.
        unsafe {
            let arm = self.0;
            self.0 = (*arm).next;
            (&*(*arm).readies).push((*arm).token);
        }
    }

    /// # Safety
    /// The clock lock is held and the running task still owns this arm.
    pub unsafe fn retire(&mut self, arm: Link) {
        // SAFETY: the clock lock guards all chain edits. Once the arm is out
        // of the chain the clock can no longer publish this token.
        unsafe {
            let mut link = &raw mut self.0;
            while !(*link).is_null() {
                if *link == arm {
                    *link = (*arm).next;
                    return;
                }
                link = &raw mut (**link).next;
            }
            (&*(*arm).readies).posted.withdraw((*arm).token);
        }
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
    /// Register `arm` at `at`. False means the deadline has already passed
    /// and nothing was registered.
    /// # Safety
    /// The waiting task owns this arm and the run pins this clock.
    #[link_name = "hirsel_rt_channel_clock_arm"]
    pub unsafe fn arm(clock: ChannelClock, arm: Link, at: u64, observed: bool) -> bool;
    /// # Safety
    /// The running task still owns the arm and pins this clock.
    #[link_name = "hirsel_rt_channel_clock_retire"]
    pub unsafe fn retire(clock: ChannelClock, arm: Link);
}
