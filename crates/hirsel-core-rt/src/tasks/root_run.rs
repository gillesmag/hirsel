//! A root run held between dispatcher turns (PACK-18).
use super::*;
#[path = "run_state.rs"]
mod state;
use state::{RunOperations, RunState};

/// The root owns its storage and wait identity across worker turns.
pub(crate) struct RootRun {
    run: Option<RunState>,
    root: Option<RootPhase>,
    _registered: Registered,
    homes: RootHomes,
    input_bytes: usize,
    _root_member: Option<Member>,
    result_bytes: usize,
    resume: Resume,
}

enum RootPhase {
    Start(Body, Stack),
    Waiting(RootContinuation),
    Finished(Result<u8, hirsel_rt_kernel::run_stop::EndReason>),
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

impl RootRun {
    #[cfg(test)]
    pub(crate) fn posted_between_turns(
        &self,
    ) -> &hirsel_rt_kernel::readiness::posted::PostedReadiness {
        &self.run.as_ref().unwrap().readies.posted
    }

    /// Make the run and ready its root.
    /// # Safety
    /// As for [`run_root`]. The caller owns the pinned directory, host registry and code through
    /// [`RootRun::finish`]. The homes contain the initialized argument and have room for the indicated layouts.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn begin(
        directory: std::pin::Pin<&Continuations>,
        context: *mut Context,
        body: Body,
        homes: RootHomes,
        input_bytes: usize,
        result_bytes: usize,
        provider: SchedulerProvider,
        unit: Option<&mut crate::units_lang::LangUnit>,
        group: UnitGroup,
    ) -> Result<Self, hirsel_rt_kernel::run_stop::EndReason> {
        use hirsel_rt_kernel::run_stop::EndReason;
        let view = unit.as_ref().and_then(|u| u.run_view());
        let root_member = view.is_none().then(|| Member::of(RunView::new()));
        let view = view.or_else(|| root_member.as_ref().map(Member::view));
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
        let mut run = RunState {
            timers: TimerHeap::default(),
            next: 1,
            operations: None,
            readies,
            probes_left: LIVE_PROBE_INTERVAL,
            // SAFETY: the caller owns the pinned directory until this run ends.
            tasks: unsafe { MountedDirectory::bind(directory) },
            parked: WaitArms::default(),
            lang: ptr::null_mut(),
            lang_owned: false,
        };
        if let Some(unit) = unit {
            unit.ctx.port.arm();
            run.lang = unit;
        }
        // A helper's entry can carry sockets already registered for this unit.
        // SAFETY: the caller pins the context and its registry through the run.
        if let Some(sockets) = unsafe { (*context).host_files.existing().as_mut() }
            && let Some(poller) = sockets.active_poller()
        {
            operations.net = sockets;
            *run.readies.net.lock().unwrap() = Some(poller);
        }
        run.operations = operations.store(None);
        let registered = Registered::new(run.readies.clone());
        let root_stack = crate::units::Stock::default()
            .try_take()
            .map_err(EndReason::RunStop)?;
        Ok(Self {
            run: Some(run),
            root: Some(RootPhase::Start(body, root_stack)),
            _registered: registered,
            homes,
            input_bytes,
            _root_member: root_member,
            result_bytes,
            resume: Resume::Fresh,
        })
    }

    /// The worker has detached the helper heap and released every guest stack.
    pub(crate) unsafe fn park_context(
        &mut self,
        context: Context,
    ) -> hirsel_rt_kernel::ParkedContext {
        let lang = self.run.as_ref().expect("between helper turns").lang;
        // SAFETY: the worker still owns the claim and this run's language binding.
        unsafe { context.park(&mut (*lang).cached_map_keys) }
    }

    /// Switch allocation custody while every task in this helper is off CPU.
    /// Each context in the creation list borrows the serial dispatcher's heap.
    /// # Safety
    /// The caller has sole custody of the run and any supplied open heap.
    pub(crate) unsafe fn bind_helper_heap(
        &mut self,
        context: &mut Context,
        heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
    ) {
        // SAFETY: the dispatcher keeps all listed tasks and contexts pinned.
        unsafe {
            self.bind_context(context, heap);
            let run = self.run.as_ref().expect("between dispatcher turns");
            run.tasks
                .children(|task| self.bind_context((*task).running.context, heap));
        }
    }

    unsafe fn bind_context(
        &self,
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

    /// The worker pins the root descriptor in this call until all guest
    /// stacks have returned or the run ends. A stackful park suspends this
    /// call with its storage intact.
    /// # Safety
    /// The caller holds this run's sole scheduling turn.
    pub(crate) unsafe fn turn<const VACATE: bool>(&mut self, context: *mut Context) -> Turn {
        let (continuation, stack) = match self.root.take().expect("root turn") {
            RootPhase::Waiting(waiting) if VACATE => (waiting, None),
            RootPhase::Waiting(_) => unreachable!("resumed a run that cannot vacate"),
            RootPhase::Start(body, stack) => (
                RootContinuation {
                    running: hirsel_rt_kernel::tasks::running::RunningTask::new(0, POLLS_PER_TURN),
                    #[cfg(feature = "record")]
                    channel_tape: ChannelTape::None,
                    state: State::Ready,
                    operation: ptr::null_mut(),
                    frame: None,
                    moved: Moved::Spawned,
                    body,
                    code_pins: Vec::new(),
                },
                Some(stack),
            ),
            RootPhase::Finished(_) => unreachable!("finished root"),
        };
        let first = stack.is_some();
        let descriptor = ValueLayout {
            bytes: self.input_bytes,
            align: 16,
            logical: 0,
            clean: None,
        };
        let (mut worker, operation_storage) =
            self.run.take().expect("claimed run").mount(first, VACATE);
        let run = &mut worker;
        if VACATE && self.resume == Resume::Port {
            // Restore the route before guest entry: a provider may publish its
            // token inside issue, before the operation has installed its arm.
            hirsel_rt_kernel::readiness::register(&run.readies);
            self.resume = Resume::Idle;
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
            input: self.homes.input(),
            result: self.homes.result(),
            storage_layout: Layout::new::<Task>(),
            layout: TaskLayout {
                input: descriptor,
                result: ValueLayout {
                    bytes: self.result_bytes,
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
            if !run.lang.is_null() {
                (*run.lang).root = pointer;
            }
            (*context).events = pointer.expose_provenance();
            if first {
                #[cfg(feature = "record")]
                run.tape
                    .inspect(|&group| tape_tasks::join(&mut root, group));
                root.sp =
                    root.stack
                        .as_ref()
                        .unwrap()
                        .prepare(start, pointer.cast(), ptr::null_mut());
                root.sanitizer.reset();
                #[cfg(feature = "prof")]
                prof_created(pointer, ptr::null_mut());
                root.running.arc_hooks = run.arc_hooks(&root);
                run.ready(pointer);
            }
            let turn = RunPtr(run).dispatch_serial(pointer, VACATE.then_some(&mut self.resume));
            self.root = Some(match turn {
                Turn::Parked(_) if VACATE => {
                    // A sole language waiter with no operation token receives its
                    // arrival through the Unit port. Its quiet connection still
                    // counts in the run view. Schedulers with cell or provider
                    // arms stay registered for quiescence and token delivery.
                    // Execution stop also wakes the Unit through its directory.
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
                        self.resume = Resume::Port;
                    }
                    root.running.context = ptr::null_mut();
                    debug_assert!(root.stack.is_none() && root.transfer.is_none() && !root.warm);
                    RootPhase::Waiting(RootContinuation {
                        running: root.running,
                        #[cfg(feature = "record")]
                        channel_tape: root.channel_tape,
                        state: root.state,
                        operation: root.operation,
                        frame: root.frame.take(),
                        moved: root.moved,
                        body: root.body,
                        code_pins: root.code_pins,
                    })
                }
                Turn::Parked(_) => unreachable!("parked a run that cannot vacate"),
                Turn::Done => {
                    let result = if hirsel_rt_kernel::run_stop::is_ended() {
                        Err(stop::teardown_ended(run, pointer))
                    } else {
                        Ok(root.failed)
                    };
                    RootPhase::Finished(result)
                }
            });
            run.tasks.mount_root(ptr::null_mut());
            (*context).events = 0;
            if !run.lang.is_null() {
                (*run.lang).root = ptr::null_mut();
                if matches!(turn, Turn::Done) && run.lang_owned {
                    crate::units_lang::LangUnit::end_root(run.lang);
                    run.lang = ptr::null_mut();
                }
            }
            if VACATE && matches!(turn, Turn::Parked(_)) {
                debug_assert!(run.runnable.is_empty() && run.mounted == 0 && run.warm.is_null());
                run.tasks.children(|task| (*task).run = ptr::null_mut());
                self.run = Some(RunState::park(worker, operation_storage));
            }
            turn
        }
    }

    pub(crate) fn finish(
        mut self,
    ) -> Result<(u8, RootHomes), hirsel_rt_kernel::run_stop::EndReason> {
        match self.root.take() {
            Some(RootPhase::Finished(outcome)) => outcome.map(|failed| (failed, self.homes)),
            _ => unreachable!("unfinished root run"),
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
        let mut run = RootRun::begin(
            directory.as_ref(),
            context,
            body,
            homes,
            input_bytes,
            result_bytes,
            provider,
            unit,
            group,
        )?;
        let _ = run.turn::<false>(context);
        let (failed, homes) = run.finish()?;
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
pub(crate) enum Turn {
    /// The root ended or the execution stopped.
    Done,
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
        let mut run = RootRun::begin(
            directory.as_ref(),
            &raw mut context,
            body,
            RootHomes::new(0, size_of::<usize>()).unwrap(),
            0,
            size_of::<usize>(),
            SchedulerProvider::default(),
            None,
            Default::default(),
        )
        .unwrap();
        assert_eq!(context.events, 0, "an unclaimed run has no mounted Task");
        assert!(matches!(run.turn::<false>(&raw mut context), Turn::Done));
        assert_eq!(context.events, 0, "worker released its descriptor");
        let (failed, homes) = run.finish().unwrap();
        assert_eq!(failed, 0);
        assert_ne!(homes.result().cast::<usize>().read(), 0);
    }
}
