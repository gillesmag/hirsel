//! Native memory ABI, FORM v1. Every symbol and failure convention lives here.
//!
//! `alloc` and `limit_enter` return null plus Capacity on refusal; on success
//! `capacity` is zero. Which limit refused does not matter: the emitter raises the
//! cause `Capacity(c)` where the IR's producer says so (MEM-21), with `c` in the
//! cause's first two words. `free`, limit exit and mechanical release never
//! fail. All allocation admits from the current limit.
//!
//! `region_alloc`, `resource_alloc` and `task_start` use the same Allocation
//! convention. Success pointers from `limit_enter` and `task_start` equal the
//! context; other allocation success pointers address payload storage. Context
//! and region creation return owned handles and admit no language storage.
//! `try_unwrap` returns its uniqueness test. `causes_take` transfers a complete
//! chain, null for empty; cause accessors return borrowed pointers to the exact
//! core Cause layout, published in abi_layout.rs. rt.cause_next/value take only
//! the cell, return next/core-view pointers, and have no context or failure status.
//! Other entries return unit, except dest_id (u64), compare_bytes (i8) and native_alloc/region_refill
//! (nonnull native base/payload). Count overflow and physical host exhaustion are run
//! stops. A drop recipe's boolean means completion, with false requesting resume.
//! Shipping standalone archives also stop as HostMemory when Rust bookkeeping
//! allocation fails. Embeddable/test rlibs retain their host's global allocator.
//! Startup page-query refusal stops as PageSize; missing prior signal state as Signal.
//!
//! These C signatures are complete. The FORM function-row u8 failure status is
//! handled by the emitter. FORM decision 39 fixes successful admission's
//! available field at zero; no source-level Capacity exists on success.
//!
//! FORM v1b: `rt.dest_id` maps to `hirsel_core_dest_id() -> u64`, with no
//! parameters, context or failure status. `rt.compare_bytes` maps to
//! `hirsel_core_compare_bytes(a, a_len, b, b_len) -> i8`, likewise without
//! context or status. `trim` maps to region_lower_charge;
//! allocation's byte size is already a dynamic parameter. The producer writes
//! the 16-byte blob header and data, checks Child identity/offset and width/fit,
//! and emits writer/copy/index operations over these entries and byte accesses.
//! Exhausted destination identities stop as `DestinationIds`; physical allocator
//! refusal or an unrepresentable native layout stops as `HostMemory`. FAIL-15
//! stops write `run stop: <Name>\n` and exit 102 without cleanup or failure status.
//!
//! `object_abi::hirsel_core_grow_cold(ctx, carrier, bytes, align, stride, charge, capacity,
//! moved, refund, overflow, kind) -> Growth { pointer, available }` consumes an
//! owned sequence backing. Success installs the carrier, refunds the original
//! charge and returns the new pointer/zero room; Capacity returns null/room,
//! unchanged carrier and backing. Native host refusal stops HostMemory102 without cleanup. No
//! new event or refund drain is introduced. Emitters complete a small backing
//! whose charge fits inline (allocate/copy/free) and call this entry for every
//! other growth; it reuses the backing in place from
//! abi_layout::GROW_CALL_MIN_PAYLOAD_BYTES of old native payload upward. kind
//! is PLAIN or GRAPH.
//!
//! Contexts are task-owned. Allocation pointers, sizes, alignment and remaining
//! logical charges are trusted emitter operands. None may be stale. Provider
//! operations serialize Arc operations and cross-task refunds in event order.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

//! Inline admission compares the charge with the current limit before debiting.
//! The physical allocator records the payer once per native page. Fast callers
//! pass the payer directly after debit. Free settles the original payer before
//! returning the cleaned slot to its allocating task. Only GRAPH and resource
//! blocks reserve implicit cleanup storage by the payload.
//!
//! Region fast allocation compares its payer with current_limit, admits once,
//! adds charge and bumps a matching size/alignment pool if its chunk has room.
//! On payer change call region_alloc before admitting. On pool change or chunk
//! exhaustion after admission call region_refill. Builder captures region.entry plus its original charge; trim
//! takes (region, entry, previous_charge, retained_charge). No object headers.
//!
//! Rc uses checked u64 increment and decrement/test at count offset zero; only
//! the zero result frees a terminal edge directly or calls release_fixed_last
//! for a fixed payload. Arc uses relaxed increment and release decrement plus an
//! acquire fence before terminal free or release_fixed_last. Provider event ordering
//! still surrounds every Arc operation. Arc initialization stores an aligned
//! atomic u64 value 1 before publication; Rc initialization stores ordinary u64 1.
//! The immutable u64 event word is at context+CONTEXT_EVENTS (8). Zero means
//! no scheduler; otherwise it is the pinned Task pointer used by the
//! context-first hooks. A scheduled Arc operation calls its completion hook
//! to fold posted credits (MEM-20) and record its event. An unwrap may poll.
//! The root sets the word before execution;
//! each child inherits recording and installs its own pointer before publication.
//! It cannot change until that task's run ends. Hooks never read task TLS.
//! These hooks return unit, admit/allocate nothing and never mutate a count;
//! release publishes before last-release glue.
//! A statically empty bound can emit the
//! checked reservation and refund without materializing a payer table identity.
//!
//! Scheduler binds native execution on resume without delivering credits.
//! Admissions use the current limit. Foreign refunds and hand-overs post credits
//! to prepaid slots, folded by the recipient at its next event. A received
//! finalizer has custody of the grant until its hand-over.

//! Optional charge-observation archive: `hirsel_core_observe_charge() -> ()` samples
//! after an emitted debit; `hirsel_core_peak_charge() -> u64` reads the completed
//! run's root peak reservation (bound/task/grant reservations included, MEM-19).
//! memory_report(len:*mut usize)->*const u8 borrows the last UTF-8 JSON report
//! until a run next starts or completes on this worker; len is its byte count.
//! memory_checkpoint(name:*const u8,len:usize)->() records a phase label of any
//! bytes at an operation boundary, with no ABI region mutation in progress. The
//! report writes the label's UTF-8 as itself with `\` doubled, and each other
//! byte as `\xNN`, so distinct labels stay distinct.
//! None has failure status, admission, refund delivery or an event. All are
//! absent from shipping archives; observed emission must link the observed archive.
//!

use crate::context;
#[cfg(feature = "charge-observation")]
pub use crate::peak::{
    hirsel_core_memory_checkpoint, hirsel_core_memory_report, hirsel_core_observe_charge,
    hirsel_core_peak_charge,
};
use crate::{object_abi, region};

use crate::{Context, limit::Capacity};

/// Open an empty explicit region. Opening admits nothing.
/// # Safety
/// Context is live and task-local through the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_region_open(context: *const Context) -> *mut region::Region {
    // SAFETY: the emitter passes the current live context.
    let region = region::Region::open_guest(unsafe { &*context });
    #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
    {
        crate::peak::allocated(region.cast(), size_of::<region::Region>());
        // SAFETY: the opaque ABI handle remains pinned until region_close.
        unsafe { crate::peak::region_open(region) };
    }
    #[cfg(feature = "prof")]
    {
        crate::mem_prof::alloc(
            region.cast(),
            size_of::<region::Region>(),
            crate::mem_prof::Backing::Region,
        );
        crate::mem_prof::region_open(region);
    }
    region
}

/// Allocate through a native activation's region slot. A null slot denotes an
/// empty region. Materialize its backing after the first successful admission.
///
/// # Safety
/// The caller owns the slot and a live task context. The slot is initialized
/// to null on entry to the scope and otherwise holds its exclusively owned Region.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_region_slot_alloc(
    context: *const Context,
    slot: *mut *mut region::Region,
    bytes: usize,
    align: usize,
    charge: u64,
    overflow: bool,
) -> Allocation {
    // SAFETY: the checked scope owns this initialized slot across every call.
    let region = unsafe { *slot };
    if !region.is_null() {
        // SAFETY: this scope has its live, exclusive backing.
        return unsafe {
            object_abi::hirsel_core_region_alloc(context, region, bytes, align, charge, overflow)
        };
    }
    // SAFETY: the emitter passes the task-exclusive context.
    let payer = unsafe { (*context).current.payer() };
    if let Err(capacity) = payer.admit((!overflow).then_some(charge)) {
        return Allocation {
            pointer: ptr::null_mut(),
            capacity,
        };
    }
    // SAFETY: publish the backing only after admission. The slot's owner closes it.
    let block = unsafe {
        let region = hirsel_core_region_open(context);
        *slot = region;
        (*region).allocate_admitted(payer, bytes, align, charge)
    };
    Allocation {
        pointer: block.as_ptr(),
        capacity: Capacity {
            requested: 0,
            available: 0,
        },
    }
}

/// # Safety
/// Caller transfers sole ownership of an open region; its views have ended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_region_close(region: *mut region::Region) {
    // SAFETY: every stable locator into this region has ended.
    unsafe {
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        crate::peak::region_close(region);
        #[cfg(feature = "prof")]
        crate::mem_prof::region_close(region);
        #[cfg(feature = "prof")]
        crate::mem_prof::free(region.cast(), size_of::<region::Region>());
        region::Region::close_guest(region);
        #[cfg(any(feature = "unit-check", feature = "charge-observation"))]
        crate::peak::deallocated(region.cast());
    }
}
use crate::causes;

use crate::counted;

/// Record `Capacity(c)` for a refused admission (MEM-21) in the current prepaid
/// cell; the refusal itself admitted nothing.
/// # Safety
/// As for `hirsel_core_raise_builtin`.
#[cold]
#[inline(never)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_raise_capacity(
    context: *mut Context,
    site: u64,
    requested: u64,
    available: u64,
) {
    #[cfg(feature = "prof")]
    crate::mem_prof::capacity_raise(requested, available);
    let capacity = Capacity {
        requested,
        available,
    };
    // SAFETY: the caller supplies the live context and unused obligation.
    unsafe { causes::record_capacity(&mut *context, capacity, site) };
}

use crate::object_abi::Allocation;
use std::ptr::{self, NonNull};

unsafe fn map_hash_range<'a>(data: *const u8, len: u64) -> &'a [u8] {
    if len == 0 {
        &[]
    } else {
        // SAFETY: the calling Map hash op guarantees a readable range.
        unsafe { std::slice::from_raw_parts(data, len as usize) }
    }
}

/// # Safety
/// Context belongs to this task and a non-empty input is readable for its length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_hash_bytes(
    context: *const Context,
    data: *const u8,
    len: u64,
) -> u64 {
    let mut state = unsafe { (*context).map_hash_key.state() };
    state.bytes(unsafe { map_hash_range(data, len) });
    state.finish()
}

/// # Safety
/// Context belongs to this task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_hash_word(context: *const Context, word: u64) -> u64 {
    let mut state = unsafe { (*context).map_hash_key.state() };
    state.word(word);
    state.finish()
}

/// # Safety
/// Context belongs to this task and a non-empty input is readable for its length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_strong_bytes(
    context: *const Context,
    data: *const u8,
    len: u64,
) -> u64 {
    let mut state = unsafe { (*context).map_strong_key.state() };
    state.bytes(unsafe { map_hash_range(data, len) });
    state.finish()
}

/// # Safety
/// Context belongs to this task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_strong_word(context: *const Context, word: u64) -> u64 {
    let mut state = unsafe { (*context).map_strong_key.state() };
    state.word(word);
    state.finish()
}

use hirsel_core_layout::map_hash::State as MapHashState;

/// # Safety
/// Context belongs to this task and state points to writable, aligned scratch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_strong_start(
    context: *const Context,
    state: *mut MapHashState,
) {
    unsafe { state.write((*context).map_strong_key.state()) }
}

/// # Safety
/// Context belongs to this task and state points to writable, aligned scratch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_hash_start(
    context: *const Context,
    state: *mut MapHashState,
) {
    unsafe { state.write((*context).map_hash_key.state()) }
}

/// # Safety
/// State points to initialized, exclusive, aligned scratch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_hash_add_word(state: *mut MapHashState, word: u64) {
    unsafe { (*state).word(word) }
}

/// # Safety
/// State points to initialized, exclusive, aligned scratch. A non-empty input
/// is readable for its length and disjoint from the state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_hash_add_bytes(
    state: *mut MapHashState,
    data: *const u8,
    len: u64,
) {
    unsafe { (*state).bytes(map_hash_range(data, len)) }
}

/// # Safety
/// State points to initialized, aligned scratch.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_map_hash_finish(state: *const MapHashState) -> u64 {
    unsafe { (*state).finish() }
}

/// `rt.compare_bytes`: the bytewise order of two byte ranges (SEM-7), -1, 0 or 1,
/// a proper prefix first. No context, admission or failure status; a range of
/// length 0 is never read, so its pointer may be null or static.
///
/// # Safety
/// Each non-empty range must be readable for its length.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_compare_bytes(
    a: *const u8,
    a_len: u64,
    b: *const u8,
    b_len: u64,
) -> i8 {
    let range = |p: *const u8, n: u64| match n {
        0 => &[][..],
        // SAFETY: the caller passes a readable range of n bytes.
        n => unsafe { std::slice::from_raw_parts(p, n as usize) },
    };
    range(a, a_len).cmp(range(b, b_len)) as i8
}

#[cfg(feature = "unit-check")]
thread_local! { pub static ARC_HOOK_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[inline(always)]
fn count_arc_hook() {
    #[cfg(feature = "unit-check")]
    ARC_HOOK_CALLS.update(|n| n + 1);
}
/// Complete inline atomic initialization. No status/admission/allocation/count mutation.
/// # Safety
/// Context is live and events != 0; its run's sink is immutable. Count 1 was
/// initialized before publication and the scheduler still owns the event turn.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_arc_initialized(context: *const Context) {
    count_arc_hook();
    // SAFETY: caller's event word pins this task and sink through the callback.
    unsafe {
        if crate::tasks::arc_unobserved(context) {
            return;
        }
        crate::tasks::event_in(context, crate::tasks::ARC_NEW, 0, 1);
    }
}
/// Complete an emitted Arc increment. No status/admission/allocation.
/// # Safety
/// As for arc_initialized; node is live and its checked increment completed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_arc_shared(context: *const Context, node: *const u8) {
    count_arc_hook();
    // SAFETY: caller holds the node and the recorded event turn.
    unsafe {
        if crate::tasks::arc_unobserved(context) {
            return;
        }
        let count = node.cast::<u64>().read();
        crate::tasks::event_in(context, crate::tasks::ARC_SHARE, 0, count);
    }
}
/// Complete an emitted Arc decrement before last-release glue/refunds.
/// # Safety
/// As for arc_initialized; last exactly describes the completed decrement.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_arc_released(context: *const Context, last: bool) {
    // The outlined release has already recorded its event.
    if unsafe { (*((*context).events as *const crate::tasks::running::RunningTask)).arc_runtime } {
        return;
    }
    count_arc_hook();
    // SAFETY: the event word pins this immutable task/sink until completion.
    unsafe {
        if crate::tasks::arc_unobserved(context) {
            return;
        }
        crate::tasks::event_in(context, crate::tasks::ARC_RELEASE, 0, u64::from(last));
    }
}
/// Complete an emitted Arc acquire uniqueness test.
/// # Safety
/// As for arc_initialized; unique is the completed test result.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_arc_unwrapped(context: *const Context, unique: bool) {
    count_arc_hook();
    // SAFETY: the event word pins this immutable task/sink until completion.
    unsafe {
        crate::tasks::event_in(context, crate::tasks::ARC_UNWRAP, 0, u64::from(unique));
    }
}

/// # Safety
/// Node is fresh PLAIN or GRAPH storage for a FORM count word and payload at offset 8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_counted_init(node: NonNull<u8>, atomic: bool) {
    // SAFETY: emitter supplies a fresh counted allocation.
    unsafe {
        counted::initialize(node, atomic);
    }
}
/// # Safety
/// A live holder pins node; Rc is task-local, Arc is provider-event-ordered.
/// Count overflow is a FAIL-15 run stop, never Capacity.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_share(node: NonNull<u8>, atomic: bool) {
    // SAFETY: the caller holds the live node under the count/event discipline.
    unsafe {
        counted::share(node, atomic);
    }
}
/// An inline share wrapped a count past `2^64 - 1`: the FAIL-15 run stop.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_count_overflow() -> ! {
    crate::run_stop::stop_static(b"CountOverflow")
}
/// An `address` would leave a null pointer: the FAIL-15 run stop.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_null_walk() -> ! {
    crate::run_stop::stop_static(b"Null")
}
/// # Safety
/// A live holder pins node, under the same count/event discipline as share.
/// True transfers exclusive payload custody for copy plus free; false preserves h.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_try_unwrap(node: NonNull<u8>, atomic: bool) -> bool {
    // SAFETY: the caller owns a live holder in its provider event.
    unsafe { counted::try_unwrap(node, atomic) }
}
/// On replay the dispatcher grants the release before the count changes.
/// The emitter still reports the completed event.
/// # Safety
/// Consumes a live Arc holder under the current task's event discipline.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_arc_decrement_for_replay(node: NonNull<u8>) -> bool {
    // SAFETY: the runtime path decides and records the release in one commit.
    unsafe { counted::decrement(node, true) }
}

mod byte_buffers;
pub use byte_buffers::*;

/// Create a context. The provider owns task startup admission (256 + 32).
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_context_new(bytes: u64) -> *mut Context {
    let context = Box::new(context::new(bytes));
    context.current.native();
    Box::into_raw(context)
}

/// # Safety
/// Context is live and exclusively used by its task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_limit_enter(context: *mut Context, bytes: u64) -> Allocation {
    // SAFETY: the running task owns this context.
    object_abi::scope_allocation(
        context,
        crate::limit::limit_enter(unsafe { &mut *context }, bytes),
    )
}

pub use crate::frame_list::hirsel_core_promote_frame_list;
