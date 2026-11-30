//! A root run held between dispatcher turns (PACK-18).
use super::*;
#[path = "parked_root.rs"]
mod parked;
use parked::ParkedRoot;
#[path = "run_state.rs"]
mod state;
use state::RunOperations;

/// The root owns its storage and wait identity across worker turns.
pub(crate) struct RootRun {
    operations: Option<Box<RunOperations>>,
    root: Option<ParkedRoot>,
}

/// Mount-only references. A standalone root keeps its membership and any
/// lazily created language Unit here for the lifetime of the scheduler.
pub(crate) struct RootBindings<'a> {
    directory: std::pin::Pin<&'a Continuations>,
    unit: Option<&'a mut crate::units_lang::LangUnit>,
    owned: *mut crate::units_lang::LangUnit,
    pub(crate) member: Option<Member>,
}

impl<'a> RootBindings<'a> {
    pub(crate) fn new(
        directory: std::pin::Pin<&'a Continuations>,
        unit: Option<&'a mut crate::units_lang::LangUnit>,
    ) -> Self {
        Self {
            directory,
            unit,
            owned: ptr::null_mut(),
            member: None,
        }
    }

    fn lang(&mut self) -> *mut crate::units_lang::LangUnit {
        self.unit.as_deref_mut().map_or(self.owned, ptr::from_mut)
    }
}

impl Drop for RootBindings<'_> {
    fn drop(&mut self) {
        if !self.owned.is_null() {
            // SAFETY: the standalone scheduler transferred this Unit at unmount.
            unsafe { crate::units_lang::LangUnit::end_root(self.owned) };
        }
    }
}

/// The running task's unit (units_lang), made at its run's first unit
/// operation.
/// # Safety
/// A task is running and holds the commit.
pub(crate) unsafe fn lang_unit() -> *mut crate::units_lang::LangUnit {
    // SAFETY: forwarded from the active task or callback.
    unsafe { lang_unit_for(crate::tasks::current_task()) }
}

/// # Safety
/// `task` is the active task, or null in a callback.
#[inline(always)]
pub(crate) unsafe fn lang_unit_for(task: *mut Task) -> *mut crate::units_lang::LangUnit {
    // SAFETY: the running task pins its run.
    unsafe {
        if !task.is_null() && !(*(*task).run).lang.is_null() {
            return (*(*task).run).lang;
        }
        lang_unit_slow(task)
    }
}
/// # Safety
/// As `lang_unit_for`.
#[cold]
#[inline(never)]
unsafe fn lang_unit_slow(mut task: *mut Task) -> *mut crate::units_lang::LangUnit {
    if task.is_null() {
        task = CALLBACK_TASK.get();
    }
    if task.is_null() {
        hirsel_rt_kernel::run_stop::stop_static(b"UnitOutsideTask");
    }
    // SAFETY: the running task pins its run.
    unsafe {
        let run = (*task).run;
        if (*run).lang.is_null() {
            (*run).lang = crate::units_lang::root_unit(&(*run).readies);
            (*run).lang_owned = true;
        }
        (*run).lang
    }
}

/// Cancel the currently mounted root while processing its Unit's arrival.
/// # Safety
/// The supplied directory belongs to the dispatcher taking the arrival.
/// A guest or provider callback takes from its own currently mounted run.
pub(crate) unsafe fn cancel_root(directory: Option<&Continuations>) {
    unsafe {
        let directory = directory.or_else(|| {
            let task = current_task();
            let task = if task.is_null() {
                CALLBACK_TASK.get()
            } else {
                task
            };
            task.as_ref().map(|t| &*(*t.run).tasks)
        });
        if let Some(root) = directory.and_then(|d| d.resolve(TaskKey::ROOT)) {
            before_commit();
            cancel_mounted(root.as_ptr());
        }
    }
}

/// The admitting worker passes this straight into the first guest turn.
pub(crate) struct FirstTurn {
    body: Body,
    stack: Stack,
}

/// Only these fields of a root descriptor survive a stack-free park. Local
/// children keep their own storage and resolve the root through its slot.
struct RootContinuation {
    running: hirsel_rt_kernel::tasks::running::RunningTask,
    #[cfg(feature = "record")]
    channel_tape: ChannelTape,
    state: State,
    operation: *mut Operation,
    frame: Option<FrameRecord>,
    moved: Moved,
    body: Body,
    code_pins: Vec<(u64, hirsel_rt_kernel::code::CodePin)>,
}

/// Bind the scheduler and reserve its first guarded stack before guest entry.
unsafe fn open_root(
    bindings: &mut RootBindings<'_>,
    context: *mut Context,
    provider: SchedulerProvider,
    group: UnitGroup,
) -> Result<(RunOperations, Registered, Stack), hirsel_rt_kernel::run_stop::EndReason> {
    use hirsel_rt_kernel::run_stop::EndReason;
    let unit = &mut bindings.unit;
    let member = bindings
        .member
        .get_or_insert_with(|| Member::of(RunView::new()));
    let view = Some(member.view());
    let key = hirsel_rt_kernel::unit::current_key();
    let readies = match unit.as_ref() {
        Some(unit) => unit.bind_readies(key, view),
        None => Readies::standalone(key, view),
    };
    let mut operations = RunOperations {
        test_chooser: if unit.is_none() {
            #[cfg(feature = "record")]
            let unrecorded = group.is_none();
            #[cfg(not(feature = "record"))]
            let unrecorded = true;
            unrecorded.then(TestChooser::from_launch).flatten()
        } else {
            None
        },
        provider,
        #[cfg(any(test, feature = "testing"))]
        script: hirsel_rt_kernel::schedule_script::installed(),
        #[cfg(feature = "record")]
        tape: group,
        ..Default::default()
    };
    if let Some(unit) = unit {
        unit.ctx.port.arm();
    }
    // A helper's entry can carry sockets already registered for this unit.
    // SAFETY: the caller pins the context and its registry through the run.
    if let Some(sockets) = unsafe { (*context).host_files.existing().as_mut() }
        && let Some(poller) = sockets.active_poller()
    {
        operations.net = sockets;
        readies.set_thread_poller(Some(poller));
    }
    let registered = Registered::new(readies);
    let root_stack = crate::units::Stock::default()
        .try_take()
        .map_err(EndReason::RunStop)?;
    Ok((operations, registered, root_stack))
}

impl RootContinuation {
    fn start(body: Body) -> Self {
        Self {
            running: hirsel_rt_kernel::tasks::running::RunningTask::new(0, POLLS_PER_TURN),
            #[cfg(feature = "record")]
            channel_tape: ChannelTape::None,
            state: State::Ready,
            operation: ptr::null_mut(),
            frame: None,
            moved: Moved::Spawned,
            body,
            code_pins: Vec::new(),
        }
    }
}

impl RootRun {
    /// Make the run and ready its root.
    /// # Safety
    /// As for [`run_root`]. The caller owns the pinned directory, host registry and code through
    /// the end of the run.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn begin(
        bindings: &mut RootBindings<'_>,
        context: *mut Context,
        body: Body,
        provider: SchedulerProvider,
        group: UnitGroup,
    ) -> Result<(Self, Registered, FirstTurn), hirsel_rt_kernel::run_stop::EndReason> {
        let (operations, registered, root_stack) =
            unsafe { open_root(bindings, context, provider, group)? };
        Ok((
            Self {
                operations: operations.store(None),
                root: None,
            },
            registered,
            FirstTurn {
                body,
                stack: root_stack,
            },
        ))
    }

    /// The worker pins the root descriptor in this call until all guest
    /// stacks have returned or the run ends. A stackful park suspends this
    /// call with its storage intact.
    /// # Safety
    /// The caller holds this run's sole scheduling turn.
    pub(crate) unsafe fn turn<const VACATE: bool>(
        &mut self,
        context: *mut Context,
        homes: &RootHomes<impl HomeLayout>,
        bindings: &mut RootBindings<'_>,
        first: Option<FirstTurn>,
        readies: Readies,
    ) -> Turn<Result<u8, hirsel_rt_kernel::run_stop::EndReason>> {
        let (continuation, stack, extensions, resume) = match first {
            Some(start) => (
                RootContinuation::start(start.body),
                Some(start.stack),
                None,
                Resume::Fresh,
            ),
            None => {
                let waiting = self.root.take().expect("parked root");
                let resume = waiting.resume;
                let (root, extensions) = waiting.mount(homes.owner());
                (root, None, extensions, resume)
            }
        };
        let first = stack.is_some();
        let mut operation_storage = self.operations.take();
        let operations = operation_storage
            .as_deref_mut()
            .map(std::mem::take)
            .unwrap_or_default();
        let worker = operations.mount(bindings, readies, first, VACATE);
        unsafe {
            dispatch_root::<VACATE>(
                context,
                homes,
                bindings,
                worker,
                continuation,
                stack,
                Some(self),
                resume,
                operation_storage,
                extensions,
            )
        }
    }
}

/// A thread-bound root keeps its dispatcher on the caller's stack through END.
/// Only a worker that can vacate has somewhere to save a returned continuation.
#[allow(clippy::too_many_arguments)]
unsafe fn dispatch_root<const VACATE: bool>(
    context: *mut Context,
    homes: &RootHomes<impl HomeLayout>,
    bindings: &mut RootBindings<'_>,
    mut worker: Scheduler,
    continuation: RootContinuation,
    stack: Option<Stack>,
    mut parked: Option<&mut RootRun>,
    mut resume: Resume,
    operation_storage: Option<Box<RunOperations>>,
    extensions: Option<Box<parked::Extensions>>,
) -> Turn<Result<u8, hirsel_rt_kernel::run_stop::EndReason>> {
    let first = stack.is_some();
    let descriptor = ValueLayout {
        bytes: homes.owner().shape().input,
        align: 16,
        logical: 0,
        clean: None,
    };
    let run = &mut worker;
    if VACATE && resume == Resume::Port {
        // Restore the route before guest entry: a provider may publish its
        // token inside issue, before the operation has installed its arm.
        hirsel_rt_kernel::readiness::register(&run.readies);
        resume = Resume::Idle;
    }
    let dispatcher = &raw mut *run;
    // SAFETY: these children are off CPU and the Unit owns their descriptors.
    run.tasks
        .children(|task| unsafe { (*task).run = dispatcher });
    let mut root = Task {
        running: continuation.running,
        run,
        key: TaskKey::ROOT,
        operation: continuation.operation,
        warm_next: ptr::null_mut(),
        warm_previous: ptr::null_mut(),
        warm: false,
        #[cfg(feature = "record")]
        channel_tape: continuation.channel_tape,
        state: continuation.state,
        stack,
        sp: ptr::null_mut(),
        body: continuation.body,
        input: homes.input(),
        result: homes.result(),
        storage_layout: Layout::new::<Task>(),
        layout: TaskLayout {
            input: descriptor,
            result: ValueLayout {
                bytes: homes.owner().shape().result,
                ..descriptor
            },
        },
        failed: 0,
        record: None,
        frame: continuation.frame,
        stackless: false,
        moved: continuation.moved,
        transfer: None,
        holder: std::mem::MaybeUninit::uninit(),
        cursor: 0,
        code_pins: continuation.code_pins,
        _recipe_pins: Box::default(),
        sanitizer: hirsel_stack::sanitizer::FiberState::new(),
    };
    let pointer = &raw mut root;
    root.running.context = context;
    run.tasks.mount_root(pointer);
    // SAFETY: the Unit's claim pins this descriptor throughout dispatch.
    // The directory, host events and Unit forget it before this call returns.
    unsafe {
        (*context).events = pointer.expose_provenance();
        if first {
            #[cfg(feature = "record")]
            run.tape
                .inspect(|&group| tape_tasks::join(&mut root, group));
            root.sp = root
                .stack
                .as_ref()
                .unwrap()
                .prepare(start, pointer.cast(), ptr::null_mut());
            root.sanitizer.reset();
            #[cfg(feature = "prof")]
            prof_created(pointer, ptr::null_mut());
            root.running.arc_hooks = run.arc_hooks(&root);
            run.ready(pointer);
        }
        let turn =
            RunPtr(run).dispatch_serial(pointer, if VACATE { Some(&mut resume) } else { None });
        let outcome = match turn {
            Turn::Parked(deadline) if VACATE => {
                // A sole language waiter with no operation token receives its
                // arrival through the Unit port. Its quiet connection still
                // counts in the run view. Schedulers with cell or provider
                // arms stay registered for quiescence and token delivery.
                // Execution stop also wakes the Unit through its directory.
                let state = parked.as_deref_mut().expect("vacating root");
                if matches!(turn, Turn::Parked(None))
                    && root.state == State::Waiting
                    && run.tasks.first_task() == pointer
                    && run.parked.is_empty()
                    && run.net.is_null()
                    && !run.shared.waits()
                    && !run.readies.outside()
                    && run.lang_waits()
                {
                    hirsel_rt_kernel::readiness::unregister(&run.readies);
                    run.readies.release_empty();
                    resume = Resume::Port;
                }
                root.running.context = ptr::null_mut();
                debug_assert!(root.stack.is_none() && root.transfer.is_none() && !root.warm);
                state.root = Some(ParkedRoot::park(
                    RootContinuation {
                        running: root.running,
                        #[cfg(feature = "record")]
                        channel_tape: root.channel_tape,
                        state: root.state,
                        operation: root.operation,
                        frame: root.frame.take(),
                        moved: root.moved,
                        body: root.body,
                        code_pins: root.code_pins,
                    },
                    resume,
                    homes.owner(),
                    extensions,
                ));
                Turn::Parked(deadline)
            }
            Turn::Parked(_) => unreachable!("parked a run that cannot vacate"),
            Turn::Done(()) => {
                let result = if hirsel_rt_kernel::run_stop::is_ended() {
                    Err(stop::teardown_ended(run, pointer))
                } else {
                    Ok(root.failed)
                };
                Turn::Done(result)
            }
        };
        run.tasks.mount_root(ptr::null_mut());
        (*context).events = 0;
        if !run.lang.is_null() {
            if matches!(turn, Turn::Done(())) && run.lang_owned {
                crate::units_lang::LangUnit::end_root(run.lang);
                run.lang = ptr::null_mut();
            }
        }
        bindings.owned = if run.lang_owned {
            run.lang
        } else {
            ptr::null_mut()
        };
        if VACATE && matches!(turn, Turn::Parked(_)) {
            debug_assert!(run.runnable.is_empty() && run.mounted == 0 && run.warm.is_null());
            run.tasks.children(|task| (*task).run = ptr::null_mut());
            parked.expect("vacating root").operations =
                RunOperations::park(worker, operation_storage);
        }
        outcome
    }
}

impl Continuations {
    /// Switch allocation custody while every task in this helper is off CPU.
    /// Each context in the creation list borrows the serial dispatcher's heap.
    /// # Safety
    /// The caller has sole custody of the run and any supplied open heap.
    pub(crate) unsafe fn bind_helper_heap(
        &self,
        context: &mut Context,
        heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
    ) {
        // SAFETY: the dispatcher keeps all listed tasks and contexts pinned.
        unsafe {
            Self::bind_context(context, heap);
            self.children(|task| Self::bind_context((*task).running.context, heap));
        }
    }

    unsafe fn bind_context(
        context: *mut Context,
        heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
    ) {
        // SAFETY: the helper has exclusive custody of its contexts between turns.
        unsafe {
            if let Some(heap) = heap {
                (*context).share_heap(Arc::clone(heap));
            } else {
                (*context).detach_shared_heap();
            }
        }
    }
}

/// The root scheduler loop of [`run_root_with_unit_contained`].
/// # Safety
/// As for [`run_root`].
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn run_root_scheduler(
    context: *mut Context,
    body: Body,
    argument: *mut u8,
    destination: *mut u8,
    input_bytes: usize,
    result_bytes: usize,
    provider: SchedulerProvider,
    unit: Option<&mut crate::units_lang::LangUnit>,
    group: UnitGroup,
) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
    use hirsel_rt_kernel::run_stop::EndReason;
    #[cfg(feature = "prof")]
    let _worker_profile = prof::Worker::enter();
    hirsel_rt_kernel::fiber::arm_embedded().map_err(|e| EndReason::RunStop(e.into()))?;
    let _alt =
        hirsel_rt_kernel::fiber::Alternate::install_if_needed().map_err(EndReason::RunStop)?;
    // SAFETY: forwarded caller contract; the run stays on this stack's turn.
    unsafe {
        let homes = RootHomes::new(input_bytes, result_bytes).map_err(EndReason::RunStop)?;
        ptr::copy_nonoverlapping(argument, homes.input(), input_bytes);
        let directory = std::pin::pin!(Continuations::default());
        let mut bindings = RootBindings::new(directory.as_ref(), unit);
        let (operations, registered, stack) = open_root(&mut bindings, context, provider, group)?;
        let worker = operations.mount(&mut bindings, registered.waiter().clone(), true, false);
        let Turn::Done(result) = dispatch_root::<false>(
            context,
            &homes,
            &mut bindings,
            worker,
            RootContinuation::start(body),
            Some(stack),
            None,
            Resume::Fresh,
            None,
            None,
        ) else {
            unreachable!("thread-bound run vacated")
        };
        let failed = result?;
        drop(registered);
        if failed == 0 {
            ptr::copy_nonoverlapping(homes.result(), destination, result_bytes);
        }
        Ok(failed)
    }
}

/// What a run that keeps an OS thread of its own holds while it dispatches
/// there: a pooled Unit's worker already holds each of these.
pub(crate) struct OwnThread {
    _alt: Option<hirsel_rt_kernel::fiber::Alternate>,
    #[cfg(feature = "prof")]
    _worker_profile: prof::Worker,
    _children: stop::UnitThreads,
}

impl OwnThread {
    pub(crate) fn enter() -> Result<Self, hirsel_rt_kernel::run_stop::Stop> {
        let _children = stop::UnitThreads::enter();
        #[cfg(feature = "prof")]
        let _worker_profile = prof::Worker::enter();
        hirsel_rt_kernel::fiber::arm_embedded().map_err(hirsel_rt_kernel::run_stop::Stop::from)?;
        Ok(Self {
            _alt: hirsel_rt_kernel::fiber::Alternate::install_if_needed()?,
            #[cfg(feature = "prof")]
            _worker_profile,
            _children,
        })
    }
}

/// How a dispatcher turn ended.
pub(crate) enum Turn<T = ()> {
    /// The root ended or the execution stopped.
    Done(T),
    /// The run waits with nothing on any stack, until a wake or the deadline.
    Parked(Option<u64>),
}

/// Where the dispatcher continues after a turn that ended `Parked`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Resume {
    Fresh,
    /// After the park of a run that waits on its sockets.
    Net,
    /// After the park in `Scheduler::idle`.
    Idle,
    /// The Unit port holds the only wake for this stack-free idle turn.
    Port,
}

impl crate::HostPool {
    /// Start a checked root in its installed execution. Retirement runs on a worker's
    /// host stack after the last Unit, including helpers, has left the execution.
    ///
    /// # Safety
    /// The host pins the entry and every configuration pointer with the retirement
    /// closure, including during refusal. The grants must match the checked entry.
    /// The callback runs on a pool worker and must return without waiting for that pool.
    pub unsafe fn admit_entry(
        &self,
        execution: Arc<crate::run_stop::Execution>,
        config: hirsel_rt_kernel::process::Config,
        entry: hirsel_rt_kernel::process::Entry,
        ended: impl FnOnce(
            &mut crate::run_stop::ContainedWorker,
            Result<u8, hirsel_rt_kernel::run_stop::EndReason>,
        ) + Send
        + 'static,
    ) -> std::io::Result<()> {
        use hirsel_rt_kernel::run_stop::EndReason;
        // The child context of a helper borrows the root's configuration. Keep the
        // configuration and the callback that closes its grants until they all retire.
        struct Root {
            config: hirsel_rt_kernel::process::Config,
            result: std::sync::OnceLock<Result<u8, EndReason>>,
        }
        // SAFETY: admission transfers the pinned entry and grants under the caller's
        // contract. Only the root enters the guest, and retirement follows its last user.
        unsafe impl Send for Root {}
        struct RootRef(std::ptr::NonNull<Root>);
        // SAFETY: retirement owns the Box until this Unit and every helper finishes.
        unsafe impl Send for RootRef {}
        if !execution.is_contained() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let close = config.close_grants;
        let root = Box::new(Root {
            config: hirsel_rt_kernel::process::Config {
                close_grants: None,
                ..config
            },
            result: std::sync::OnceLock::new(),
        });
        let pinned = RootRef(std::ptr::NonNull::from(root.as_ref()));
        let retiring = execution.clone();
        crate::units::admit_root(
            execution,
            crate::units::one_turn(move || {
                let pinned = pinned;
                // SAFETY: retirement keeps the backing allocation on its host-side record.
                let root = unsafe { pinned.0.as_ref() };
                let domain =
                    crate::run_stop::current_execution().expect("dispatched Unit execution");
                let status = match domain.end_reason() {
                    Some(reason) => Err(reason),
                    None => unsafe {
                        hirsel_rt_kernel::process::run_pinned_root(&root.config, entry)
                    },
                };
                let _ = root.result.set(status);
            }),
            Box::new(move || {
                let root = root;
                let outcome = retiring
                    .end_reason()
                    .map(Err)
                    .or_else(|| root.result.get().copied());
                // SAFETY: the caller pins the grants; all Units that used them have retired.
                if let Some(close) = close {
                    unsafe { close(root.config.state) }
                }
                crate::run_stop::ContainedWorker::on_worker(|worker| {
                    ended(
                        worker,
                        outcome.expect("retired serving root returned or stopped"),
                    );
                });
            }),
        )
    }
}

#[test]
fn root_descriptor_is_bound_only_while_its_worker_owns_the_turn() {
    unsafe extern "C" fn body(context: *mut Context, out: *mut u8, _: *mut u8) -> u8 {
        // SAFETY: the dispatcher mounted the context and pins the word until return.
        unsafe { out.cast::<usize>().write((*context).events) };
        assert_eq!(unsafe { (*context).events }, super::current_task().addr());
        0
    }
    let mut context = crate::context::new(4096);
    // SAFETY: the context and result stay live through the final turn.
    unsafe {
        let directory = std::pin::pin!(Continuations::default());
        let homes = RootHomes::new(0, size_of::<usize>()).unwrap();
        let mut bindings = RootBindings::new(directory.as_ref(), None);
        let (mut run, registration, first) = RootRun::begin(
            &mut bindings,
            &raw mut context,
            body,
            SchedulerProvider::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(context.events, 0, "an unclaimed run has no mounted Task");
        assert!(matches!(
            run.turn::<false>(
                &raw mut context,
                &homes,
                &mut bindings,
                Some(first),
                registration.waiter().clone()
            ),
            Turn::Done(Ok(0))
        ));
        assert_eq!(context.events, 0, "worker released its descriptor");
        drop(run);
        assert_ne!(homes.result().cast::<usize>().read(), 0);
    }
}
