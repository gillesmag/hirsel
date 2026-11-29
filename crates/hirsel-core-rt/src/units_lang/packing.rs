//! Rebuild or drop an item in the destination unit.
use super::*;
use hirsel_core_layout::{abi_layout, cross};
use hirsel_rt_kernel::unit::packing::{
    copy_elements, hirsel_core_media_drop, hirsel_core_socket_drop, seq_charge,
};
/// Free the seq buffers of a value whose content has been copied out; its
/// clients have moved and are not touched. `context` is the running task's
/// when the caller has it.
pub(super) unsafe fn free_owners(context: Option<&Context>, value: *const u8, owners: &[[u64; 4]]) {
    // SAFETY: the value owns each nonempty buffer, charged at its capacity.
    unsafe {
        for o in owners {
            if o[1] == SEQ {
                let at = value.add(o[0] as usize);
                let cap = word(at.add(16));
                if cap != 0 {
                    let p = word(at) as *mut u8;
                    block::free_with(ptr::NonNull::new_unchecked(p), round8(cap * o[3]), context);
                }
            }
        }
    }
}

/// Rebuild an item from `data` into `dest`: each seq gets a fresh buffer at
/// length capacity from `payer`, whose charge was admitted by the caller.
pub(super) unsafe fn unpack(
    context: *mut Context,
    payer: hirsel_rt_kernel::funding::Payer,
    data: &[u8],
    sockets: Option<&CrossingSockets>,
    dest: *mut u8,
    bytes: u64,
    owners: &[[u64; 4]],
) {
    // SAFETY: `data` was packed for the same layout and `dest` is writable.
    unsafe {
        let owners = &*live_rows(data.as_ptr(), owners);
        ptr::copy_nonoverlapping(data.as_ptr(), dest, bytes as usize);
        attach_sockets(context, dest, socket_offsets(owners), sockets);
        unpack_owners(
            context,
            payer,
            data.as_ptr().add(bytes as usize),
            dest,
            owners,
        );
    }
}

/// Rebuild the sequence owners after the item's flat bytes have been copied.
pub(super) unsafe fn unpack_owners(
    context: *mut Context,
    payer: hirsel_rt_kernel::funding::Payer,
    content: *const u8,
    dest: *mut u8,
    owners: &[[u64; 4]],
) {
    // SAFETY: the receiver admitted the owners and the flat bytes give their lengths.
    unsafe {
        let mut at = 0;
        for o in owners {
            if o[1] != SEQ {
                continue;
            }
            let slot = dest.add(o[0] as usize);
            let len = word(slot.add(8));
            let n = (len * o[2]) as usize;
            if len == 0 {
                set_word(slot, 0);
                set_word(slot.add(16), 0);
                continue;
            }
            let p = block::allocate_guest(
                &*context,
                payer,
                seq_charge(len, o[3]),
                n,
                o[2].clamp(1, 16) as usize,
                abi_layout::NATIVE_PLAIN,
            );
            ptr::copy_nonoverlapping(content.add(at), p.as_ptr(), n);
            at += n;
            set_word(slot, p.as_ptr() as u64);
            set_word(slot.add(16), len);
        }
    }
}

/// Drop the moved owners of an item that no one received.
pub(super) unsafe fn drop_packed_owners(
    context: *mut Context,
    unit: &mut LangUnit,
    flat: *const u8,
    owners: &[[u64; 4]],
    sockets: Option<&CrossingSockets>,
) {
    // SAFETY: the flat bytes hold the item as it was packed.
    let owners = &*unsafe { live_rows(flat, owners) };
    if let Some(sockets) = sockets {
        let keys = sockets.discard();
        for key in keys {
            // SAFETY: the item owned this socket in the current unit.
            unsafe { hirsel_core_socket_drop(context, key) };
        }
    }
    for o in owners {
        if o[1] == CLIENT {
            // SAFETY: the item holds this inline handle and owns the client.
            let h = unsafe { word(flat.add(o[0] as usize)) } as *mut ClientH;
            if !h.is_null() {
                unit.drop_client(unsafe { Box::from_raw(h) }.client);
            }
        } else if o[1] == MEDIA {
            // SAFETY: the packed item still owns the live media word.
            unsafe {
                hirsel_core_media_drop(context, word(flat.add(o[0] as usize)));
            }
        } else if o[1] == SHARED {
            // SAFETY: the item moved this holder here and no one received it.
            unsafe {
                crate::shared::release(unit, context, word(flat.add(o[0] as usize)) as *mut u8)
            };
        }
    }
}
