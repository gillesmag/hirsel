#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use crate::cause_data::CauseData;
use std::ptr::{self, NonNull};

/// Pair `(data, meta)` returned by [`hirsel_core_static_frozen`].
#[repr(C)]
pub struct StaticFrozen {
    pub data: *mut u8,
    pub meta: u64,
}

/// Relocate a loaded image's owned static `String` literal `[ptr, ptr + len)`
/// into its independent R/NX [`CauseData`] mapping and retain one count.
/// Host/immortal pointers pass through unchanged.
///
/// # Safety
/// `ptr` points to `len` valid immutable bytes (or is null when `len == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_static_string(ptr: *const u8, len: usize) -> StaticFrozen {
    // SAFETY: the two literal constructors take the same pinned byte range.
    let mut pair = unsafe { hirsel_core_static_frozen(ptr, len) };
    pair.meta = if pair.meta == hirsel_core_layout::FROZEN_STATIC_UNCHARGED {
        0
    } else {
        // CauseData has eight-byte alignment. Compress its address so the tag
        // fits below the capacity niche even for a full-width pointer.
        hirsel_core_layout::STRING_LITERAL_TAG | ((pair.meta & !1) >> 2)
    };
    pair
}

pub fn string_owner(capacity: u64) -> Option<*const CauseData> {
    let tag = hirsel_core_layout::STRING_LITERAL_TAG;
    hirsel_core_layout::is_string_literal_capacity(capacity)
        .then(|| ptr::with_exposed_provenance(((capacity & !tag) << 2) as usize))
}

#[test]
fn string_owner_tags_exclude_zero_sized_list_capacity() {
    let tag = hirsel_core_layout::STRING_LITERAL_TAG;
    let owner = 0x1238;
    assert_eq!(
        string_owner(tag | (owner >> 2)).map(|p| p.addr()),
        Some(owner as usize)
    );
    for capacity in [0, 1, tag - 1, u64::MAX] {
        assert!(string_owner(capacity).is_none(), "{capacity:#x}");
    }
}

/// Relocate a loaded image's owned static `FrozenBytes` literal `[ptr, ptr + len)`
/// into its independent R/NX [`CauseData`] mapping and return `(relocated, owner | 1)`.
/// Host/immortal pointers return `(ptr, FROZEN_STATIC_UNCHARGED)`.
///
/// # Safety
/// `ptr` points to `len` valid immutable bytes (or is null when `len == 0`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_static_frozen(ptr: *const u8, len: usize) -> StaticFrozen {
    if ptr.is_null() || len == 0 {
        return StaticFrozen {
            data: ptr.cast_mut(),
            meta: hirsel_core_layout::FROZEN_STATIC_UNCHARGED,
        };
    }
    if let Some(hit) = crate::code::locate_literal(ptr.addr(), len) {
        // SAFETY: a successful lookup owns one count on this literal.
        unsafe { (*hit.owner).acquire_guest() };
        debug_assert_eq!(hit.owner.addr() & 1, 0);
        return StaticFrozen {
            data: hit.relocated.cast_mut(),
            meta: (hit.owner.expose_provenance() as u64) | 1,
        };
    }
    StaticFrozen {
        data: ptr.cast_mut(),
        meta: hirsel_core_layout::FROZEN_STATIC_UNCHARGED,
    }
}

/// Release an owned loaded literal transferred by a String carrier.
///
/// # Safety
/// Any encoded owner must be live and the caller transfers its count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_release_static_bytes(capacity: u64) {
    if let Some(owner) = string_owner(capacity) {
        crate::code::custody::Owner::Literal.transfer(owner);
        unsafe { CauseData::release(owner) };
    }
}

/// Drop the contiguous String leaves of an immutable literal or inline array.
///
/// # Safety
/// Each of the `count` initialized carriers transfers its literal count.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_drop_static_strings(carriers: *const u8, count: usize) {
    for index in 0..count {
        let cap = unsafe { carriers.add(index * 24 + 16).cast::<u64>().read_unaligned() };
        unsafe { hirsel_core_release_static_bytes(cap) };
    }
}

/// Retain a shareable native static FrozenBytes carrier.
///
/// # Safety
/// A nonzero owner in the tagged metadata is pinned by the source carrier.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_share_static_frozen(metadata: u64) -> bool {
    if metadata & 1 == 0 {
        return false;
    }
    if metadata != hirsel_core_layout::FROZEN_STATIC_UNCHARGED {
        let owner = ptr::with_exposed_provenance::<CauseData>((metadata & !1) as usize);
        unsafe { CauseData::retain(owner) };
        // SAFETY: the source carrier pins this owner.
        unsafe { (*owner).acquire_guest() };
    }
    true
}

/// Drop one initialized `FrozenBytes` carrier, releasing either its tagged
/// `CauseData` static-literal count or its heap block charge.
///
/// # Safety
/// The caller owns this live carrier exclusively, in a live task context.
pub unsafe fn drop_frozen_bytes(context: *const crate::Context, carrier: *const u8) {
    // SAFETY: all three words are initialized; inline carriers may be unaligned.
    let capacity = unsafe { carrier.add(16).cast::<u64>().read_unaligned() };
    let metadata = unsafe { carrier.add(8).cast::<u64>().read_unaligned() };
    if capacity == 0 {
        return;
    }
    if metadata & 1 != 0 {
        let owner_addr = (metadata & !1) as usize;
        if owner_addr != 0 {
            let owner: *const CauseData = ptr::with_exposed_provenance(owner_addr);
            // SAFETY: non-zero tagged static metadata owns one CauseData count.
            crate::code::custody::Owner::Literal.transfer(owner);
            unsafe { CauseData::release(owner) };
        }
        return;
    }
    // SAFETY: a nonempty heap carrier owns a live, unique block.
    let pointer = unsafe { NonNull::new_unchecked(carrier.cast::<*mut u8>().read_unaligned()) };
    unsafe { crate::block::free_in(&*context, pointer, capacity.next_multiple_of(8)) };
}
