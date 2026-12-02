//! Reusable fiber stacks for a dispatcher and its unit pool.
use crate::{
    fiber::Stack,
    retention::{Budget, RETENTION, Retained},
    run_stop::Stop,
};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Stack storage owned by the installed unit pool.
pub trait StackStock {
    fn take_task_stack(&self) -> Result<Stack, Stop>;
    fn put_task_stack(&self, stack: Stack);
}

/// The unit pool that shares stacks with a dispatcher's stock, named
/// statically by the scheduler that owns the stock.
pub trait PoolStacks {
    fn memory() -> Option<std::sync::Arc<dyn StackStock>>;
}

/// Idle stacks a worker's or run's spawns reuse.
pub struct Stock<P> {
    pool: std::marker::PhantomData<fn() -> P>,
    budget: &'static Budget,
    local: Option<Box<LocalStock>>,
}

/// Only a dispatcher without a Unit pool keeps stacks of its own.
#[derive(Default)]
struct LocalStock {
    kept: Vec<(Stack, Retained<'static>)>,
    // The prefix whose stack pages have already been returned during idle.
    cooled: usize,
    surplus: Vec<Stack>,
}

impl<P: PoolStacks> Default for Stock<P> {
    fn default() -> Self {
        Self::with_budget(&RETENTION)
    }
}

/// Surplus stacks held by every stock, so an idle worker with none skips the release.
static SURPLUS: AtomicUsize = AtomicUsize::new(0);

/// Whether some stock holds surplus stacks for an idle worker to release.
pub fn surplus() -> bool {
    SURPLUS.load(Relaxed) != 0
}

impl<P: PoolStacks> Stock<P> {
    pub fn with_budget(budget: &'static Budget) -> Self {
        Self {
            pool: std::marker::PhantomData,
            budget,
            local: None,
        }
    }

    #[cfg(feature = "unit-check")]
    pub fn counts(&self) -> (usize, usize) {
        self.local
            .as_ref()
            .map_or((0, 0), |local| (local.kept.len(), local.surplus.len()))
    }

    #[inline]
    pub fn try_take(&mut self) -> Result<Stack, Stop> {
        if let Some(memory) = P::memory() {
            return memory.take_task_stack();
        }
        let Some(local) = &mut self.local else {
            return Stack::try_new();
        };
        if let Some(stack) = local.surplus.pop() {
            SURPLUS.fetch_sub(1, Relaxed);
            return Ok(stack);
        }
        match local.kept.pop() {
            Some((stack, _)) => Ok(stack),
            None => Stack::try_new(),
        }
    }

    pub fn take(&mut self) -> Stack {
        self.try_take()
            .unwrap_or_else(|stop| crate::run_stop::raise(stop))
    }

    pub fn recycle(&mut self, stack: Stack) {
        if stack.is_retired() || crate::run_stop::is_ended() {
            // Retired stacks or ended-generation stacks are never trimmed or
            // recycled: Drop unmaps the entire reservation whole with munmap.
            drop(stack);
            return;
        }
        if let Err(stop) = stack.try_trim() {
            drop(stack);
            crate::run_stop::raise(stop);
        }
        if let Some(memory) = P::memory() {
            memory.put_task_stack(stack);
            return;
        }
        let local = self.local.get_or_insert_with(Box::default);
        match self.budget.retain(stack.retained()) {
            Some(held) => {
                local.cooled = local.cooled.min(local.kept.len());
                local.kept.push((stack, held));
            }
            None => {
                SURPLUS.fetch_add(1, Relaxed);
                local.surplus.push(stack);
            }
        }
    }
}

impl<P> Stock<P> {
    /// Unmap the surplus; kept stacks stay for the next spawns.
    #[inline]
    pub fn release(&mut self) {
        if let Some(local) = &mut self.local {
            SURPLUS.fetch_sub(local.surplus.len(), Relaxed);
            local.surplus.clear();
        }
    }

    /// Drop every kept and surplus stack whole (used at generation teardown).
    pub fn clear_all(&mut self) {
        self.release();
        self.local = None;
    }

    pub fn has_warm_kept(&self) -> bool {
        self.local
            .as_ref()
            .is_some_and(|local| local.kept.len() > local.cooled)
    }

    /// Keep each reservation and its low-water word. The ended task owns no
    /// frames, so the rest of its writable pages can return to the host.
    #[inline]
    pub fn cool_kept(&mut self) {
        let Some(local) = &mut self.local else { return };
        for (stack, _) in local.kept.iter().skip(local.cooled) {
            let page = stack.guard_bytes();
            // SAFETY: the stock owns this idle stack. Recycling trimmed
            // it to COMMIT, and the last native page holds its low word.
            unsafe { stack.discard_below(stack.top() - page) };
        }
        local.cooled = local.kept.len();
    }
}

impl<P> Drop for Stock<P> {
    fn drop(&mut self) {
        self.release();
    }
}
