//! Native entries for allocation, cause custody, and resumable object destruction.
use crate::{
    Context,
    block::{allocate, free},
    cause::Cause,
    causes::{self, Cell},
    counted::{Recipe, Worklist},
    limit::Capacity,
};
use std::ptr::{self, NonNull};
/// # Safety
/// Context and region are live, task-local, and exclusively used during this call.
/// Size, alignment and charge describe the emitter's stable allocation. A null
/// result is Capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_region_alloc(
    context: *const Context,
    region: *mut crate::region::Region,
    bytes: usize,
    align: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    // SAFETY: emitter supplies live task-local region and context.
    match unsafe { (&mut *region).allocate(&*context, bytes, align, (!overflow).then_some(charge)) }
    {
        Ok(p) => Allocation {
            pointer: p.as_ptr(),
            capacity: Capacity {
                requested: 0,
                available: 0,
            },
        },
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// Lower a live region allocation's charge, without moving published bytes.
/// # Safety
/// The sole destination writer owns a live allocation and proves its unused tail;
/// entry is its saved region entry; previous is this builder's remaining charge.
/// retained is its new charge, no larger than previous.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_region_lower_charge(
    region: *mut crate::region::Region,
    entry: usize,
    previous: u64,
    retained: u64,
) {
    // SAFETY: the caller holds the live allocation's sole writer.
    unsafe {
        (*region).lower_charge(entry, previous, retained);
    }
}

/// Admit main's task record and primary cell (288) once, before running its body.
/// Child providers pre-admit the spawn as a whole and attach that storage; they
/// must not charge child startup again through this root-start entry point.
/// # Safety
/// Context is exclusively owned and has not started a task yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_task_start(context: *mut Context) -> Allocation {
    // SAFETY: the caller starts this fresh task context exactly once.
    match causes::task_start(unsafe { &mut *context }) {
        Ok(()) => Allocation {
            pointer: context.cast(),
            capacity: Capacity {
                requested: 0,
                available: 0,
            },
        },
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// Admit storage + cause cell + grant before the emitter installs prepared fields.
/// # Safety
/// Context is live; caller owns successful resource and must finalize or wholly
/// destructure it, then resource_free once. Native layout is compiler-produced.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_resource_alloc(
    context: *const Context,
    bytes: usize,
    align: usize,
    storage: u64,
    grant: u64,
) -> Allocation {
    // SAFETY: emitter owns the resource returned from this constructor.
    match unsafe { causes::resource_new(&*context, storage, grant, bytes, align) } {
        Ok(pointer) => Allocation {
            pointer: pointer.as_ptr(),
            capacity: Capacity {
                requested: 0,
                available: 0,
            },
        },
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// Admit a fixed typed private resource before any of its fields are filled.
/// # Safety
/// The same layout and ownership requirements as `hirsel_core_resource_alloc` apply.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_private_resource_alloc(
    context: *const Context,
    bytes: usize,
    align: usize,
    storage: u64,
    grant: u64,
) -> Allocation {
    // SAFETY: the emitter supplies the exact layout of this resource.
    let allocation = unsafe { hirsel_core_resource_alloc(context, bytes, align, storage, grant) };
    if let Some(pointer) = NonNull::new(allocation.pointer) {
        // SAFETY: the freshly admitted resource has not been published.
        unsafe { (*crate::block::resource(pointer)).private_bytes = bytes };
    }
    allocation
}

/// Enter the resource's prepaid grant. Infallible and allocation-free.
/// # Safety
/// Resource and exclusive task context are live; its finalizer has not run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_finalizer_begin(context: *mut Context, resource: NonNull<u8>) {
    // SAFETY: caller begins exactly this live resource's finalizer.
    unsafe {
        causes::finalizer_begin(&mut *context, resource);
    }
}

/// Settle the grant and restore the previous current limit and finalizer.
/// # Safety
/// Matches the active finalizer_begin, after its inner scope cleanup, even when
/// it failed. The emitter next cleans fields in spec order, then resource_free.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_finalizer_end(context: *mut Context, resource: NonNull<u8>) {
    // SAFETY: the current resource's body has ended and its scopes are cleaned.
    unsafe {
        causes::finalizer_end(&mut *context, resource);
    }
}

/// Refund all remaining container storage and any unused cell/grant.
/// # Safety
/// Sole owner transfers an inactive resource with cleaned or moved fields.
/// Pass only field storage, excluding the 32-byte cell and grant. Whole
/// destructure calls this directly, without a finalizer (W5).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_resource_free(resource: NonNull<u8>, storage: u64) {
    // SAFETY: all container ownership is transferred exactly once.
    unsafe {
        causes::resource_free(resource, storage);
    }
}

/// Record one cause in the current prepaid task/resource cell. Admits nothing.
/// # Safety
/// Transfers the cause's owned message. The obligation has an unused cell;
/// the emitter immediately abandons this body and propagates after cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_raise(context: *mut Context, cause: Cause) {
    // SAFETY: compiler failure paths use their obligation cell exactly once.
    unsafe {
        causes::record(&mut *context, cause);
    }
}

/// Record a built-in cause with no owned message in the current prepaid cell.
/// # Safety
/// The caller owns the task context and its unused obligation cell. The kind
/// is a built-in kind other than Fail, and cleanup follows the same contract
/// as for `hirsel_core_raise`.
#[cold]
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_raise_builtin(context: *mut Context, kind: u8, site: u64) {
    // SAFETY: the caller supplies the live context and unused obligation.
    unsafe { hirsel_core_raise(context, Cause::new(kind, site)) };
}

/// Deliver the current chain by ownership transfer, without admission/allocation.
/// # Safety
/// Context is live and exclusively used by its task after cleanup.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_causes_take(context: *mut Context) -> *mut Cell {
    // SAFETY: the caller owns the completed task's chain during this transfer.
    std::mem::take(unsafe { &mut (*context).causes }).into_raw()
}

/// # Safety
/// Transfer the entire exclusively owned chain, or null, exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_causes_drop(causes: *mut Cell) {
    // SAFETY: consumes all transferred cells and their owned messages.
    unsafe {
        drop(causes::Causes::from_raw(causes));
    }
}

/// # Safety
/// Cell is a live borrowed cell of an unmodified Causes owner.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_cause_next(cell: *const Cell) -> *const Cell {
    // SAFETY: chain owner keeps this borrowed cell live.
    unsafe { causes::next(cell) }
}

/// # Safety
/// Cell is a live borrowed cell of an unmodified Causes owner. Returned data is
/// borrowed and immutable; neither the message nor cell ownership transfers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_cause_value(cell: *const Cell) -> *const Cause {
    // SAFETY: a delivered cell contains a cause, pinned by its chain owner.
    unsafe { causes::value(cell) }
}

#[repr(C)]
pub struct Allocation {
    pub pointer: *mut u8,
    pub capacity: Capacity,
}

/// The consuming grow row's two outputs; both targets return them in registers.
#[repr(C)]
pub struct Growth {
    pub pointer: *mut u8,
    pub available: u64,
}

/// # Safety
/// `context` is a uniquely owned context from context_new, with no active calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_context_free(context: *mut Context) {
    // SAFETY: the caller transfers the uniquely owned context back to Rust.
    unsafe {
        drop(Box::from_raw(context));
    }
}

/// # Safety
/// Context is live and exclusively used by its task. Size, alignment and kind
/// are the emitter's native layout.
/// Overflow denotes an exact logical charge greater than u64::MAX. The caller
/// owns a successful pointer and must free it once after cleaning its payload.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_alloc(
    context: *const Context,
    _reserved: *mut u8,
    bytes: usize,
    align: usize,
    charge: u64,
    overflow: bool,
    kind: u8,
) -> Allocation {
    // SAFETY: the emitter supplies a live context.
    let context = unsafe { &*context };
    match crate::block::allocate(
        context,
        context.payer(),
        (!overflow).then_some(charge),
        bytes,
        align,
        kind,
    ) {
        Ok(p) => Allocation {
            pointer: p.as_ptr(),
            capacity: Capacity {
                requested: 0,
                available: 0,
            },
        },
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// # Safety
/// `pointer` is uniquely owned with cleaned payload; charge is its remaining charge.
/// Bytes, alignment and native kind match its original physical allocation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_free(pointer: NonNull<u8>, charge: u64) {
    // SAFETY: caller transfers the cleaned native block and exact retained charge.
    unsafe {
        free(pointer, charge);
    }
}

#[inline(always)]
pub fn scope_allocation(context: *mut Context, result: Result<(), Capacity>) -> Allocation {
    match result {
        Ok(()) => Allocation {
            pointer: context.cast(),
            capacity: Capacity {
                requested: 0,
                available: 0,
            },
        },
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// # Safety
/// Context has an entered bound scope, whose emitter cleanup has completed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_limit_exit(context: *mut Context) {
    // SAFETY: the caller owns the task context and ends its innermost bound.
    unsafe { &mut *context }.limit_exit();
}

/// Apply the ordered remote-refund events before the payer task resumes.
/// Admits and allocates nothing; does not report a failure status.
/// # Safety
/// Task-owned live context, not concurrently running on another worker.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_refunds_drain(context: *const Context) {
    // SAFETY: the scheduler gives this task exclusive local execution custody.
    unsafe {
        (*context).current.drain_in_operation();
    }
}

/// Refill after emitted admission and region charge accumulation. Host OOM is
/// a run stop; returns a nonnull pointer, never a Capacity or function status.
/// # Safety
/// Exclusive open region; bytes/alignment match the already admitted operation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_region_refill(
    region: *mut crate::region::Region,
    bytes: usize,
    align: usize,
) -> *mut u8 {
    // SAFETY: the emitter already performed the logical admission exactly once.
    unsafe { (*region).refill(bytes, align).as_ptr() }
}

/// Admit `charge` against the current limit for storage the emitter already holds
/// (a frame-backed list's bytes or log node), allocating nothing. The charge
/// pins no record (`Payer::admit_frame`); `hirsel_core_frame_refund` returns it.
/// On success the pointer is the context; on refusal it is null with the
/// Capacity, as `hirsel_core_alloc`.
/// # Safety
/// Context is live and exclusively used by its task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_frame_admit(
    context: *const Context,
    charge: u64,
    overflow: bool,
) -> Allocation {
    // SAFETY: the emitter supplies a live context.
    let task = unsafe { &*context };
    match task.payer().admit_frame((!overflow).then_some(charge)) {
        Ok(()) => Allocation {
            pointer: context.cast_mut().cast(),
            capacity: Capacity {
                requested: 0,
                available: 0,
            },
        },
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// Drop one initialized FrozenBytes carrier, settling a heap buffer's charge.
/// # Safety
/// The emitter owns this live carrier exclusively, in a live task context.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_drop_frozen_bytes(
    context: *const Context,
    carrier: *const u8,
) {
    // SAFETY: forwarded to `causes::drop_frozen_bytes` with the same preconditions.
    unsafe { crate::causes::drop_frozen_bytes(context, carrier) };
}

/// Admit frame storage and publish its backing record for mutating callees.
/// # Safety
/// The task and the slot (payload plus allocation link) are live and exclusive.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_admit_lent_frame(
    context: *const Context,
    frame: NonNull<u8>,
    bytes: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    // SAFETY: the caller owns the live context and the aligned frame slot.
    let task = unsafe { &*context };
    let payer = task.payer();
    match crate::block::admit_storage(payer, (!overflow).then_some(charge)) {
        Ok(()) => {
            unsafe {
                task.frame_lists
                    .insert(frame, bytes, payer.record(), charge)
            };
            Allocation {
                pointer: frame.as_ptr(),
                capacity: Capacity {
                    requested: 0,
                    available: 0,
                },
            }
        }
        Err(capacity) => Allocation {
            pointer: ptr::null_mut(),
            capacity,
        },
    }
}

/// Refund through an original payer after emitted physical deallocation. Remote
/// payers use the event mailbox. Admits/allocates nothing, no failure status.
/// # Safety
/// Payer is pinned by these nonzero outstanding bytes, settled exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_refund(payer: *mut crate::limit::LimitRecord, bytes: u64) {
    unsafe { crate::funding::Payer::from_current(payer) }.refund(bytes);
}

/// Return a frame charge that `hirsel_core_frame_admit` or an inline frame
/// admission took, to the current limit. No status, admission or allocation.
/// # Safety
/// Context is task-exclusive, in the body that admitted these exact bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_frame_refund(context: *const Context, bytes: u64) {
    // SAFETY: the emitter supplies a live context.
    unsafe { (*context).payer().refund_frame(bytes) }
}

/// Scheduler handoff: bind the native task to this worker and apply pending
/// ordered refunds before resumption. Null unbinds before giving custody away.
/// No admission, allocation or failure status.
/// # Safety
/// A nonnull context is a live native context under exclusive scheduler custody;
/// its previous worker has unbound and all later transfers follow this protocol.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_task_bind(context: *const Context) {
    if context.is_null() {
        crate::funding::Funding::unbind();
    } else {
        // SAFETY: exclusive scheduler custody permits this worker to run the task.
        unsafe {
            (*context).current.bind();
            (*context).current.drain_at_bind();
        }
    }
}

/// Allocate physical backing after a positive charge was admitted inline.
#[unsafe(no_mangle)]
/// # Safety
/// Live task context and payer with the block's outstanding charge. Size,
/// alignment and kind are the trusted native operands.
pub unsafe extern "C" fn hirsel_core_alloc_admitted(
    context: *const Context,
    payer: *mut crate::limit::LimitRecord,
    bytes: usize,
    align: usize,
    kind: u8,
) -> *mut u8 {
    let payer = unsafe { crate::funding::Payer::from_current(payer) };
    // SAFETY: caller owns the task and the positive admission pins the payer.
    unsafe {
        crate::task_heap::allocation::allocate(&*context, payer, bytes, align, kind, false).as_ptr()
    }
}

/// # Safety
/// The live block pins its original payer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_block_payer(
    block: NonNull<u8>,
) -> *mut crate::limit::LimitRecord {
    // SAFETY: the block owns a live slot in its allocation page.
    unsafe { crate::block::funding(block).record_pointer() }
}

/// Move a String into the current prepaid cause cell and record Fail. The
/// carrier is copied into cell-owned native bookkeeping; no admission occurs.
/// # Safety
/// Context has an unused primary/resource cell. The live String buffer and its
/// capacity transfer to that cell and must not be used or dropped by the caller.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_raise_string(
    context: *mut Context,
    site: u64,
    data: *mut u8,
    len: u64,
    capacity: u64,
) {
    // SAFETY: the emitter transfers exactly this owned String and obligation.
    unsafe {
        causes::record_string(
            &mut *context,
            site,
            crate::cause::StringMessage {
                data,
                len,
                capacity,
            },
        );
    }
}

/// Capture the typed unwrap operand before its failure cleanup.
/// # Safety
/// The emitter pins an initialized operand matching the trusted static Show
/// program, and the context has its unused obligation cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_raise_unwrap(
    context: *mut Context,
    site: u64,
    value: *const u8,
    program: *const u8,
    len: usize,
) {
    use hirsel_core_layout::show::{Memory, render_abort_into};
    struct Native;
    impl Memory for Native {
        fn read(&self, at: u64, out: &mut [u8]) {
            // SAFETY: the compiler pairs the renderer with the live typed value.
            unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len()) };
        }
    }
    // SAFETY: both input regions remain valid for the synchronous render.
    unsafe {
        causes::record_unwrap(&mut *context, site, |bytes| {
            render_abort_into(
                bytes,
                std::slice::from_raw_parts(program, len),
                value.expose_provenance() as u64,
                &Native,
            )
        });
    }
}

/// Capture a failed `assert(l OP r)`'s operands before its failure cleanup
/// (PROG-3); `op` numbers `== != < <= > >=` from 0.
/// # Safety
/// The emitter pins both initialized operands matching the trusted static Show
/// program, and the context has its unused obligation cell.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_raise_assert(
    context: *mut Context,
    site: u64,
    left: *const u8,
    right: *const u8,
    program: *const u8,
    len: usize,
    op: u64,
) {
    use hirsel_core_layout::show::{Memory, render_assert_into};
    struct Native;
    impl Memory for Native {
        fn read(&self, at: u64, out: &mut [u8]) {
            // SAFETY: the compiler pairs the renderer with the live typed operands.
            unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len()) };
        }
    }
    // SAFETY: the inputs remain valid for the synchronous render.
    unsafe {
        causes::record_assert(&mut *context, site, |bytes| {
            render_assert_into(
                bytes,
                std::slice::from_raw_parts(program, len),
                [
                    left.expose_provenance() as u64,
                    right.expose_provenance() as u64,
                ],
                op as u8,
                &Native,
            )
        });
    }
}

/// Free a wholly destructured own value or resource.
/// # Safety
/// The block is exclusively owned, all fields have moved or been cleaned, and a
/// resource has not begun finalization. Charge is its remaining logical charge.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_free_value(
    context: *const Context,
    pointer: NonNull<u8>,
    charge: u64,
) {
    // SAFETY: the emitter supplies the live block with the contract above.
    unsafe {
        let context = &*context;
        if let Some((payer, _)) = context.frame_lists.remove(pointer) {
            unsafe { crate::funding::Payer::from_current(payer.as_ptr()) }
                .settle_in(context.limit_record(), charge);
        } else {
            causes::free_value(context, pointer, charge);
        }
    }
}

/// Rust instruction shim for the emitted plain-own sequence, not a C symbol.
/// # Safety
/// Trusted nonzero native layout operands and exact portable charge. Caller
/// owns the resulting uninitialized bytes and cleans them before inline_own_free.
#[inline(always)]
pub unsafe fn inline_own_alloc(
    context: &Context,
    charge: Option<u64>,
    bytes: usize,
    align: usize,
) -> Result<NonNull<u8>, Capacity> {
    allocate(
        context,
        context.payer(),
        charge,
        bytes,
        align,
        crate::block::PLAIN,
    )
}

/// Rust instruction shim for emitted plain-own refund and physical deallocation.
/// # Safety
/// Exclusive cleaned block from inline_own_alloc, exact original layout/charge,
/// and a live task context. The block may have a different or handed-over payer.
#[inline(always)]
pub unsafe fn inline_own_free(
    context: &Context,
    pointer: NonNull<u8>,
    charge: u64,
    _bytes: usize,
    _align: usize,
) {
    // SAFETY: the emitter transfers the exclusively owned block and native operands.
    unsafe {
        crate::block::free_in(context, pointer, charge);
    }
}

/// Enqueue owned sequence storage while its descriptor remains in its parent.
/// # Safety
/// The GRAPH buffer is exclusively owned. The borrowed payload is in the live parent
/// worklist frame and remains alive through this child's depth-first cleanup.
/// Recipe follows the ordinary resumable mechanical recipe contract. The
/// carrier capacity is nonzero; a static capacity-zero pointer is not a block.
/// Point is the running fixed parent's suspension point, or 0 under a buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_release_buffer_enqueue(
    list: *mut Worklist,
    buffer: NonNull<u8>,
    charge: u64,
    payload: *mut u8,
    recipe: Recipe,
    point: u64,
) {
    // SAFETY: the emitter transfers the buffer while its parent pins the descriptor.
    unsafe {
        (*list).stage_buffer(buffer, charge, recipe, payload, point);
    }
}

/// Emitted free when lowering proves this block was admitted from the still
/// current record. No scope switch, handover or finalizer may intervene.
/// # Safety
/// The exclusively owned PLAIN block was admitted from context's current payer;
/// charge and native operands are exact and every payload field is clean.
#[inline(always)]
pub unsafe fn inline_own_free_current(
    context: &Context,
    pointer: NonNull<u8>,
    charge: u64,
    bytes: usize,
    align: usize,
) {
    if charge == 0 {
        // SAFETY: a zero-charge block still owns its native payer pin.
        return unsafe { inline_own_free(context, pointer, charge, bytes, align) };
    }
    // SAFETY: lowering proves the current record paid these outstanding bytes.
    unsafe {
        (*context.limit_record()).available =
            (*context.limit_record()).available.wrapping_add(charge);
        (*context.limit_record()).outstanding =
            (*context.limit_record()).outstanding.wrapping_sub(charge);
        crate::task_heap::release::release_page(
            crate::task_heap::release::page_of(pointer),
            pointer,
            |heap| crate::task_heap::allocation::owns_heap(Some(context), heap),
        );
    }
}

/// The one release of a block that owns more than terminal storage: a Box, a
/// last Rc/Arc holder or anything below them, cleaned by the constant-stack
/// drain (LANG-19). Returns whether a finalizer or handle failed (FAIL-10).
/// No admission or extra count/event.
/// # Safety
/// The caller transfers exclusive dead fixed ownership (for a counted node,
/// after its count operation and event); the descriptor is immutable, exact and
/// lives as long as the compiled program.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_release(
    context: *mut Context,
    node: NonNull<u8>,
    descriptor: *const crate::block::Descriptor,
    site: u64,
) -> bool {
    // SAFETY: caller transfers the fixed block and its concrete descriptor.
    unsafe { crate::counted::drain(context, node, descriptor, site) }
}

/// Free one dead box that compiled glue cleaned in place instead of handing it
/// to the drain, exactly as the drain frees the blocks it cleans.
/// # Safety
/// The block is exclusively owned, its fields are cleaned, and `charge` is its
/// exact box charge.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_free_box(
    context: *const Context,
    node: NonNull<u8>,
    charge: u64,
) {
    // SAFETY: as this function's contract.
    unsafe { crate::block::free_dead_in(&*context, node, charge) }
}

/// The one release of non-terminal `Seq` or `Map` storage outside a drain (a
/// local's, or a field of a value ordinary glue cleans): `recipe` cleans its
/// elements through the constant-stack drain, then the storage is freed and
/// refunded (LANG-19). Returns whether a finalizer or handle failed (FAIL-10).
/// # Safety
/// The caller transfers the exclusively owned GRAPH buffer of a carrier with
/// nonzero capacity; the carrier stays put until this returns; charge and
/// recipe are exact for its element type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_release_buffer(
    context: *mut Context,
    buffer: NonNull<u8>,
    charge: u64,
    carrier: *mut u8,
    recipe: Recipe,
    site: u64,
) -> bool {
    // SAFETY: the caller transfers the buffer; its carrier outlives the drain.
    unsafe { crate::counted::drain_buffer(context, buffer, charge, recipe, carrier, site) }
}

/// The one ordinary release of a resource (LANG-19): `recipe` runs its trace
/// hook and finalizer, then cleans its fields through the constant-stack
/// drain, and the resource is freed with `storage`, its logical field storage.
/// Returns whether its finalizer or anything it cleaned failed (FAIL-10).
/// # Safety
/// The caller transfers the exclusively owned resource; `recipe` and `storage`
/// are exact for its type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_resource_release(
    context: *mut Context,
    resource: NonNull<u8>,
    recipe: Recipe,
    storage: u64,
    site: u64,
) -> bool {
    // SAFETY: as this function's contract.
    unsafe {
        let holder = crate::causes::resource_begin(resource, recipe, storage);
        crate::counted::drain_holder(context, holder, crate::causes::resource_step, site)
    }
}

/// Hand a resource over to the running drain at `point`, as
/// hirsel_core_resource_release would clean it.
/// # Safety
/// As hirsel_core_resource_release; `list` is the running drain's and nothing
/// is staged on it yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_resource_stage(
    resource: NonNull<u8>,
    recipe: Recipe,
    storage: u64,
    list: *mut crate::counted::Worklist,
    point: u64,
) {
    // SAFETY: as this function's contract.
    unsafe {
        let holder = crate::causes::resource_begin(resource, recipe, storage);
        (*list).stage_holder(holder, crate::causes::resource_step, point);
    }
}

/// Full-new admission, replacement, carrier install, then original-payer
/// refund, for every sequence growth an emitter does not complete inline.
/// # Safety
/// The consuming sequence carrier's data and nonzero capacity words are
/// exclusively owned. The length word is unused and may be uninitialized.
/// Layout, stride, kind, charges and moved bytes are the exact FORM operands.
#[allow(clippy::too_many_arguments)]
#[cold]
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_grow_cold(
    context: *const Context,
    carrier: *mut u8,
    bytes: usize,
    align: usize,
    stride: u64,
    charge: u64,
    capacity: u64,
    moved: usize,
    refund: u64,
    overflow: bool,
    kind: u8,
) -> Growth {
    // SAFETY: the emitter provides a live context and the exclusive carrier.
    growth_result(unsafe {
        crate::growth::grow_cold(
            &*context, carrier, bytes, align, stride, charge, capacity, moved, refund, overflow,
            kind,
        )
    })
}

/// The small, plain byte case of `hirsel_core_grow_cold`.
/// # Safety
/// As for `hirsel_core_grow_cold`. The new native size equals `capacity` and
/// fits the short slab threshold, alignment is eight, the backing is below
/// the dedicated growth threshold, and charge arithmetic has not overflowed.
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_grow_small_bytes(
    context: *const Context,
    carrier: *mut u8,
    capacity: u64,
    charge: u64,
    moved: usize,
    refund: u64,
) -> Growth {
    // SAFETY: the emitter provides a live context and the exclusive carrier.
    growth_result(unsafe {
        crate::growth::replace(
            &*context,
            carrier,
            capacity as usize,
            8,
            charge,
            capacity,
            moved,
            refund,
            false,
            crate::block::PLAIN,
            false,
        )
    })
}

#[inline]
fn growth_result(result: Result<NonNull<u8>, Capacity>) -> Growth {
    match result {
        Ok(pointer) => Growth {
            pointer: pointer.as_ptr(),
            available: 0,
        },
        Err(capacity) => Growth {
            pointer: ptr::null_mut(),
            available: capacity.available,
        },
    }
}

impl From<Result<NonNull<u8>, Capacity>> for Allocation {
    fn from(result: Result<NonNull<u8>, Capacity>) -> Self {
        match result {
            Ok(pointer) => Self {
                pointer: pointer.as_ptr(),
                capacity: Capacity {
                    requested: 0,
                    available: 0,
                },
            },
            Err(capacity) => Self {
                pointer: ptr::null_mut(),
                capacity,
            },
        }
    }
}
