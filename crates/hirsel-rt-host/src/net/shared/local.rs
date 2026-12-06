//! NET-20 on the unit's own connections. A shared receive watches an inbox
//! for something to receive and reserves a connection's room for a send; the
//! wake of either is a `shared_writable` under the key the holder gave it.
//!
//! The kernel tells from whichever unit freed the room or at the owner's
//! take, through the set's completions, so the scheduler looks again. A
//! replay runs no other unit: its wakes are the recorded ones.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;
use hirsel_rt_kernel::units_lang::local::{self, Reservation, RoomWake};
use hirsel_rt_kernel::units_lang::{ClientH, InboxH};
use std::collections::VecDeque;
use std::sync::Arc;

enum Kind {
    /// The watched connection.
    Watch(usize),
    /// None in a replay.
    Reserve(Option<Reservation>),
}

struct Entry {
    token: u64,
    /// Its wake is queued or, for a reservation, was given.
    woke: bool,
    kind: Kind,
}

#[derive(Default)]
pub(super) struct Local {
    entries: BTreeMap<u64, Entry>,
    tokens: BTreeMap<u64, u64>,
    /// Owed wakes, oldest first.
    woken: VecDeque<u64>,
}

impl Local {
    pub(super) fn pending(&self) -> bool {
        !self.woken.is_empty()
    }

    /// Whether a reservation's wake is still to come from another unit.
    pub(super) fn reserving(&self) -> bool {
        self.entries
            .values()
            .any(|entry| matches!(entry.kind, Kind::Reserve(_)) && !entry.woke)
    }

    /// The kernel said `token`'s wake is due. A token of no entry is a
    /// forgotten one's: nothing.
    pub(super) fn completed(&mut self, token: u64) {
        let Some(&key) = self.tokens.get(&token) else {
            return;
        };
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if !std::mem::replace(&mut entry.woke, true) {
            self.woken.push_back(key);
        }
    }

    /// The next owed wake. A watch ends with its wake.
    pub(super) fn wake(&mut self) -> Option<u64> {
        let key = self.woken.pop_front()?;
        self.delivered(key);
        Some(key)
    }

    fn delivered(&mut self, key: u64) {
        if let Some(entry) = self.entries.get(&key)
            && matches!(entry.kind, Kind::Watch(_))
        {
            let token = entry.token;
            self.entries.remove(&key);
            self.tokens.remove(&token);
        }
    }

    /// A replay's recorded wake of `key`: false when nothing is under it.
    #[cfg(feature = "record")]
    pub(super) fn replayed(&mut self, key: u64) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        entry.woke = true;
        self.woken.retain(|&queued| queued != key);
        self.delivered(key);
        true
    }

    /// End what is under `key`, with its owed wake.
    /// # Safety
    /// In a task of the unit that set it.
    pub(super) unsafe fn forget(&mut self, key: u64) {
        let Some(entry) = self.entries.remove(&key) else {
            return;
        };
        self.tokens.remove(&entry.token);
        self.woken.retain(|&queued| queued != key);
        match entry.kind {
            // SAFETY: by the contract.
            Kind::Watch(conn) => unsafe { local::inbox_unwatch(conn, Some(entry.token)) },
            Kind::Reserve(reservation) => {
                if let Some(reservation) = reservation {
                    reservation.release();
                }
            }
        }
    }

    /// # Safety
    /// As `forget`.
    pub(super) unsafe fn clear(&mut self) {
        while let Some((&key, _)) = self.entries.first_key_value() {
            // SAFETY: by the contract.
            unsafe { self.forget(key) };
        }
    }

    fn insert(&mut self, key: u64, token: u64, kind: Kind) {
        self.tokens.insert(token, key);
        self.entries.insert(
            key,
            Entry {
                token,
                woke: false,
                kind,
            },
        );
    }
}

impl Set {
    fn local_wake(&self, token: u64) -> RoomWake {
        let done = self.served.completions();
        Arc::new(move || done.complete(token))
    }
}

fn replaying() -> bool {
    #[cfg(feature = "record")]
    return hirsel_rt_kernel::tasks::current_group().is_some_and(|group| group.replaying());
    #[cfg(not(feature = "record"))]
    false
}

/// Watch the holder's own inbox as `key`: one wake of `key` when it has an
/// item to receive or is closed, at once if it is so now.
/// # Safety
/// A live shared receive and a live inbox of the running task's unit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_watch(
    _context: *mut Context,
    shared: u64,
    inbox: *mut InboxH,
    key: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: by the contract.
    unsafe {
        let set = set_of(shared);
        set.local.forget(key);
        let token = served::token();
        set.local.insert(key, token, Kind::Watch(inbox.addr()));
        if !local::inbox_watch(inbox, token, set.local_wake(token)) {
            set.local.completed(token);
        }
        Outcome::default()
    }
}

/// Reserve `room` content bytes of the connection behind `client` as `key`:
/// one wake of `key` when the holder's next send of at most that would be
/// accepted or the inbox was cleaned.
/// # Safety
/// A live shared receive and a live client.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_reserve(
    _context: *mut Context,
    shared: u64,
    client: *mut ClientH,
    room: u64,
    key: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: by the contract.
    unsafe {
        let set = set_of(shared);
        set.local.forget(key);
        let token = served::token();
        set.local.insert(key, token, Kind::Reserve(None));
        if !replaying() {
            let reservation = local::room_reserve(client, room, set.local_wake(token));
            if let Some(entry) = set.local.entries.get_mut(&key) {
                entry.kind = Kind::Reserve(Some(reservation));
            }
        }
        Outcome::default()
    }
}

/// # Safety
/// A live shared receive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_host_shared_forget(
    _context: *mut Context,
    shared: u64,
    key: u64,
    _site: u64,
) -> Outcome {
    // SAFETY: by the contract.
    unsafe { set_of(shared).local.forget(key) };
    Outcome::default()
}
