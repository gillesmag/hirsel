//! A helper's end, as its owner takes it.
#[cfg(feature = "record")]
use super::takes;
use super::{HelperH, JoinState, LangUnit, charge, consume, helper_of, pump, tasks, unit};
use crate::Context;
/// A helper's end take in its owner: the survivors' charges move into the
/// owner's retained charges under their connections' keys. Run grants remain
/// charged through the owner's end. The result size, its content and failure
/// cells stay for the join, and the rest comes back now.
/// # Safety
/// The owner runs the take in a commit; the handle is live.
#[expect(clippy::unreachable, reason = "an ended helper is published")]
pub unsafe fn end_take(u: &mut LangUnit, h: &mut HelperH) {
    #[cfg(feature = "record")]
    let key = std::ptr::from_ref(h).expose_provenance();
    let JoinState::Ended(outcome) = &h.state else {
        unreachable!("published helper end")
    };
    let ended = &outcome.ended;
    let held = &mut h.charge;
    // The charges taken over are the survivors the take lists: one still held
    // at the hand-over may have been released since. A refund or `RETIRED`
    // of one folds after this take.
    let taken = crate::funding::charge::take_over(&ended.charges, |bytes| held.partition(bytes));
    #[cfg(feature = "record")]
    // SAFETY: by this function's contract.
    unsafe {
        takes::end_take(u, key, ended, &taken.indices, u.files)
    };
    drop(taken);
    for &(key, bytes) in &ended.survivors {
        u.charges().retained.insert(key, held.split(bytes));
    }
    #[cfg(feature = "record")]
    if !ended.replay_survivors.is_empty() {
        use hirsel_tape_format::SurvivorKind::{Agreement, Designation, KeyObject, Sealed};
        use hirsel_tape_format::SurvivorKind::{Connection, GroupQueue, Shared, UdpPool};
        let mut named = Vec::new();
        for s in &ended.replay_survivors {
            let payer = held.partition(s.amount);
            if matches!(s.name.kind, Connection | Shared | UdpPool | GroupQueue) {
                named.push((s.name, payer, s.amount));
            } else if matches!(
                s.name.kind,
                Designation { .. } | Sealed { .. } | Agreement | KeyObject
            ) && let Some(group) = u.tape()
            {
                // A counted charge the owner pays from now on: released at
                // the `refund` take that names it (recording.md, "Charges
                // released by a run-wide count").
                let charge = crate::funding::charge::Charge::new(payer, s.amount);
                group.count(crate::funding::charge::ChargeCell::new(charge));
            }
        }
        if !named.is_empty() {
            crate::recording::units::replay::keep_survivors(u.tape(), named);
        }
    }
    if ended.run_grants != 0 {
        u.charges().run_grants.push(held.split(ended.run_grants));
    }
    let causes = ended
        .causes
        .iter()
        .map(|cause| charge::CAUSE_CELL + cause.message_charge)
        .sum::<u64>();
    let keep = outcome.terms.layout.logical + ended.result + causes;
    drop(held.split(held.bytes().saturating_sub(keep)));
}

/// `task.cancel` on a helper's handle: its `UNIT_CANCEL`, then the request.
pub unsafe fn cancel(task: *mut tasks::TaskHandle) {
    #[cfg(feature = "record")]
    // SAFETY: the owner's handle pins the helper.
    unsafe {
        let (group, k) = (
            crate::tasks::running::current_group(),
            helper_of(task).addr(),
        );
        crate::recording::units::cancel(group, k);
        crate::recording::units::replay::cancel(group, k);
    }
    // SAFETY: forwarded.
    unsafe { request_cancel(task) }
}

/// Ask a helper to cancel: an arrival at its port, taken in its own order.
unsafe fn request_cancel(task: *mut tasks::TaskHandle) {
    let h = helper_of(task);
    // SAFETY: the owner's handle pins the helper's port.
    unsafe {
        // A replayed helper starts nothing: its own stream holds its cancel.
        #[cfg(feature = "record")]
        if unit().unstarted.contains_key(&h.addr()) {
            return;
        }
        if let JoinState::Running(Some(port)) = &(*h).state {
            port.request_cancel();
        }
    }
}

/// Wait for a helper's end take. Shielded waits ignore cancellation. `REC`
/// parks with the stack given back (None); `resumed` continues that wait.
#[inline(always)]
pub unsafe fn wait_end<const REC: bool>(
    context: *mut Context,
    h: *mut HelperH,
    site: u64,
    shielded: bool,
    _resumed: bool,
) -> Option<bool> {
    // SAFETY: the handle is pinned by its owner through the wait.
    unsafe {
        loop {
            if !shielded && tasks::check_cancel(context, site) != 0 {
                return Some(false);
            }
            let u = unit();
            if matches!((*h).state, JoinState::Running(_)) {
                u.reach();
                pump(u);
                if !shielded && tasks::cancel_pending_for(context, tasks::current_task()) {
                    continue;
                }
            }
            if matches!((*h).state, JoinState::Ended(_)) {
                return Some(true);
            }
            if REC {
                tasks::park_returning(
                    tasks::current_task(),
                    &raw mut (*h).waiters,
                    #[cfg(feature = "prof")]
                    (crate::prof::Reason::Join, 0),
                );
                return None;
            }
            tasks::park(
                &raw mut (*h).waiters,
                #[cfg(feature = "prof")]
                (crate::prof::Reason::Join, 0),
            );
        }
    }
}

/// Drop a helper's handle: cancel, wait for its end (shielded), drop the result.
pub unsafe fn abandon(context: *mut Context, task: *mut tasks::TaskHandle) -> u8 {
    // SAFETY: the caller transfers the handle.
    unsafe {
        request_cancel(task);
        wait_end::<false>(context, helper_of(task), 0, true, false);
        consume(context, helper_of(task), None);
        0
    }
}
