//! Inbox receives and handle cleanup, including the releases a drop takes.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;

/// Clean an inbox: seal, wait (shielded) for the seal answer, drop every
/// item not received, and keep the retained charge until the last release.
/// # Safety
/// Transfers the inbox.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_inbox_drop(context: *mut Context, inbox: *mut InboxH) -> u8 {
    // SAFETY: the caller transfers the handle; it stays pinned while it waits.
    unsafe {
        // The guest transfers the counted reference published at conn.new.
        let owned = Inbox(Arc::from_raw(inbox));
        let h = &*owned.0;
        (*context).cancel_shield += 1;
        let u = unit();
        local::inbox_unwatch(inbox.addr(), None);
        #[cfg(feature = "record")]
        takes::inbox_drop(u, inbox.addr());
        u.ctx.seal(&owned);
        u.ctx.wait_add();
        let mut spun = false;
        loop {
            if !std::mem::take(&mut spun) {
                u.reach();
            }
            pump(u);
            if unsafe { h.owner_side() }.seal_taken {
                break;
            }
            if tasks::park_unit_alone(tasks::current_task(), false, || false) {
                spun = true;
                continue;
            }
            tasks::park(
                Waiters::inbox(h),
                #[cfg(feature = "prof")]
                (crate::prof::Reason::Join, 0),
            );
        }
        u.ctx.wait_sub();
        (*context).cancel_shield -= 1;
        for v in unsafe { h.taken_newest_first() } {
            drop_packed_owners(
                context,
                u,
                h.flat_ptr(v),
                h.rows(),
                v.value().item_sockets(),
            );
        }
        let key = inbox.addr();
        if let Some(held) = h.take_guest_charge() {
            u.charges().retained.insert(key, held);
        }
        // With no client left the cleaning is the owner's own release: it
        // takes through the notice, which refunds the retained charge.
        let (_, took) = u.ctx.clean(&owned);
        #[cfg(feature = "record")]
        crate::recording::units::retained(key, h.retained());
        drop(owned);
        #[cfg(feature = "record")]
        if u.ctx.parking {
            let _ = u.released_own();
            u.last_released = None;
            u.reach();
            pump(u);
            if u.last_released == Some(key) {
                u.reach();
                pump(u);
            }
            return 0;
        }
        if !took.is_empty() || u.released_own() {
            u.on_released(took);
        }
        u.reach();
        pump(u);
        0
    }
}

impl LangUnit {
    /// Drop a client. Each drop is a take point, the last or not: which drop
    /// is the last follows the drops of every unit (recording.md, "Charges
    /// released by a run-wide count"). The owner's own release of a cleaned
    /// connection takes through its notice; each take wakes what waits on
    /// it, as in `pump`. A replay takes there what the recording took there.
    pub(super) fn drop_client(&mut self, client: Client) {
        let took = self.ctx.drop_client(client);
        #[cfg(feature = "record")]
        if self.ctx.parking {
            let _ = self.released_own();
            self.on_released(took);
            return;
        }
        if took.is_empty() {
            self.reach();
        } else {
            self.on_released(took);
        }
    }

    /// Every caller holds a commit. A release that took drained the port and
    /// may have left later arrivals reached but untaken; pump takes them and
    /// rearms the port, so no task parks on work the unit already holds.
    #[cold]
    #[inline(never)]
    pub(super) fn on_released(&mut self, took: Vec<LedgerTake>) {
        self.reach();
        let wake = self.ctx.waits_over(0);
        for release in took {
            // SAFETY: a release runs in a commit that owns the unit.
            unsafe { crate::tasks::host_input::UnitArrival::released(self, release, wake) };
        }
        // SAFETY: as above.
        unsafe { pump(self) };
    }
}

#[repr(C)]
pub struct ReceiveOutcome {
    /// The low byte holds the outcome and the next byte holds the failure
    /// status. Requested fits in the remaining bits because MAX_ROOM is 40 bits.
    pub code_and_requested: u64,
    pub available: u64,
}

const _: () = assert!(MAX_ROOM <= u64::MAX >> 16);

/// `conn.receive` (`wait`) and `conn.try_receive`.
/// # Safety
/// The inbox borrow and a writable item destination.
#[unsafe(no_mangle)]
#[expect(clippy::unreachable, reason = "a stackful receive never parks")]
pub unsafe extern "C" fn hirsel_core_conn_receive(
    context: *mut Context,
    inbox: *mut InboxH,
    dest: *mut u8,
    site: u64,
    wait: bool,
) -> ReceiveOutcome {
    // SAFETY: by the contract; the stackful form never parks returning.
    unsafe { conn_receive::<false>(context, inbox, dest, site, wait, false, None) }
        .unwrap_or_else(|| unreachable!())
}

/// `conn.receive_until`, using the same outcome codes as `conn.try_receive`.
/// # Safety
/// The inbox borrow, a writable item destination and a live Clock when present.
#[unsafe(no_mangle)]
#[expect(clippy::unreachable, reason = "a stackful receive never parks")]
pub unsafe extern "C" fn hirsel_core_conn_receive_until(
    context: *mut Context,
    inbox: *mut InboxH,
    dest: *mut u8,
    present: u8,
    clock: u64,
    at: u64,
    site: u64,
) -> ReceiveOutcome {
    let deadline =
        (present != 0).then(|| crate::tasks::host_input::ReceiveDeadline::new(clock, at));
    // SAFETY: by the contract; this form never parks returning.
    unsafe { conn_receive::<false>(context, inbox, dest, site, true, false, deadline) }
        .unwrap_or_else(|| unreachable!())
}

/// The returnable form of `conn.receive` (`RtOp::Returnable`): `word` is the
/// caller's child word, 1 while the receive waits with the stack given back.
/// # Safety
/// As `hirsel_core_conn_receive`, in a task that runs a returnable root; a
/// resume passes the same inbox and destination place.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_conn_receive_rec(
    context: *mut Context,
    word: *mut u64,
    inbox: *mut InboxH,
    dest: *mut u8,
    site: u64,
) -> ReceiveOutcome {
    let parked = ReceiveOutcome {
        code_and_requested: 0,
        available: 0,
    };
    // SAFETY: by the contract.
    unsafe {
        let received = conn_receive::<true>(context, inbox, dest, site, true, *word != 0, None);
        tasks::returned(word, received, parked)
    }
}

/// `REC` parks with the stack given back (None); `resumed` continues that
/// wait, which has already counted itself in the unit's waits.
#[inline(always)]
unsafe fn conn_receive<const REC: bool>(
    context: *mut Context,
    inbox: *mut InboxH,
    dest: *mut u8,
    site: u64,
    wait: bool,
    resumed: bool,
    mut deadline: Option<crate::tasks::host_input::ReceiveDeadline>,
) -> Option<ReceiveOutcome> {
    use hirsel_core_layout::event::{CHANNEL_CLOSED, CHANNEL_EMPTY};
    // Receive events use the implicit inbox. Its arrivals carry the
    // connection identity in the unit's TAKE frames.
    let event_object = 0;
    let out = |outcome: u64, requested: u64, available| {
        Some(ReceiveOutcome {
            code_and_requested: (requested << 16) | outcome,
            available,
        })
    };
    // SAFETY: the inbox borrow pins the handle and its connection.
    unsafe {
        let c = &*inbox;
        let task = tasks::current_task();
        let waited_before = REC && resumed;
        let unit = tasks::lang_unit_for(task);
        let mut waited = waited_before;
        // A retry after spinning is the same take-point position.
        let mut spun = false;
        loop {
            if deadline.is_some() {
                tasks::before_commit_for(task);
            }
            let u = &mut *unit;
            if wait && tasks::check_cancel_for(context, site, task) != 0 {
                if waited {
                    u.ctx.wait_sub();
                }
                return out(1 << 8, 0, 0);
            }
            let counted = !std::mem::take(&mut spun);
            if unsafe { c.owner_side() }.taken.is_empty() && counted {
                // A position whether or not anything is pending.
                u.reach();
            }
            if unsafe { c.owner_side() }.taken.is_empty()
                && crate::tasks::host_input::unit_pending(u)
            {
                if crate::tasks::host_input::UnitArrival::single_item(u, c).is_some() {
                    take_sockets(u, &*inbox);
                    local::took(u, inbox.addr());
                } else {
                    crate::tasks::host_input::pump_unit(u, waited, None);
                    // The pump can take this task's cancel while it is still running.
                    if wait && tasks::cancel_pending_for(context, task) {
                        spun = true;
                        continue;
                    }
                }
            }
            let received = c.receive_cross(|bytes, flat, content, sockets| {
                let live = c.live(flat);
                let seqs = live.as_deref().unwrap_or(c.seqs());
                if c.seqs().is_empty() {
                    if c.stride() != 0 {
                        ptr::copy_nonoverlapping(flat, dest, c.stride());
                    }
                } else {
                    let payer = (*context).current.payer();
                    if bytes != 0 {
                        block::admit_storage(payer, Some(bytes))?;
                    }
                    ptr::copy_nonoverlapping(flat, dest, c.stride());
                    unpack_owners(context, payer, content, dest, seqs);
                }
                match live.as_deref() {
                    Some(rows) => attach_sockets(context, dest, socket_offsets(rows), sockets),
                    None => {
                        attach_sockets(context, dest, c.socket_offsets().iter().copied(), sockets)
                    }
                }
                Ok::<_, Capacity>(())
            });
            if let Some(result) = received {
                if waited {
                    u.ctx.wait_sub();
                }
                return match result {
                    Ok(()) => {
                        if deadline.is_some() {
                            tasks::event(tasks::RECEIVE, event_object, 0);
                        }
                        out(0, 0, 0)
                    }
                    Err(e) => out(2, e.requested, e.available),
                };
            }
            if unsafe { c.owner_side() }.closed {
                if waited {
                    u.ctx.wait_sub();
                }
                if deadline.is_some() {
                    tasks::event(tasks::RECEIVE, event_object, CHANNEL_CLOSED);
                }
                return out(1, 0, 0);
            }
            if !wait {
                return out(3, 0, 0);
            }
            if !waited {
                waited = true;
                u.ctx.wait_add();
            }
            if let Some(deadline) = &mut deadline {
                let status = match deadline.park(context, Waiters::inbox(c), event_object, site) {
                    Ok(true) => continue,
                    Ok(false) => 0,
                    Err(status) => status,
                };
                (*unit).ctx.wait_sub();
                if status != 0 {
                    return out(u64::from(status) << 8, 0, 0);
                }
                tasks::event(tasks::RECEIVE, event_object, CHANNEL_EMPTY);
                return out(3, 0, 0);
            }
            if tasks::park_unit_alone(task, REC, || (*unit).ctx.port.spin_before_park(None)) {
                spun = true;
                continue;
            }
            if REC {
                tasks::park_returning(
                    task,
                    Waiters::inbox(c),
                    #[cfg(feature = "prof")]
                    (crate::prof::Reason::None, 0),
                );
                return None;
            }
            tasks::park_for(
                task,
                Waiters::inbox(c),
                #[cfg(feature = "prof")]
                (crate::prof::Reason::None, 0),
            );
        }
    }
}
