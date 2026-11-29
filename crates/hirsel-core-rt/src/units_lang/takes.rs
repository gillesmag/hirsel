//! A unit's recording (docs/recording.md, unit tapes U3): its unit
//! operations, its take points and its `TAKE` frames. Each hook is a no-op in
//! a build without the recorder.
#[cfg(feature = "record")]
use super::{ClientH, Ended, LangUnit, Took, tasks};
use crate::host_file;
#[cfg(feature = "record")]
use crate::tape::units::{self as tape, Arrival};
#[cfg(feature = "record")]
use std::sync::Arc;

#[cfg(feature = "record")]
impl LangUnit {
    /// The unit's recording: its helper stream's, or that of the run whose
    /// task first reaches it.
    pub(crate) fn tape(&mut self) -> Option<hirsel_rt_kernel::recording::group::Group> {
        if self.tape.is_none() {
            self.set_tape(hirsel_rt_kernel::tasks::running::current_group());
        }
        self.tape
    }

    /// The unit's recording is `group`: a replaying unit parks what is
    /// published to it from now on, and takes only what its `TAKE`s name.
    pub(super) fn set_tape(&mut self, group: Option<hirsel_rt_kernel::recording::group::Group>) {
        self.tape = group;
        let context = tasks::current_context();
        if self.files.is_null() && !context.is_null() {
            // SAFETY: the running task pins its context.
            self.files = unsafe { host_file::files(context) };
        }
        if group.is_some_and(|group| group.replaying()) {
            self.ctx.park();
        }
    }

    /// The unit's code reached an in-operation take point.
    pub(crate) fn reach(&mut self) {
        hirsel_rt_kernel::recording::group::Group::reach(self.tape());
    }

    /// The home's own drop of a node's last holder: its `shared release`
    /// take, at the position that drop reached.
    pub(crate) fn shared_release_take(&mut self, node: usize) {
        let group = self.tape();
        // SAFETY: a shared release carries no item.
        unsafe { tape::take(group, self.pumping, Arrival::SharedRelease(node)) };
    }

    /// The owner's own release took nothing because the unit replays: the
    /// take of its notice is due at this take point.
    pub(super) fn released_own(&mut self) -> bool {
        std::mem::take(&mut self.ctx.released_own)
    }

    /// Takes from now are at a scheduler pump (point kind 1), or not.
    pub(super) fn set_pumping(&mut self, pumping: bool) {
        self.pumping = pumping;
    }
}

#[cfg(not(feature = "record"))]
impl super::LangUnit {
    #[inline(always)]
    pub(crate) fn reach(&mut self) {}
    #[inline(always)]
    pub(super) fn set_pumping(&mut self, _: bool) {}
    #[inline(always)]
    pub(super) fn released_own(&mut self) -> bool {
        false
    }
    #[inline(always)]
    pub(crate) fn take_due(&self) -> bool {
        false
    }
}

/// Record one take: its `TAKE` in the unit's stream.
/// # Safety
/// As `on_take`, before it acts on the take.
#[cfg(feature = "record")]
#[cold]
#[inline(never)]
pub(crate) unsafe fn take(u: &mut LangUnit, took: &Took, id: usize) {
    let Some(group) = u.tape() else {
        return;
    };
    let grants;
    let arrival = match took {
        Took::Item => {
            let Some(&h) = u.inboxes.get(&id) else {
                return;
            };
            // SAFETY: a registered inbox is pinned while registered.
            let inbox = unsafe { &(*h).inbox };
            let Some(t) = unsafe { inbox.0.owner_side() }.taken.back() else {
                return;
            };
            let (flat, content) = (inbox.flat_ptr(t), t.value().cross_parts().1);
            let sockets = t.value().item_sockets();
            // SAFETY: the inbox belongs to this unit, whose thread this is;
            // the item is its newest, still in its connection.
            let files = unsafe { (*h).files };
            let words = unsafe { tape::item_words(id, flat, Some(content)) };
            // As at the send: a unit without host files resolves none.
            let registry = if files.is_null() {
                std::ptr::null_mut()
            } else {
                unsafe { &raw mut (*files).registry }
            };
            grants = if words.is_empty() || registry.is_null() {
                Vec::new()
            } else {
                // SAFETY: this unit's running task's context is the run's.
                unsafe {
                    crate::tape::units::item_grants::resolve(
                        tasks::current_context(),
                        &*registry,
                        &words,
                    )
                }
            };
            Arrival::Item {
                conn: id,
                flat,
                content,
                grants: &grants,
                registry,
                sockets,
            }
        }
        Took::Close => Arrival::Close(id),
        Took::SealAnswer => Arrival::SealAnswer(id),
        Took::Accepted(s) => Arrival::Settlement(*s, 0),
        Took::Closed(s) => Arrival::Settlement(*s, 1),
        Took::Withdrawn(s) => Arrival::Settlement(*s, 2),
        // Its end take writes it, with the helper's outcome.
        Took::HelperEnd => return,
        Took::LastRelease => Arrival::LastRelease(id),
        // Only a model-ledger unit is sent credits; a language unit's charges
        // return as refunds, releases and survivors, and the format has no
        // credits take.
        Took::Credits => Arrival::Unrecorded("a credits take, which the format has no frame for"),
        Took::SharedRelease => Arrival::SharedRelease(id),
        Took::Cancel => Arrival::Cancel,
    };
    // SAFETY: the item is the inbox's newest, still in its connection.
    unsafe { tape::take(Some(group), u.pumping, arrival) };
}

#[cfg(not(feature = "record"))]
#[inline(always)]
pub(crate) unsafe fn take(_: &mut super::LangUnit, _: &super::Took, _: usize) {}

/// `conn.new`: the connection's ordinal, then its client's.
#[cfg(feature = "record")]
pub(super) fn conn_new(
    u: &mut LangUnit,
    key: usize,
    client: *mut ClientH,
    item: &super::Cross,
    (cap, b, logical): (u64, u64, u64),
) {
    tape::conn_new(u.tape(), key, client as usize, item, (cap, b, logical));
}

/// `conn.client`: the new client's ordinal.
#[cfg(feature = "record")]
pub(super) fn client_new(u: &mut LangUnit, client: *mut ClientH) {
    tape::client_new(u.tape(), client as usize);
}

/// A client's drop: its `CLOSE`.
#[cfg(feature = "record")]
pub(super) fn client_drop(u: &mut LangUnit, client: *mut ClientH) {
    tape::client_drop(u.tape(), client as usize);
}

/// An inbox's drop: its `CLOSE`.
#[cfg(feature = "record")]
pub(super) fn inbox_drop(u: &mut LangUnit, key: usize) {
    tape::inbox_drop(u.tape(), key);
}

/// The connection a client handle's word names, by its address.
/// # Safety
/// `word` is a live client handle.
#[cfg(feature = "record")]
pub(crate) fn client_conn(word: u64) -> usize {
    // SAFETY: by the contract.
    unsafe { Arc::as_ptr(&(*(word as *const ClientH)).client.0) as usize }
}

/// The owner's helper-end `TAKE`, with the helper's outcome and the
/// connections, `Shared` nodes and `taken` charges it paid for that survive it.
#[cfg(feature = "record")]
pub(super) unsafe fn end_take(
    u: &mut LangUnit,
    key: usize,
    ended: &Ended,
    taken: &[usize],
    files: *mut host_file::Files,
) {
    let Some(outcome) = &ended.tape_end else {
        return;
    };
    let mut charges = Vec::with_capacity(taken.len());
    let mut unnamed = None;
    for &index in taken {
        let handed = &ended.charges[index];
        match handed.name {
            Some(name) => charges.push(hirsel_tape_format::Survivor {
                name,
                amount: handed.bytes(),
            }),
            None => unnamed = Some(UNNAMED_CHARGE),
        }
    }
    let registry = if files.is_null() {
        std::ptr::null_mut()
    } else {
        // SAFETY: the owner's host files, live while the owner runs.
        unsafe { &raw mut (*files).registry }
    };
    let arrival = Arrival::HelperEnd {
        key,
        outcome,
        registry,
        survivors: &ended.survivors,
        charges: &charges,
        unnamed,
    };
    // SAFETY: an end take carries no item; its registry is the owner's.
    unsafe { tape::take(u.tape(), u.pumping, arrival) };
}

#[cfg(feature = "record")]
const UNNAMED_CHARGE: &str = "a helper end keeps a charge with no survivor name";
