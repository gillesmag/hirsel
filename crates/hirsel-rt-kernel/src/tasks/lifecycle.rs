//! Child task spawn, cancellation, retirement and join entry points.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::*;

#[repr(C)]
struct Spawned {
    task: *mut TaskHandle,
    available: u64,
}
/// # Safety
/// Layout is emitter-produced. Input is initialized X and moves only on success;
/// body consumes it and initializes R only on success. Handle stays with parent.
#[expect(clippy::unwrap_used, reason = "a spawned task has a stack")]
unsafe fn spawn_in(
    stack: &mut Option<Stack>,
    context: *mut Context,
    bytes: u64,
    input: *mut u8,
    body: Body,
    layout: TaskLayout,
    #[cfg(feature = "record")] group: Option<crate::recording::group::Group>,
) -> Spawned {
    // SAFETY: spawn is invoked by the current parent in its exclusive context.
    unsafe {
        crate::process::deny_describe_capability(context);
        before_commit();
        let mut record =
            match Block::new(&*context, charge::task(layout.result.logical, bytes), 1, 8) {
                Ok(record) => record,
                Err(Capacity { available, .. }) => {
                    return Spawned {
                        task: ptr::null_mut(),
                        available,
                    };
                }
            };
        let parent = crate::tasks::current_task();
        let run = (*parent).run;
        let id = (*run).id();
        let child_context = abi::task_child(context, &mut record, bytes, id, (*run).share_heap);
        let (storage, input_slot, result_slot) = Storage::for_task(&mut (*run).spare_task, layout);
        let child = storage.as_ptr().cast::<ChildTask>();
        let task = &raw mut (*child).task;
        let context_slot = (&raw mut (*child).context).cast::<Context>();
        context_slot.write(child_context);
        task.write(Task {
            run,
            key: (*run).tasks.insert(task),
            operation: ptr::null_mut(),
            warm_next: ptr::null_mut(),
            warm_previous: ptr::null_mut(),
            warm: false,
            #[cfg(feature = "record")]
            channel_tape: ChannelTape::None,
            state: State::Ready,
            running: {
                let running = crate::tasks::running::RunningTask::new(id, POLLS_PER_TURN);
                #[cfg(feature = "record")]
                let running = crate::tasks::running::RunningTask {
                    group: group.map(|group| group.child()),
                    ..running
                };
                running
            },
            stack: stack.take(),
            sp: ptr::null_mut(),
            body,
            input: input_slot,
            result: result_slot,
            storage_layout: storage.layout,
            layout,
            failed: 0,
            spawn_site: 0,
            record: Some(abi::ChildRecord::new(record)),
            frame: None,
            stackless: false,
            moved: Moved::Spawned,
            transfer: None,
            holder: std::mem::MaybeUninit::uninit(),
            cursor: 0,
            code_pins: Vec::new(),
            _recipe_pins: layout.pin_recipes(&*context, body),
            sanitizer: hirsel_stack::sanitizer::FiberState::new(),
        });
        // The scheduler's published task now owns the allocation until retire.
        std::mem::forget(storage);
        #[cfg(feature = "record")]
        if let Some(group) = (*task).running.group {
            (*task).running.replay = group.replaying();
            (*task).running.arc_runtime = (*task).running.replay;
        }
        (*task).running.arc_hooks = (*run).arc_hooks(&*task);
        (*task).running.context = context_slot;
        (*(*task).running.context).events = if (*(*task).running.context).events != 0 {
            task.expose_provenance()
        } else {
            0
        };
        ptr::copy_nonoverlapping(input, input_slot, layout.input.bytes);
        (*task).sp = (*task)
            .stack
            .as_ref()
            .unwrap()
            .prepare(start, task.cast(), ptr::null_mut());
        (*task).sanitizer.reset();
        (*run).mounted += 1;
        #[cfg(feature = "prof")]
        prof_created(task, crate::tasks::current_task());
        (*run).ready(task);
        let handle = (*run).tasks.handle((*task).key);
        event(SPAWN, (*task).running.id, bytes);
        Spawned {
            task: handle,
            available: 0,
        }
    }
}
#[repr(C)]
pub struct Spawn {
    pub task: *mut TaskHandle,
    pub available: u64,
    pub status: u8,
}
/// Spawn through the supplied Tasks capability's provider. The reservation
/// admitted by spawn is the child's fresh accounting boundary (CONC-3).
/// # Safety
/// Same operands as `hirsel_core_spawn`, plus a live Tasks grant of this run.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_spawn(
    context: *mut Context,
    tasks: u64,
    bytes: u64,
    input: *mut u8,
    body: Body,
    layout: TaskLayout,
    site: u64,
) -> Spawn {
    // SAFETY: generated operands belong to the active parent and run.
    unsafe {
        // A refused spawn returns its fresh stack to the run's stock.
        let stock = &raw mut (*(*crate::tasks::current_task()).run).stacks;
        let mut stack = Some((*stock).take());
        let spawn = spawn_committed(context, tasks, bytes, input, body, layout, site, &mut stack);
        if let Some(stack) = stack {
            (*stock).recycle(stack);
        }
        spawn
    }
}

/// # Safety
/// As for `hirsel_core_spawn`; stack is taken only by a successful spawn.
#[allow(clippy::too_many_arguments)]
unsafe fn spawn_committed(
    context: *mut Context,
    _tasks: u64,
    bytes: u64,
    input: *mut u8,
    body: Body,
    layout: TaskLayout,
    site: u64,
    stack: &mut Option<Stack>,
) -> Spawn {
    // SAFETY: the caller passes its generated operands through unchanged.
    unsafe {
        #[cfg(feature = "record")]
        let spawned = spawn_in(
            stack,
            context,
            bytes,
            input,
            body,
            layout,
            crate::tasks::running::current_group(),
        );
        #[cfg(not(feature = "record"))]
        let spawned = spawn_in(stack, context, bytes, input, body, layout);
        if !spawned.task.is_null() {
            (*TaskHandle::mounted(spawned.task)).spawn_site = site;
        }
        Spawn {
            task: spawned.task,
            available: spawned.available,
            status: 0,
        }
    }
}

/// # Safety
/// Live unjoined handle owned by this task.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_cancel(_: *mut Context, handle: *mut TaskHandle) {
    if crate::units_lang::is_helper(handle) {
        // SAFETY: the owner's handle pins the helper.
        return unsafe { crate::units_lang::cancel(handle) };
    }
    // SAFETY: the parent retains this local handle across the commit.
    unsafe {
        before_commit();
        cancel_mounted(TaskHandle::mounted(handle));
    }
}

pub(super) unsafe fn cancel_mounted(task: *mut Task) {
    // SAFETY: parent owns the child's handle and requests without touching its stack.
    unsafe {
        #[cfg(feature = "record")]
        if let Some(group) = (*task).running.group
            && !crate::tasks::running::current_group().is_some_and(|source| source.same(group))
        {
            if (*task).state != State::Ended {
                (*(*task).run).outside_cancels.push((*task).key);
            }
            event(CANCEL, (*task).running.id, 0);
            return;
        }
        cancel_flag(task).store(true, Ordering::Release);
        if (*task).state == State::Provider {
            (*(*task).run).cancels.push((*task).key);
        }
        let source = crate::tasks::current_task();
        if !source.is_null() {
            record_event(source, CANCEL, (*task).running.id, 0);
        }
        (*(*task).run).wake_cancelled(task);
        if !source.is_null() {
            poll_event(source, CANCEL, 0);
        }
    }
}
pub(super) unsafe fn retire(task: *mut Task) {
    // SAFETY: task ended, is not queued, and its sole handle is being consumed.
    unsafe {
        let run = (*task).run;
        (*run).unmark_warm(task);
        (*run).tasks.retire((*task).key);
        let backing = Storage {
            pointer: NonNull::new_unchecked(task.cast()),
            layout: (*task).storage_layout,
        };
        ptr::drop_in_place(task.cast::<ChildTask>());
        if backing.layout.size() <= MAX_SPARE_TASK_BYTES {
            (*run).spare_task = Some(backing);
        }
    }
}
#[repr(C)]
pub struct Join {
    pub kind: u8,
    pub causes: *mut Cell,
    pub status: u8,
}
/// # Safety
/// Live handle and writable R destination; caller consumes the handle only when
/// status is zero. On cancellation it remains owned for failure cleanup.
#[unsafe(no_mangle)]
#[expect(clippy::unreachable, reason = "join::<false> never parks")]
pub unsafe extern "C" fn hirsel_core_join(
    context: *mut Context,
    task: *mut TaskHandle,
    result: *mut u8,
    site: u64,
) -> Join {
    // SAFETY: by the contract; the stackful form never parks returning.
    unsafe { join::<false>(context, task, result, site, false) }.unwrap_or_else(|| unreachable!())
}
/// The returnable form of `join` (`RtOp::Returnable`): `word` is the
/// caller's child word, 1 while the join waits with the stack given back.
/// # Safety
/// As `hirsel_core_join`, in a task that runs a returnable root; a resume
/// passes the same handle and destination.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_join_rec(
    context: *mut Context,
    word: *mut u64,
    task: *mut TaskHandle,
    result: *mut u8,
    site: u64,
) -> Join {
    let parked = Join {
        kind: 0,
        causes: ptr::null_mut(),
        status: 0,
    };
    // SAFETY: by the contract.
    unsafe {
        let joined = join::<true>(context, task, result, site, *word != 0);
        returned(word, joined, parked)
    }
}
/// `REC` parks with the stack given back (None). A task join's resume runs
/// its loop again from the top, as the stackful form's next iteration does.
#[inline(always)]
unsafe fn join<const REC: bool>(
    context: *mut Context,
    handle: *mut TaskHandle,
    result: *mut u8,
    site: u64,
    resumed: bool,
) -> Option<Join> {
    if crate::units_lang::is_helper(handle) {
        // SAFETY: as below, for a helper's handle.
        return unsafe { crate::units_lang::join::<REC>(context, handle, result, site, resumed) };
    }
    // SAFETY: parent owns task throughout waits, no references survive switches.
    unsafe {
        let task = loop {
            before_commit();
            if check_cancel(context, site) != 0 {
                return Some(Join {
                    kind: 0,
                    causes: ptr::null_mut(),
                    status: 1,
                });
            }
            let task = TaskHandle::mounted(handle);
            if (*task).state == State::Ended {
                break task;
            }
            if REC {
                park_returning(
                    crate::tasks::current_task(),
                    Task::joiners(task),
                    #[cfg(feature = "prof")]
                    (Reason::Join, (*task).running.id),
                );
                return None;
            }
            park(
                Task::joiners(task),
                #[cfg(feature = "prof")]
                (Reason::Join, (*task).running.id),
            );
        };
        Some(joined(task, handle, result))
    }
}
