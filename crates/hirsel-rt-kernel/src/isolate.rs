use crate::{
    Context,
    causes::{self, Causes, Cell},
};
pub(crate) struct Reservation {
    pub(crate) payer: crate::funding::ReservedPayer,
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

fn release_unused(
    context: &mut Context,
    payer: crate::funding::ReservedPayer,
    storage: causes::ReservedStorage,
) {
    payer.refund(&context.current);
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
        let payer = match context.current.isolate_reserve() {
            Ok(payer) => payer,
            Err(capacity) => {
                return IsolateEnter {
                    entered: false,
                    available: capacity.available,
                };
            }
        };
        let storage = context
            .scratch_mut()
            .spare_isolate_cell
            .take()
            .unwrap_or_else(causes::ReservedStorage::new_uninit);
        let reservation = Reservation {
            payer,
            storage,
            saved: std::mem::take(&mut context.causes),
            obligation: context.active_resource,
            used: false,
            stack_limit: crate::stack::tighten(context, 0),
        };
        context.scratch_mut().isolates.push(reservation);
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
        let reservation = context
            .scratch_mut()
            .isolates
            .pop()
            .expect("isolate leave without enter");
        crate::stack::restore(context, reservation.stack_limit);
        release_unused(context, reservation.payer, reservation.storage);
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
            release_unused(context, reservation.payer, reservation.storage);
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
                .write(Cell::reserved(reservation.payer.into_cell()));
            if context.active_resource.is_null() {
                context.primary = Some(cell);
            } else {
                (*context.active_resource).cell = Some(cell);
            }
        } else {
            release_unused(context, reservation.payer, reservation.storage);
        }
        context.causes = reservation.saved;
        IsolateCatch {
            causes: caught.into_raw(),
            status: 0,
        }
    }
}
