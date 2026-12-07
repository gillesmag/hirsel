use crate::{
    Context,
    causes::{self, Causes, Cell},
};
/// An open isolate. Its cell's 32 bytes are debited from the context's current
/// limit (`Funding::isolate_reserve`) until the isolate returns or catches.
pub(crate) struct Reservation {
    pub(crate) storage: causes::ReservedStorage,
    pub(crate) saved: Causes,
    pub(crate) obligation: *mut causes::Resource,
    pub(crate) used: bool,
    /// The stack limit at entry, restored when the isolate returns or catches
    /// (FAIL-17: it takes back the cleanup margin a `Stack` refusal released).
    pub(crate) stack_limit: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IsolateEnter {
    pub entered: bool,
    pub available: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct IsolateCatch {
    pub causes: *mut causes::Cell,
    pub status: u8,
}

fn release_unused(context: &mut Context, storage: causes::ReservedStorage) {
    context.current.isolate_refund();
    context
        .scratch_mut()
        .spare_isolate_cell
        .get_or_insert(storage);
}

/// Reserve the isolate's cause cell. Refusal is a value and leaves the context
/// and cause chain unchanged.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_isolate_enter(context: *mut Context) -> IsolateEnter {
    // SAFETY: the engine owns this task context exclusively at every runtime row.
    unsafe {
        let context = &mut *context;
        if let Err(capacity) = context.current.isolate_reserve() {
            return IsolateEnter {
                entered: false,
                available: capacity.available,
            };
        }
        let saved = std::mem::take(&mut context.causes);
        let obligation = context.active_resource;
        let stack_limit = context.stack_limit;
        let scratch = context.scratch_mut();
        let storage = scratch
            .spare_isolate_cell
            .take()
            .unwrap_or_else(causes::ReservedStorage::new_uninit);
        scratch.isolates.push(Reservation {
            storage,
            saved,
            obligation,
            used: false,
            stack_limit,
        });
        IsolateEnter {
            entered: true,
            available: 0,
        }
    }
}

/// Leave a returned isolate. Its unused reserved cell is refunded before the
/// scope is handed back to its parent and its saved chain is restored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_isolate_leave(context: *mut Context) {
    // SAFETY: the producer closes the top reservation only on a normal body return.
    unsafe {
        let context = &mut *context;
        #[expect(clippy::expect_used, reason = "enter installed the task's scratch")]
        let mut scratch = context.scratch.expect("isolate leave without scratch");
        // SAFETY: the task owns the scratch allocation separately from Context.
        let scratch = scratch.as_mut();
        #[expect(clippy::expect_used, reason = "the producer pairs it with enter")]
        let reservation = scratch.isolates.pop().expect("isolate leave without enter");
        crate::stack::restore(context, reservation.stack_limit);
        context.current.isolate_refund();
        scratch
            .spare_isolate_cell
            .get_or_insert(reservation.storage);
        context.causes = reservation.saved;
    }
}

/// Catch a failed isolate body and transfer its reservation cell according to
/// FAIL-16. Cancellation is passed through with the saved chain prepended.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_isolate_catch(context: *mut Context) -> IsolateCatch {
    // SAFETY: the handler is entered only after the body's cleanup completed.
    unsafe {
        let context = &mut *context;
        #[expect(clippy::expect_used, reason = "the producer pairs it with enter")]
        let reservation = context
            .scratch_mut()
            .isolates
            .pop()
            .expect("isolate catch without enter");
        crate::stack::restore(context, reservation.stack_limit);
        let caught = std::mem::take(&mut context.causes);
        let cancelled = caught.iter().next().is_some_and(|cause| {
            cause.kind() == crate::cause::CANCELLED
                || (cause.kind() == crate::cause::OUT_OF_TIME
                    && crate::steps::is_active(context, cause.message.data.addr() as u64))
        });
        if cancelled {
            release_unused(context, reservation.storage);
            let mut restored = reservation.saved;
            restored.append_chain(caught);
            context.causes = restored;
            return IsolateCatch {
                causes: std::ptr::null_mut(),
                status: 1,
            };
        }

        if caught.iter().any(|c| std::ptr::eq(c, context.root_refusal)) {
            context.root_refusal = std::ptr::null();
        }
        let used = reservation.used;
        if used {
            let cell = reservation
                .storage
                .write(Cell::reserved(context.current.isolate_keep()));
            if context.active_resource.is_null() {
                context.primary = Some(cell);
            } else {
                (*context.active_resource).cell = Some(cell);
            }
        } else {
            release_unused(context, reservation.storage);
        }
        context.causes = reservation.saved;
        IsolateCatch {
            causes: caught.into_raw(),
            status: 0,
        }
    }
}
