//! NET-20: a shared receive's view of the unit's own connections. A watch
//! tells it once that an inbox has an item to receive or was closed; a
//! reservation tells it once that a connection has room for its next send.
use super::*;
pub use crate::unit::ledger::conn::{Reservation, RoomWake};

/// The inboxes the unit watches, by connection.
#[derive(Default)]
pub(crate) struct Local(Vec<(usize, u64, RoomWake)>);

/// The unit took an item, the close or the seal answer of `conn`.
#[inline(always)]
pub(crate) fn took(u: &mut LangUnit, conn: usize) {
    if !u.local.0.is_empty() {
        end(u, conn, None, true);
    }
}

#[cold]
fn end(u: &mut LangUnit, conn: usize, token: Option<u64>, wake: bool) {
    let Some(i) = u
        .local
        .0
        .iter()
        .position(|watch| watch.0 == conn && token.is_none_or(|token| watch.1 == token))
    else {
        return;
    };
    let (_, _, woke) = u.local.0.swap_remove(i);
    u.ctx.wait_sub();
    if wake {
        woke();
    }
}

/// Watch the running task's own `inbox`. False when it has an item or is
/// closed now, and then nothing is watched; else `wake` runs once, at the
/// unit's take of the next item or of the close. A watch replaces the
/// inbox's earlier one, is known by `token` and counts among the unit's
/// waits.
/// # Safety
/// In a task of the unit that owns the live inbox.
pub unsafe fn inbox_watch(inbox: *mut InboxH, token: u64, wake: RoomWake) -> bool {
    // SAFETY: by the contract.
    unsafe {
        let c = &*inbox;
        let u = &mut *tasks::lang_unit_for(tasks::current_task());
        end(u, inbox.addr(), None, false);
        // The same positions as a `conn.try_receive`.
        if c.owner_side().taken.is_empty() {
            u.reach();
        }
        if c.owner_side().taken.is_empty() && crate::tasks::host_input::unit_pending(u) {
            crate::tasks::host_input::pump_unit(u, false, None);
        }
        let side = c.owner_side();
        if !side.taken.is_empty() || side.closed {
            return false;
        }
        u.local.0.push((inbox.addr(), token, wake));
        u.ctx.wait_add();
        true
    }
}

/// End the watch of the connection at `conn`: the one `token` names, or
/// whichever is set.
/// # Safety
/// In a task of the unit that set it.
pub unsafe fn inbox_unwatch(conn: usize, token: Option<u64>) {
    // SAFETY: by the contract.
    let u = unsafe { &mut *tasks::lang_unit_for(tasks::current_task()) };
    end(u, conn, token, false);
}

/// Reserve room for one send of at most `bytes` content bytes through
/// `client`, in the running task's unit.
/// # Safety
/// The guest pins the live client.
pub unsafe fn room_reserve(client: *mut ClientH, bytes: u64, wake: RoomWake) -> Reservation {
    // SAFETY: the client holds a count of its connection.
    unsafe {
        let conn = ClientH::channel(client);
        Arc::increment_strong_count(conn);
        let conn = Arc::from_raw(conn);
        let u = &mut *tasks::lang_unit_for(tasks::current_task());
        u.ctx.reserve(&conn, bytes, wake)
    }
}
