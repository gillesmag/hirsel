//! A root run held between dispatcher turns (PACK-18).
use super::*;

/// A root run between dispatcher turns: its scheduler, its root task and the
/// storage they point into, all at fixed addresses, so nothing of the run
/// needs the stack a turn ran on once that turn has ended `Parked`.
pub(crate) struct RootRun {
    run: Box<Scheduler>,
    root: Box<Task>,
    registered: hirsel_rt_kernel::readiness::Registered,
    input_storage: Storage,
    result_storage: Storage,
    _root_member: Option<Member>,
    context: *mut Context,
    destination: *mut u8,
    result_bytes: usize,
    resume: Resume,
}

impl RootRun {
    /// Make the run and ready its root.
    /// # Safety
    /// As for [`run_root`]. The context and result destination stay pinned
    /// through [`RootRun::finish`]. This call copies the argument into root storage.
    #[allow(clippy::too_many_arguments)]
    pub(crate) unsafe fn begin(
        context: *mut Context,
        body: Body,
        argument: *mut u8,
        destination: *mut u8,
        input_bytes: usize,
        result_bytes: usize,
        provider: SchedulerProvider,
        unit: Option<&mut crate::units_lang::LangUnit>,
        group: UnitGroup,
    ) -> Result<Box<Self>, hirsel_rt_kernel::run_stop::EndReason> {
        use hirsel_rt_kernel::run_stop::EndReason;
        let view = unit.as_ref().and_then(|u| u.run_view());
        let root_member = view.is_none().then(|| Member::of(RunView::new()));
        let mut run = Box::new(Scheduler {
            #[cfg(feature = "prof")]
            prof_id: prof::run_id(),
            share_heap: true,
            runnable: ReadyQueues::new(),
            stacks: Default::default(),
            spare_task: None,
            idle: ptr::null_mut(),
            mounted: 1,
            vacates: false,

            timers: TimerHeap::default(),
            all: ptr::null_mut(),
            next: 1,
            warm: ptr::null_mut(),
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
            readies: Readies::in_run(
                hirsel_rt_kernel::unit::current_key(),
                view.or_else(|| root_member.as_ref().map(Member::view))
                    .unwrap(),
            ),
            cancels: Vec::new(),
            #[cfg(feature = "record")]
            outside_cancels: Vec::new(),
            #[cfg(feature = "record")]
            tape: group,
            net: ptr::null_mut(),
            shared: Default::default(),
            probes_left: LIVE_PROBE_INTERVAL,
            parked: WaitArms::default(),
            lang: ptr::null_mut(),
            lang_owned: false,
        });
        if let Some(unit) = unit {
            unit.attach(&run.readies);
            run.lang = unit;
        }
        // A helper's entry can carry sockets already registered for this unit.
        // SAFETY: the caller pins the context and its registry through the run.
        if let Some(sockets) = unsafe { (*context).host_files.as_mut() }
            && let Some(poller) = sockets.active_poller()
        {
            run.net = sockets;
            *run.readies.net.lock().unwrap() = Some(poller);
        }
        let registered = Registered::new(run.readies.clone());
        let descriptor = ValueLayout {
            bytes: input_bytes,
            align: 16,
            logical: 0,
            clean: None,
        };
        let input_storage = Storage::try_new(input_bytes, 16).map_err(EndReason::RunStop)?;
        let result_storage = Storage::try_new(result_bytes, 16).map_err(EndReason::RunStop)?;
        let root_stack = run.stacks.try_take().map_err(EndReason::RunStop)?;
        let mut root = Box::new(Task {
            run: &raw mut *run,
            ready: ptr::null_mut(),
            waiters: Waiters::default(),
            waiting_on: ptr::null_mut(),
            wait_previous: ptr::null_mut(),
            wait_next: ptr::null_mut(),
            timer: Default::default(),
            operation: ptr::null_mut(),
            all: ptr::null_mut(),
            all_previous: ptr::null_mut(),
            warm_next: ptr::null_mut(),
            warm_previous: ptr::null_mut(),
            warm: false,
            #[cfg(feature = "record")]
            channel_tape: ChannelTape::None,
            state: State::Ready,
            running: hirsel_rt_kernel::tasks::running::RunningTask {
                context,
                ..hirsel_rt_kernel::tasks::running::RunningTask::new(0, POLLS_PER_TURN)
            },
            stack: Some(root_stack),
            sp: ptr::null_mut(),
            body,
            input: input_storage.as_ptr(),
            result: result_storage.as_ptr(),
            storage_layout: Layout::new::<Task>(),
            layout: TaskLayout {
                input: descriptor,
                result: ValueLayout {
                    bytes: result_bytes,
                    ..descriptor
                },
            },
            failed: 0,
            record: None,
            frame: None,
            stackless: false,
            moved: Moved::Spawned,
            transfer: None,
            holder: std::mem::MaybeUninit::uninit(),
            cursor: 0,
            code_pins: Vec::new(),
            _recipe_pins: Box::default(),
            sanitizer: hirsel_stack::sanitizer::FiberState::new(),
        });
        #[cfg(feature = "record")]
        group.inspect(|&g| tape_tasks::join(&mut root, g));
        #[cfg(not(feature = "record"))]
        let () = group;
        crate::backing_observation::observe!(
            allocate,
            (&*root as *const Task).cast(),
            size_of::<Task>(),
            TaskStorage,
        );
        // SAFETY: root's stable allocation and both stacks stay live through the loop.
        unsafe {
            ptr::copy_nonoverlapping(argument, root.input, input_bytes);
            let root_pointer: *mut Task = &mut *root;
            if !run.lang.is_null() {
                (*run.lang).root = root_pointer;
            }
            (*context).events = root_pointer.expose_provenance();
            root.sp =
                root.stack
                    .as_ref()
                    .unwrap()
                    .prepare(start, root_pointer.cast(), ptr::null_mut());
            root.sanitizer.reset();
            #[cfg(feature = "prof")]
            prof_created(root_pointer, ptr::null_mut());
            run.all = root_pointer;
            root.running.arc_hooks = run.arc_hooks(&root);
            run.ready(root_pointer);
        }
        Ok(Box::new(Self {
            run,
            root,
            registered,
            input_storage,
            result_storage,
            _root_member: root_member,
            context,
            destination,
            result_bytes,
            resume: Resume::Fresh,
        }))
    }

    /// Switch allocation custody while every task in this helper is off CPU.
    /// Each context in the creation list borrows the serial dispatcher's heap.
    /// # Safety
    /// The caller has sole custody of the run and any supplied open heap.
    pub(crate) unsafe fn bind_helper_heap(
        &mut self,
        heap: Option<&Arc<hirsel_rt_kernel::task_heap::Heap>>,
    ) {
        // SAFETY: the dispatcher keeps all listed tasks and contexts pinned.
        unsafe {
            let mut task = self.run.all;
            while !task.is_null() {
                let context = &mut *(*task).running.context;
                if let Some(heap) = heap {
                    context.share_heap(Arc::clone(heap));
                } else {
                    context.detach_shared_heap();
                }
                task = (*task).all;
            }
        }
    }

    /// Run the dispatcher until the root ends or, with `vacate`, until the
    /// run waits with every task's stack given back.
    /// # Safety
    /// The caller is the run's only dispatcher.
    pub(crate) unsafe fn turn(&mut self, vacate: bool) -> Turn {
        let root: *mut Task = &raw mut *self.root;
        self.run.vacates = vacate;
        let resume = vacate.then_some(&mut self.resume);
        // SAFETY: by the contract; the run and its root are boxed.
        unsafe { RunPtr(&raw mut *self.run).dispatch_serial(root, resume) }
    }

    /// Take the root's result and tear the run down.
    /// # Safety
    /// The last turn ended `Done`.
    pub(crate) unsafe fn finish(
        self: Box<Self>,
    ) -> Result<u8, hirsel_rt_kernel::run_stop::EndReason> {
        let Self {
            mut run,
            mut root,
            registered,
            input_storage,
            result_storage,
            _root_member,
            context,
            destination,
            result_bytes,
            resume: _,
        } = *self;
        let root_pointer: *mut Task = &raw mut *root;
        // SAFETY: the dispatcher has left the run; the operands are pinned.
        unsafe {
            if hirsel_rt_kernel::run_stop::is_ended() {
                let end = stop::teardown_ended(&mut run, root_pointer);
                (*context).events = 0;
                if run.lang_owned {
                    crate::units_lang::LangUnit::end_root(run.lang);
                }
                drop(registered);
                crate::backing_observation::observe!(free, root_pointer.cast(), size_of::<Task>());
                drop(root);
                drop(input_storage);
                drop(result_storage);
                drop(run);
                drop(_root_member);
                return Err(end);
            }
            if root.failed == 0 {
                ptr::copy_nonoverlapping(root.result, destination, result_bytes);
            }
            (*context).events = 0;
            if run.lang_owned {
                crate::units_lang::LangUnit::end_root(run.lang);
            }
            drop(registered);
            let failed = root.failed;
            crate::backing_observation::observe!(free, root_pointer.cast(), size_of::<Task>());
            drop(root);
            drop(input_storage);
            drop(result_storage);
            drop(run);
            drop(_root_member);
            Ok(failed)
        }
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
