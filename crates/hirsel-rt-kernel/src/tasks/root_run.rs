//! A root run held between dispatcher turns (PACK-18).
use super::*;
#[path = "parked_root.rs"]
mod parked;
use parked::ParkedRoot;
#[path = "run_state.rs"]
pub mod state;
use state::RunOperations;

/// The root owns its storage and wait identity across worker turns.
pub struct RootRun {
    root: Option<ParkedRoot>,
}

/// What a parked helper run keeps only while it has it: live operations,
/// parked extensions and join resources. They wait in the Unit's claim-only
/// extensions, so the helper record keeps no pointer for any of them.
#[derive(Default)]
pub struct RunSpill {
    operations: Option<Box<RunOperations>>,
    parked: Option<Box<parked::Extensions>>,
    pub(crate) resources: Option<Box<crate::units_lang::HelperResources>>,
}

impl RunSpill {
    /// An abandoned run drops its operations before its root frame.
    pub(crate) fn take_operations(&mut self) -> Option<impl Sized> {
        self.operations.take()
    }
}

impl RootRun {
    /// Take the parked ABI's custody, which only a parked root can hold.
    pub fn take_abi(&mut self) -> Option<crate::context::ParkedControl> {
        self.root.as_mut().and_then(|root| root.abi.take())
    }

    /// Hand the ABI's custody to the root this turn parked. A run that kept
    /// no root returns it, so the caller still owns it.
    pub fn keep_abi(
        &mut self,
        control: crate::context::ParkedControl,
    ) -> Result<(), crate::context::ParkedControl> {
        match self.root.as_mut() {
            Some(root) => {
                debug_assert!(root.abi.is_none());
                root.abi = Some(control);
                Ok(())
            }
            None => Err(control),
        }
    }
}

/// Where a run keeps its spill between turns.
pub trait SpillHome {
    /// The spill, created only when `install` asks to store into it.
    /// # Safety
    /// The caller owns the run's sole scheduling turn.
    #[allow(clippy::mut_from_ref)]
    unsafe fn spill(&self, install: bool) -> Option<&mut RunSpill>;
}

impl SpillHome for crate::units::Unit {
    unsafe fn spill(&self, install: bool) -> Option<&mut RunSpill> {
        let extensions = if install {
            Some(self.extensions())
        } else {
            self.installed_extensions()
        };
        // SAFETY: only the claim owner touches the spill.
        extensions.map(|extensions| unsafe { &mut *extensions.spill.get() })
    }
}

/// A run with no Unit keeps its spill in the caller's cell.
impl SpillHome for std::cell::UnsafeCell<RunSpill> {
    unsafe fn spill(&self, _: bool) -> Option<&mut RunSpill> {
        // SAFETY: the caller owns the turn, so no other borrow exists.
        Some(unsafe { &mut *self.get() })
    }
}

/// Mount-only references. A standalone root keeps its membership and any
/// lazily created language Unit here for the lifetime of the scheduler.
pub struct RootBindings<'a> {
    directory: DirectoryRef,
    unit: Option<&'a mut crate::units_lang::LangUnit>,
    owned: *mut crate::units_lang::LangUnit,
    pub(crate) member: Option<Member>,
    #[cfg(feature = "record")]
    root_charge: u64,
}

impl<'a> RootBindings<'a> {
    pub fn new(directory: DirectoryRef, unit: Option<&'a mut crate::units_lang::LangUnit>) -> Self {
        Self {
            directory,
            unit,
            owned: ptr::null_mut(),
            member: None,
            #[cfg(feature = "record")]
            root_charge: 0,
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
        crate::run_stop::stop_static(b"UnitOutsideTask");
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
            task.as_ref().map(|t| &**(*t.run).tasks)
        });
        if let Some(root) = directory.and_then(Continuations::root) {
            before_commit();
            cancel_mounted(root.as_ptr());
        }
    }
}

/// The admitting worker passes this straight into the first guest turn.
pub struct FirstTurn {
    body: Body,
    stack: Stack,
    operations: Option<Box<RunOperations>>,
}

/// Only these fields of a root descriptor survive a stack-free park. Local
/// children keep their own storage and resolve the root through its slot.
struct RootContinuation {
    running: crate::tasks::running::RunningTask,
    #[cfg(feature = "record")]
    channel_tape: ChannelTape,
    state: State,
    operation: *mut Operation,
    frame: Option<FrameRecord>,
    moved: Moved,
    body: Body,
    code_pins: Vec<(u64, crate::code::CodePin)>,
}

/// Bind the scheduler and reserve its first guarded stack before guest entry.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
unsafe fn open_root(
    bindings: &mut RootBindings<'_>,
    context: *mut Context,
    provider: SchedulerProvider,
    group: UnitGroup,
) -> Result<(RunOperations, Registered, Stack), crate::run_stop::EndReason> {
    use crate::run_stop::EndReason;
    let unit = &mut bindings.unit;
    let member = bindings
        .member
        .get_or_insert_with(|| Member::of(RunView::new()));
    let view = Some(member.view());
    let key = crate::unit::current_key();
    let readies = match unit.as_ref() {
        Some(unit) => unit.bind_readies(key, view),
        None => Readies::standalone(key, view),
    };
    let mut operations = RunOperations {
        test_chooser: {
            #[cfg(feature = "record")]
            let unrecorded = group.is_none();
            #[cfg(not(feature = "record"))]
            let unrecorded = true;
            if unrecorded {
                #[cfg(feature = "sim-world")]
                let sim_chooser =
                    crate::sim_hooks::intra_unit_task_seed().map(TestChooser::from_seed);
                #[cfg(not(feature = "sim-world"))]
                let sim_chooser = None;
                sim_chooser.or_else(|| unit.is_none().then(TestChooser::from_launch).flatten())
            } else {
                None
            }
        },
        provider,
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        script: crate::schedule_script::installed(),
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
            running: crate::tasks::running::RunningTask::new(0, POLLS_PER_TURN),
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
    pub unsafe fn begin(
        bindings: &mut RootBindings<'_>,
        context: *mut Context,
        body: Body,
        provider: SchedulerProvider,
        group: UnitGroup,
    ) -> Result<(Self, Registered, FirstTurn), crate::run_stop::EndReason> {
        let (operations, registered, root_stack) =
            unsafe { open_root(bindings, context, provider, group)? };
        Ok((
            Self { root: None },
            registered,
            FirstTurn {
                body,
                stack: root_stack,
                operations: operations.store(None),
            },
        ))
    }

    /// The worker pins the root descriptor in this call until all guest
    /// stacks have returned or the run ends. A stackful park suspends this
    /// call with its storage intact.
    /// # Safety
    /// The caller holds this run's sole scheduling turn, which owns `unit`'s spill.
    #[expect(clippy::expect_used, reason = "a parked root waits here")]
    pub unsafe fn turn<const VACATE: bool>(
        &mut self,
        unit: &impl SpillHome,
        context: *mut Context,
        homes: &RootHomes<impl HomeLayout>,
        bindings: &mut RootBindings<'_>,
        first: Option<FirstTurn>,
        readies: Readies,
    ) -> Turn<Result<u8, crate::run_stop::EndReason>> {
        let (continuation, stack, extensions, resume, mut operation_storage) = match first {
            Some(start) => (
                RootContinuation::start(start.body),
                Some(start.stack),
                None,
                Resume::Fresh,
                start.operations,
            ),
            None => {
                let waiting = self.root.take().expect("parked root");
                let resume = waiting.resume;
                // SAFETY: the caller owns the claim.
                let spill = unsafe { unit.spill(false) };
                let (parked, operations) = spill
                    .map(|spill| (spill.parked.take(), spill.operations.take()))
                    .unwrap_or_default();
                let (root, extensions) = waiting.mount(homes.owner(), parked);
                (root, None, extensions, resume, operations)
            }
        };
        let first = stack.is_some();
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
                Some((self, unit)),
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
#[expect(
    clippy::expect_used,
    clippy::unreachable,
    clippy::unwrap_used,
    reason = "a vacating root holds its unit"
)]
unsafe fn dispatch_root<const VACATE: bool>(
    context: *mut Context,
    homes: &RootHomes<impl HomeLayout>,
    bindings: &mut RootBindings<'_>,
    mut worker: Scheduler,
    continuation: RootContinuation,
    stack: Option<Stack>,
    mut parked: Option<(&mut RootRun, &impl SpillHome)>,
    mut resume: Resume,
    operation_storage: Option<Box<RunOperations>>,
    extensions: Option<Box<parked::Extensions>>,
) -> Turn<Result<u8, crate::run_stop::EndReason>> {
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
        crate::readiness::register(&run.readies);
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
        spawn_site: 0,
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
                let (state, unit) = parked.as_mut().expect("vacating root");
                if matches!(turn, Turn::Parked(None))
                    && root.state == State::Waiting
                    && run.tasks.first_task() == pointer
                    && run.parked.is_empty()
                    && run.net.is_null()
                    && !run.shared.waits()
                    && !run.readies.outside()
                    && run.lang_waits()
                {
                    crate::readiness::unregister(&run.readies);
                    run.readies.release_empty();
                    resume = Resume::Port;
                }
                root.running.context = ptr::null_mut();
                debug_assert!(root.stack.is_none() && root.transfer.is_none() && !root.warm);
                let (waiting, extensions) = ParkedRoot::park(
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
                );
                state.root = Some(waiting);
                if extensions.is_some() {
                    unit.spill(true).expect("installed spill").parked = extensions;
                }
                Turn::Parked(deadline)
            }
            Turn::Parked(_) => unreachable!("parked a run that cannot vacate"),
            Turn::Done(()) => {
                let result = if crate::run_stop::is_ended() {
                    Err(stop::teardown_ended(run, pointer))
                } else {
                    Ok(root.failed)
                };
                Turn::Done(result)
            }
        };
        run.tasks.mount_root(ptr::null_mut());
        (*context).events = 0;
        // Read the root unit's charge before `end_root` drains replay's kept
        // survivors and counted charges or drops `UnitCharges` (recording.md,
        // `END`).
        #[cfg(feature = "record")]
        if run.tape.is_some() && matches!(outcome, Turn::Done(Ok(_))) {
            bindings.root_charge = (*context).current.payer().usage().0;
        }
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
            debug_assert!(run.runnable.is_empty() && run.mounted == 0 && run.warm_stacks_empty());
            run.tasks.children(|task| (*task).run = ptr::null_mut());
            let operations = RunOperations::park(worker, operation_storage);
            if operations.is_some() {
                let (_, unit) = parked.expect("vacating root");
                unit.spill(true).expect("installed spill").operations = operations;
            }
        }
        outcome
    }
}

impl DirectoryRef {
    /// Switch allocation custody while every task in this helper is off CPU.
    /// Each context in the creation list borrows the serial dispatcher's heap.
    /// # Safety
    /// The caller has sole custody of the run and any supplied open heap.
    pub(crate) unsafe fn bind_helper_heap(
        &self,
        context: &mut Context,
        heap: Option<&Arc<crate::task_heap::Heap>>,
    ) {
        // SAFETY: the dispatcher keeps all listed tasks and contexts pinned.
        unsafe {
            Self::bind_context(context, heap);
            self.children(|task| Self::bind_context((*task).running.context, heap));
        }
    }

    unsafe fn bind_context(context: *mut Context, heap: Option<&Arc<crate::task_heap::Heap>>) {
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
#[expect(clippy::unreachable, reason = "a thread-bound run stays put")]
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn run_root_scheduler(
    context: *mut Context,
    body: Body,
    argument: *mut u8,
    destination: *mut u8,
    input_bytes: usize,
    result_bytes: usize,
    provider: SchedulerProvider,
    unit: Option<&mut crate::units_lang::LangUnit>,
    group: UnitGroup,
    #[cfg(feature = "record")] charge: &mut u64,
) -> Result<u8, crate::run_stop::EndReason> {
    use crate::run_stop::EndReason;
    #[cfg(feature = "prof")]
    let _worker_profile = prof::Worker::enter();
    crate::fiber::arm_embedded().map_err(|e| EndReason::RunStop(e.into()))?;
    let _alt = crate::fiber::Alternate::install_if_needed().map_err(EndReason::RunStop)?;
    // SAFETY: forwarded caller contract; the run stays on this stack's turn.
    unsafe {
        let homes = RootHomes::new(input_bytes, result_bytes).map_err(EndReason::RunStop)?;
        ptr::copy_nonoverlapping(argument, homes.input(), input_bytes);
        let directory = std::pin::pin!(StandaloneDirectory::default());
        let mut bindings = RootBindings::new(DirectoryRef::standalone(directory.as_ref()), unit);
        let (operations, registered, stack) = open_root(&mut bindings, context, provider, group)?;
        let worker = operations.mount(&mut bindings, registered.waiter().clone(), true, false);
        let Turn::Done(result) = dispatch_root::<false>(
            context,
            &homes,
            &mut bindings,
            worker,
            RootContinuation::start(body),
            Some(stack),
            None::<(&mut RootRun, &crate::units::Unit)>,
            Resume::Fresh,
            None,
            None,
        ) else {
            unreachable!("thread-bound run vacated")
        };
        let failed = result?;
        #[cfg(feature = "record")]
        {
            *charge = bindings.root_charge;
        }
        drop(registered);
        if failed == 0 {
            ptr::copy_nonoverlapping(homes.result(), destination, result_bytes);
        }
        Ok(failed)
    }
}

/// What a run that keeps an OS thread of its own holds while it dispatches
/// there: a pooled Unit's worker already holds each of these.
pub struct OwnThread {
    _alt: Option<crate::fiber::Alternate>,
    #[cfg(feature = "prof")]
    _worker_profile: prof::Worker,
}

impl OwnThread {
    pub(crate) fn enter() -> Result<Self, crate::run_stop::Stop> {
        #[cfg(feature = "prof")]
        let _worker_profile = prof::Worker::enter();
        crate::fiber::arm_embedded().map_err(crate::run_stop::Stop::from)?;
        Ok(Self {
            _alt: crate::fiber::Alternate::install_if_needed()?,
            #[cfg(feature = "prof")]
            _worker_profile,
        })
    }
}

/// How a dispatcher turn ended.
pub enum Turn<T = ()> {
    /// The root ended or the execution stopped.
    Done(T),
    /// The run waits with nothing on any stack, until a wake or the deadline.
    Parked(Option<u64>),
}

/// Where the dispatcher continues after a turn that ended `Parked`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    Fresh,
    /// After the park of a run that waits on its sockets.
    Net,
    /// After the park in `Scheduler::idle`.
    Idle,
    /// The Unit port holds the only wake for this stack-free idle turn.
    Port,
}

#[derive(Clone, Copy)]
struct RunPtr(*mut Scheduler);

impl RunPtr {
    /// The dispatcher exclusively owns the run. With `resume`, a pooled run
    /// whose tasks all gave their stacks back leaves the dispatcher instead
    /// of parking its Unit inside it: the turn ends `Parked` with nothing of
    /// the run on this stack, and the next turn continues from `resume`.
    #[cfg_attr(hirsel_runtime_size, optimize(size))]
    unsafe fn dispatch_serial(self, root: *mut Task, mut resume: Option<&mut Resume>) -> Turn {
        // SAFETY: only this thread reads or writes task and scheduler state.
        unsafe {
            let run = self.0;
            let idle = &raw mut (*run).idle;
            let previous = crate::tasks::current_task();
            let mut direct = ptr::null_mut::<Task>();
            let mut resumed = match &mut resume {
                Some(resume) => std::mem::replace(&mut **resume, Resume::Fresh),
                None => Resume::Fresh,
            };
            if resumed != Resume::Fresh {
                stop::finish_park_trim(root);
            }
            if resumed == Resume::Idle {
                resumed = Resume::Fresh;
                (*run).after_idle_park();
            }
            let untied = crate::units::on_unit();
            loop {
                if (*root).state == State::Ended || crate::run_stop::is_ended() {
                    break;
                }
                #[cfg(feature = "record")]
                let popped = direct.is_null();
                let task = if direct.is_null() {
                    // An idle native run can collect readiness in its wait.
                    // Ready tokens are still applied before any expired timer.
                    let run = &mut *run;
                    let (wait_for_net, release) = if resumed == Resume::Net {
                        resumed = Resume::Fresh;
                        run.take_wakes(Some(0));
                        (true, None)
                    } else {
                        #[cfg(feature = "record")]
                        let no_live_tapes = run.tape.is_none();
                        #[cfg(not(feature = "record"))]
                        let no_live_tapes = true;
                        let wait_for_net = !run.net.is_null()
                            && run.runnable.is_empty()
                            && no_live_tapes
                            && run.cancels.is_empty()
                            && !run.readies.has_pending()
                            && !(untied && crate::units::has_xready())
                            // A connection between Units participates in run quiescence,
                            // even when a previous host operation opened the net poller.
                            && run.has_outside_wait();
                        // A note a task made due itself, as a credit raise does by
                        // queueing its member, is published after this poll: the poll
                        // must not wait for an edge or a timer first.
                        let deadline = run.timers.deadline();
                        let deadline = if wait_for_net {
                            run.stack_cooling_deadline(deadline)
                        } else {
                            deadline
                        };
                        let poll = if wait_for_net && run.shared.due() {
                            Some(0)
                        } else {
                            HostDeadline::poll_timeout(deadline)
                        };
                        let tied_trim_due = if wait_for_net && !untied && poll != Some(0) {
                            stop::prepare_park_trim(root)
                        } else {
                            None
                        };
                        let (timeout, release) = if wait_for_net && untied {
                            (poll, None)
                        } else if wait_for_net {
                            run.net_idle_wait(poll, tied_trim_due.is_some())
                        } else {
                            (Some(0), None)
                        };
                        if untied && timeout != Some(0) {
                            // The unit parks; any worker resumes it.
                            if run.mounted == 0
                                && let Some(resume) = &mut resume
                            {
                                **resume = Resume::Net;
                                return Turn::Parked(stop::park_vacate_deadline(
                                    root,
                                    deadline,
                                    run.share_heap,
                                ));
                            }
                            run.park_unit(root, deadline);
                            run.take_wakes(Some(0));
                        } else {
                            if untied {
                                crate::units::maybe_yield();
                            }
                            run.take_wakes(timeout);
                            if tied_trim_due.is_some() {
                                stop::finish_park_trim(root);
                            }
                        }
                        (wait_for_net, release)
                    };
                    let task = run.pop();
                    if task.is_null() {
                        if release.is_some_and(HostDeadline::expired) {
                            run.release_net_idle(root);
                        }
                        if !wait_for_net {
                            if let Some(deadline) = run.idle(root, resume.is_some())
                                && let Some(resume) = &mut resume
                            {
                                **resume = Resume::Idle;
                                return Turn::Parked(stop::park_vacate_deadline(
                                    root,
                                    deadline,
                                    run.share_heap,
                                ));
                            }
                        }
                        continue;
                    }
                    task
                } else {
                    std::mem::replace(&mut direct, ptr::null_mut())
                };
                if (*task).stack.is_none() {
                    match (*self.0).stacks.try_take() {
                        Ok(stack) => mount(task, stack),
                        Err(stop) => {
                            crate::run_stop::record(stop);
                            break;
                        }
                    }
                }
                #[cfg(feature = "record")]
                if popped {
                    (*run).record_turn(task);
                }
                unsafe { crate::tasks::running::bind(task.cast()) };
                (*task).state = State::Running;
                (*run).mark_warm(task);
                #[cfg(feature = "prof")]
                prof_dispatch(task, true);
                abi::task_resume((*task).running.context);
                let prev_idle = crate::worker_fault::set_idle_ptr(idle);
                switch_to_task(task, idle);
                if (*task).state != State::Ended {
                    crate::code::promote_worker_borrows(task);
                }
                #[cfg(feature = "prof")]
                prof_dispatch(task, false);
                crate::fiber::guard((0, 0, 0));
                crate::worker_fault::set_idle_ptr(prev_idle);
                crate::funding::Funding::unbind();
                unsafe { crate::tasks::running::bind(previous.cast()) };
                if crate::run_stop::is_ended() {
                    break;
                }
                match (*task).state {
                    State::Ended => recycle_ended(self.0, task),
                    State::Provider => {
                        if (*task).stackless {
                            (*self.0).stacks.recycle(unmount(task));
                        }
                        if (*run).wake_operation(task, Wake::Parked) {
                            direct = task;
                        }
                    }
                    _ if (*task).stackless => {
                        (*self.0).stacks.recycle(unmount(task));
                    }
                    _ => {}
                }
            }
            Turn::Done(())
        }
    }
}

impl crate::units::HostPool {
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
        config: crate::process::Config,
        entry: crate::process::Entry,
        ended: impl FnOnce(
            &mut crate::run_stop::ContainedWorker,
            Result<u8, crate::run_stop::EndReason>,
        ) + Send
        + 'static,
    ) -> std::io::Result<()> {
        unsafe {
            self.admit_entry_with(
                execution,
                config,
                move |config| crate::process::run_pinned_root(config, entry),
                ended,
            )
        }
    }

    /// Admit a contained root whose launcher supplies its runner and owns any foreign lanes.
    ///
    /// # Safety
    /// The caller pins the runner's configuration operands and code until retirement, as for
    /// `admit_entry`. The retiring callback must not wait on a worker of this pool.
    #[expect(clippy::expect_used, reason = "a dispatched root is in a Unit")]
    pub unsafe fn admit_entry_with(
        &self,
        execution: Arc<crate::run_stop::Execution>,
        config: crate::process::Config,
        run: impl FnOnce(&crate::process::Config) -> Result<u8, crate::run_stop::EndReason>
        + Send
        + 'static,
        ended: impl FnOnce(
            &mut crate::run_stop::ContainedWorker,
            Result<u8, crate::run_stop::EndReason>,
        ) + Send
        + 'static,
    ) -> std::io::Result<()> {
        use crate::run_stop::EndReason;
        // The child context of a helper borrows the root's configuration. Keep the
        // configuration and the callback that closes its grants until they all retire.
        struct Root {
            config: crate::process::Config,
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
            config: crate::process::Config {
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
                    None => run(&root.config),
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
