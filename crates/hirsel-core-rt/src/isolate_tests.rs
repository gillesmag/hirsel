use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::context;
use hirsel_rt_kernel::{
    Context,
    cause::{self, Cause},
    causes::{self, Causes},
    isolate::*,
    object_abi,
};

fn started(limit: u64) -> Context {
    let mut context = context::new(limit);
    causes::task_start(&mut context).unwrap();
    context
}

fn drop_caught(raw: *mut causes::Cell) {
    // SAFETY: isolate_catch transfers the complete owned chain exactly once.
    if !raw.is_null() {
        unsafe { drop(Causes::from_raw(raw)) };
    }
}

#[test]
fn returned_body_refunds_the_isolate_cell() {
    let mut context = started(1024);
    let available = context.available();
    let entered = unsafe { hirsel_core_isolate_enter(&mut context) };
    assert_eq!((entered.entered, entered.available), (true, 0));
    assert_eq!(context.available(), available - 32);
    unsafe { hirsel_core_isolate_leave(&mut context) };
    assert_eq!(
        context.available(),
        available,
        "before={available}, after={}",
        context.available()
    );
}

#[test]
fn repeated_returned_isolates_reuse_the_reservation_record() {
    let mut context = started(1_000_000);
    let records = context.current.records();
    for _ in 0..1_000 {
        assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
        unsafe { hirsel_core_isolate_leave(&mut context) };
        assert_eq!(context.current.records(), records);
    }
}

#[test]
fn refusal_returns_room_and_changes_nothing() {
    let mut context = context::new(31);
    let entered = unsafe { hirsel_core_isolate_enter(&mut context) };
    assert_eq!((entered.entered, entered.available), (false, 31));
    assert_eq!(context.available(), 31);
    assert!(!context.has_isolates());
}

#[test]
fn held_reservation_leaves_thirty_nine_bytes_at_limit_seventy_one() {
    let mut context = context::new(71);
    let entered = unsafe { hirsel_core_isolate_enter(&mut context) };
    assert_eq!((entered.entered, entered.available), (true, 0));
    assert_eq!(context.available(), 39);
    let nested = unsafe { hirsel_core_isolate_enter(&mut context) };
    assert_eq!((nested.entered, nested.available), (true, 0));
    assert_eq!(context.available(), 7);
    unsafe { hirsel_core_isolate_leave(&mut context) };
    unsafe { hirsel_core_isolate_leave(&mut context) };
    assert_eq!(context.available(), 71);
}

#[test]
fn caught_primary_keeps_exactly_one_reserved_cell() {
    let mut context = started(1024);
    let before = context.available();
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    unsafe { hirsel_core_isolate_leave(&mut context) };
    assert_eq!(context.available(), before);

    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    unsafe { causes::record(&mut context, Cause::new(cause::UNWRAP, 7)) };
    let caught = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!(caught.status, 0);
    assert!(!caught.causes.is_null());
    assert!(context.primary.is_some());
    assert_eq!(context.available(), before - 32);
    drop_caught(caught.causes);
    assert_eq!(context.available(), before);

    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    assert_eq!(context.available(), before - 32);
    unsafe { hirsel_core_isolate_leave(&mut context) };
    assert_eq!(context.available(), before);
}

#[test]
fn injected_capacity_refusal_uses_the_primary_and_keeps_the_reserved_cell() {
    let mut context = started(1_000_000);
    context.current.inject(2, false);
    let before = context.available();
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    let allocation = unsafe {
        object_abi::hirsel_core_alloc(
            &context,
            std::ptr::null_mut(),
            8,
            8,
            40,
            false,
            hirsel_rt_kernel::block::PLAIN,
        )
    };
    assert!(allocation.pointer.is_null());
    unsafe { causes::record(&mut context, Cause::new(cause::UNWRAP, 13)) };
    let caught = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!(caught.status, 0);
    assert_eq!(context.available(), before - 32);
    drop_caught(caught.causes);
    assert_eq!(context.available(), before);
    drop(context.primary.take());
}

#[test]
fn nested_isolates_replace_the_current_primary_in_lifo_order() {
    let mut context = started(2048);
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    unsafe { causes::record(&mut context, Cause::new(cause::BOUNDS, 9)) };
    let inner = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!(inner.status, 0);
    drop_caught(inner.causes);
    unsafe { causes::record(&mut context, Cause::new(cause::UNWRAP, 10)) };
    let outer = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!(outer.status, 0);
    assert!(
        context.primary.is_some(),
        "outer reservation must replace the used primary"
    );
    drop_caught(outer.causes);
    assert!(
        context
            .primary
            .as_ref()
            .is_some_and(|cell| cell.is_reserved())
    );
    drop(context.primary.take());
}

#[test]
fn cancelled_primary_is_refunded_and_rejoined_with_saved_chain() {
    let mut context = started(1024);
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    unsafe { causes::record(&mut context, Cause::new(cause::CANCELLED, 11)) };
    let caught = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!((caught.causes.is_null(), caught.status), (true, 1));
    assert_eq!(
        context.causes.iter().next().unwrap().kind(),
        cause::CANCELLED
    );
}

#[test]
fn finalizer_uses_the_grant_for_the_reservation_and_transfers_its_cell() {
    let mut context = started(2048);
    let resource = unsafe { causes::resource_new(&context, 8, 72, 8, 8).unwrap() };
    unsafe {
        causes::finalizer_begin(&mut context, resource);
        let before = context.available();
        assert!(hirsel_core_isolate_enter(&mut context).entered);
        causes::record(&mut context, Cause::new(cause::UNWRAP, 12));
        let caught = hirsel_core_isolate_catch(&mut context);
        assert_eq!(caught.status, 0);
        drop_caught(caught.causes);
        assert_eq!(context.available(), before - 32);
        causes::finalizer_end(&mut context, resource);
        causes::resource_free(resource, 8);
    }
}

#[test]
fn finalizer_entry_refusal_is_a_capacity_value() {
    let mut context = started(1024);
    let resource = unsafe { causes::resource_new(&context, 8, 72, 8, 8).unwrap() };
    unsafe {
        causes::finalizer_begin(&mut context, resource);
        // SAFETY: the fixture owns the active finalizer grant exclusively.
        (*context.limit_record()).available = 31;
        let entered = hirsel_core_isolate_enter(&mut context);
        assert_eq!((entered.entered, entered.available), (false, 31));
        causes::finalizer_end(&mut context, resource);
        causes::resource_free(resource, 8);
    }
}

#[test]
fn out_of_time_primary_bypasses_only_isolates_in_its_bound() {
    let mut context = started(4096);
    // SAFETY: this models engine cleanup with a primary and a finalizer cell.
    unsafe {
        let resource = causes::resource_new(&context, 8, 72, 8, 8).unwrap();
        assert!(hirsel_core_isolate_enter(&mut context).entered);
        assert!(hirsel_rt_kernel::steps::hirsel_core_step_enter(
            &mut context,
            13
        ));
        assert!(hirsel_core_isolate_enter(&mut context).entered);
        context.steps -= 14;
        assert_eq!(
            hirsel_rt_kernel::steps::hirsel_core_step_out(&mut context, 41),
            1
        );
        causes::finalizer_begin(&mut context, resource);
        causes::record(&mut context, Cause::new(cause::DIVISION, 42));
        causes::finalizer_end(&mut context, resource);
        causes::resource_free(resource, 8);
        let inner = hirsel_core_isolate_catch(&mut context);
        assert_eq!((inner.causes.is_null(), inner.status), (true, 1));
        assert!(!hirsel_rt_kernel::steps::hirsel_core_step_catch(&mut context).caught);
        let outer = hirsel_core_isolate_catch(&mut context);
        assert_eq!(outer.status, 0);
        let chain = Causes::from_raw(outer.causes);
        let timeout = chain.iter().next().unwrap();
        assert_eq!((timeout.site, timeout.message.data.addr()), (41, 13));
        assert_eq!(
            chain.iter().map(|c| c.kind()).collect::<Vec<_>>(),
            [cause::OUT_OF_TIME, cause::DIVISION]
        );
    }
}

#[test]
fn secondary_cancellation_or_out_of_time_does_not_bypass_isolate() {
    for secondary in [cause::CANCELLED, cause::OUT_OF_TIME] {
        let mut context = started(4096);
        // SAFETY: each obligation is used once, and the caught chain owns both cells.
        unsafe {
            let resource = causes::resource_new(&context, 8, 72, 8, 8).unwrap();
            assert!(hirsel_core_isolate_enter(&mut context).entered);
            causes::record(&mut context, Cause::new(cause::DIVISION, 51));
            causes::finalizer_begin(&mut context, resource);
            causes::record(&mut context, Cause::new(secondary, 52));
            causes::finalizer_end(&mut context, resource);
            causes::resource_free(resource, 8);
            let caught = hirsel_core_isolate_catch(&mut context);
            assert_eq!(caught.status, 0);
            let chain = Causes::from_raw(caught.causes);
            assert_eq!(
                chain.iter().map(|c| c.kind()).collect::<Vec<_>>(),
                [cause::DIVISION, secondary]
            );
        }
    }
}

#[test]
fn caught_reserved_cell_outliving_context_retires_domain_cleanly() {
    let mut context = started(1024);
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    unsafe { causes::record(&mut context, Cause::new(cause::UNWRAP, 61)) };
    let caught = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!(caught.status, 0);
    drop_caught(caught.causes);
    let reserved = context
        .primary
        .take()
        .expect("caught isolate reserves primary");
    assert!(reserved.is_reserved());
    // Drop the owning context first so its Funding domain retires while the
    // reserved cell still holds its 32-byte charge.
    drop(context);
    drop(reserved);
}

#[test]
fn caught_reserved_cell_dropped_on_foreign_thread_returns_bytes_to_parent() {
    struct SendCell(*mut causes::Cell);
    // SAFETY: exclusive ownership of the cell moves to the worker thread once.
    unsafe impl Send for SendCell {}

    let mut context = started(1024);
    let before = context.available();
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    unsafe { causes::record(&mut context, Cause::new(cause::UNWRAP, 62)) };
    let caught = unsafe { hirsel_core_isolate_catch(&mut context) };
    assert_eq!(caught.status, 0);
    assert_eq!(context.available(), before - 32);
    drop_caught(caught.causes);
    assert_eq!(context.available(), before);

    let raw = context
        .primary
        .take()
        .expect("caught isolate reserves primary")
        .into_raw();
    let cell = SendCell(raw);
    std::thread::spawn(move || {
        let cell = cell;
        // SAFETY: `cell.0` is an exclusively owned `OwnedCell` pointer.
        unsafe { drop(causes::OwnedCell::from_raw(cell.0)) };
    })
    .joined();
    context.current.drain();
    assert_eq!(context.available(), before + 32);
}

#[test]
fn a_stopped_task_returns_its_open_isolate_cell_to_the_shared_limit() {
    // A run stop passes an open isolate (FAIL-16): the task's Context drops
    // inside the isolate and its bound. The limit it shares with the spawning
    // context outlives it and must get back every byte: the bound's room and
    // the isolate's cell.
    let parent = context::new(1024);
    let before = parent.available();
    let mut child = context::with_funding(parent.current.clone(), context::default_keys());
    child.limit_enter(256).unwrap();
    assert!(unsafe { hirsel_core_isolate_enter(&mut child) }.entered);
    drop(child);
    assert_eq!(parent.available(), before);
}

#[test]
fn context_drop_after_task_start_releases_heap_without_orphaning() {
    let parent = context::new(4096);
    let before = parent.available();

    // Since 9426bb5c, `task_start` tracks `RootRecord(Payer)` without
    // allocating a heap block; dropping the context returns its admission.
    let mut bare = context::with_funding(parent.current.clone(), context::default_keys());
    causes::task_start(&mut bare).unwrap();
    assert!(
        bare.existing_heap().is_none(),
        "task_start should account for RootRecord without creating a task heap"
    );
    drop(bare);
    assert_eq!(parent.available(), before);

    // Dropping a Context with context-owned heap blocks in both `scratch`
    // (saved under an open isolate) and `causes` must free them and settle
    // every charge before closing its heap.
    let mut context = context::with_funding(parent.current.clone(), context::default_keys());
    causes::task_start(&mut context).unwrap();
    context.limit_enter(1024).unwrap();
    let charge = hirsel_core_layout::charge::seq(16, 1).unwrap();
    let alloc = unsafe {
        object_abi::hirsel_core_alloc(
            &context,
            std::ptr::null_mut(),
            16,
            1,
            charge,
            false,
            hirsel_rt_kernel::block::PLAIN,
        )
    };
    assert!(!alloc.pointer.is_null());
    let heap = std::sync::Arc::downgrade(
        context
            .existing_heap()
            .expect("heap-backed cause message allocates on the context heap"),
    );
    let message = cause::StringMessage {
        data: alloc.pointer,
        len: 0,
        capacity: 16,
    };
    unsafe { causes::record(&mut context, Cause::fail(message, 71)) };
    assert!(unsafe { hirsel_core_isolate_enter(&mut context) }.entered);
    drop(context);
    assert!(
        heap.upgrade().is_none(),
        "dropping a Context must free context-owned heap blocks before closing its heap"
    );
    assert_eq!(parent.available(), before);
}
