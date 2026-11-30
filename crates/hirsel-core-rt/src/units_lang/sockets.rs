//! Sockets that cross units in a value: detached from the sending unit's
//! registry with the value, attached in the receiving unit's at its take.
use super::*;

pub(super) fn socket_offsets(owners: &[[u64; 4]]) -> impl Iterator<Item = u64> + Clone {
    owners.iter().filter(|o| o[1] == SOCKET).map(|o| o[0])
}

pub(super) unsafe fn detach_sockets(
    context: *mut Context,
    value: *const u8,
    offsets: impl Iterator<Item = u64> + Clone,
) -> Option<CrossingSockets> {
    // SAFETY: the initialized item pins each socket word, and exclusively
    // owns each socket in this unit.
    unsafe {
        let keys: Vec<_> = offsets
            .map(|offset| word(value.add(offset as usize)))
            .collect();
        if keys.is_empty() {
            return None;
        }
        hirsel_rt_kernel::unit::files::detach((*context).host_files.open(), &keys)
    }
}

/// Install the socket keys in a received value or give a refused send its
/// sockets back.
#[inline(always)]
pub(super) unsafe fn attach_sockets(
    context: *mut Context,
    value: *mut u8,
    offsets: impl Iterator<Item = u64>,
    sockets: Option<&CrossingSockets>,
) {
    if let Some(sockets) = sockets {
        // SAFETY: forwarded.
        unsafe { attach_crossing(context, value, offsets, sockets) }
    }
}
#[inline(never)]
unsafe fn attach_crossing(
    context: *mut Context,
    value: *mut u8,
    offsets: impl Iterator<Item = u64>,
    sockets: &CrossingSockets,
) {
    // SAFETY: the caller owns the destination and runs in its registry's unit.
    unsafe {
        let files = (*context).host_files.open();
        let keys = sockets.keys(files);
        for (offset, key) in offsets.zip(keys) {
            set_word(value.add(offset as usize), key);
        }
        if tasks::in_task()
            && let Some(poller) = (*files).active_poller()
        {
            tasks::attach_net(files, poller);
        }
    }
}

/// Register sockets when the receiving unit takes an arrival.
#[inline(always)]
pub(super) unsafe fn take_sockets(u: &mut LangUnit, h: &InboxH) {
    // Only an item type with socket fields carries sockets.
    if !h.inbox.0.socket_offsets().is_empty() {
        // SAFETY: forwarded.
        unsafe { take_crossing(u, h) }
    }
}
#[inline(never)]
unsafe fn take_crossing(u: &mut LangUnit, h: &InboxH) {
    if let Some(sockets) = unsafe { h.inbox.0.owner_side() }
        .taken
        .back()
        .and_then(|item| item.value().item_sockets())
    {
        // SAFETY: the inbox belongs to this unit, which owns its host files.
        let files = unsafe { h.files.open() };
        unsafe { sockets.take(files) };
        if unsafe { (*files).active_poller().is_some() } {
            u.socket_registry = files;
        }
    }
}
