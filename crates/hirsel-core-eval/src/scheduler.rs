use super::*;
use std::ptr::NonNull;

// ---- tasks (CONC-3..10)
//
// Each task is a fiber on its own stack (task_stack.rs), and exactly one runs at a
// time: the driver switches to the task the scheduler picks, handing it the
// `Machine` as a baton by value, and the task switches back with the baton when it
// waits or ends. The scheduler is the native default scheduler's rule
// (hirsel-core-rt tasks.rs): a FIFO ready queue, a spawned child readied at the
// tail while its parent continues, every wake readying each blocked task newest
// first, and a poll queue that runs only when nothing else is ready. So the event
// order is the native order by construction.

/// Polls a task may perform before a peer that is ready gets a turn (CONC-10's
/// fairness; native `POLLS_PER_TURN`).
pub(super) const POLLS_PER_TURN: u32 = 64;
const TASK_STACK: usize = task_stack::RESERVE;
const STACK_HEADROOM: usize = task_stack::RED;
thread_local! {
    pub(super) static TASK_STACK_ROOM: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, usize::MAX)) };
    /// FAIL-17: the host stack position at the first guest activation.
    pub(super) static TASK_STACK_BASE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum State {
    Ready,
    Running,
    Waiting(Condition),
    /// Parked in a provider operation's W (native `State::Provider`): only its
    /// timer, readiness or a cancellation that takes effect wakes it, never `wake`.
    Provider,
    Ended,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Condition {
    Join(usize),
    Send(usize),
    Receive(usize),
    ConnSend(usize),
    ConnReceive(usize),
}
/// A task wait or a provider deadline.
#[derive(Clone, Copy, Debug)]
pub(super) enum Wait {
    Stop,
    Task(Condition, Option<u64>),
    /// A sleep until this clock value.
    Sleep(u64),
    Network(Option<u64>),
}
/// A task's scheduler record.
pub(super) struct Rec {
    pub(super) id: u64,
    pub(super) state: State,
    /// A cancellation request not yet observed (CONC-7).
    pub(super) cancel: bool,
    pub(super) polls: u32,
    /// While parked: whether a cancellation request may
    /// take effect there (no shield, not finalizing; native `cancels_operation`).
    pub(super) cancellable: bool,
    /// The operation it parked in failed Cancelled in W.
    pub(super) cancelled: bool,
    /// A child not yet started: its task state, function and arguments.
    pub(super) start: Option<(Task, FuncId, Vec<u64>)>,
    /// Refunds from other tasks to limits it owns, applied at its next event
    /// (MEM-20; native `drain_refunds` in `tasks::event`).
    pub(super) refunds: Vec<(Limit, u64)>,
    pub(super) unit: usize,
    pub(super) notices: VecDeque<conn::UnitNotice>,
}
#[derive(Default)]
pub(super) struct Sched {
    /// Index 0 is the root; child `i` (handle `TASK_BASE + i`) is `i + 1`.
    pub(super) tasks: Vec<Rec>,
    pub(super) ready: VecDeque<usize>,
    pub(super) waiting: BTreeMap<Condition, VecDeque<usize>>,
    /// Tasks that used up their polls, run only when `ready` is empty.
    pub(super) deferred: VecDeque<usize>,
    /// Sleeping tasks by deadline, ties in arrival order (native `insert_timer`).
    pub(super) timers: Vec<(u64, usize)>,
    /// Cancellation requests against tasks parked in a provider operation, taken
    /// at the next turn (native `cancels`).
    pub(super) cancels: Vec<usize>,
    /// The running task.
    pub(super) current: usize,
    /// The next task or channel id: the root is 0 (native `Scheduler::id`).
    pub(super) next: u64,
    /// The CONC-10 events, when the run records them.
    pub(super) events: Option<Vec<Event>>,
}
/// A running task's way back to the driver: its fiber, which the driver owns.
pub(super) struct Link<'m>(NonNull<Fiber<'m>>);
enum Resume<'m> {
    Run(Box<Machine<'m>>),
    /// The run is over while this task waits: unwind its stack.
    Teardown,
}
enum Reply<'m> {
    Parked(Box<Machine<'m>>),
    /// A task ended; the root's end carries its result and chain.
    Ended(Box<Machine<'m>>, Option<(X<Vec<u64>>, Vec<Cause>)>),
    Panicked(Box<dyn std::any::Any + Send>),
    Stopped(Box<Machine<'m>>, &'static str),
    TimedOut(Box<Machine<'m>>),
}
/// The unwind payload of a torn-down task.
struct Teardown;

/// What each context keeps in the thread's locals while it runs: FAIL-17's stack
/// marks, the committed stack and the work tally's open bounds. The driver
/// exchanges a fiber's with its own around every switch.
struct Locals {
    room: (usize, usize),
    base: usize,
    committed: (usize, usize),
    current: *mut task_stack::Switch,
    tally: work_tally::Open,
}
impl Locals {
    fn swap(&mut self) {
        self.room = TASK_STACK_ROOM.replace(self.room);
        self.base = TASK_STACK_BASE.replace(self.base);
        self.committed = task_stack::COMMITTED.replace(self.committed);
        self.current = task_stack::CURRENT.replace(self.current);
        work_tally::swap(&mut self.tally);
    }
}

/// A task's fiber: its stack, both saved stack pointers, and the one-slot
/// mailboxes the driver and the task pass the baton through.
pub(super) struct Fiber<'m> {
    stack: task_stack::Stack,
    switch: task_stack::Switch,
    resume: Option<Resume<'m>>,
    reply: Option<Reply<'m>>,
    start: Option<(Task, FuncId, Vec<u64>, bool)>,
    locals: Locals,
    /// The task's body returned, so its stack holds no frame to unwind.
    done: bool,
}

impl<'m> Fiber<'m> {
    /// A fiber that runs `f` as task `t` at its first resume, or `None` when the
    /// host refuses its stack.
    fn new(t: Task, f: FuncId, args: Vec<u64>, process_entry: bool) -> Option<NonNull<Self>> {
        let stack = task_stack::Stack::new()?;
        let committed = stack.committed();
        let fiber = NonNull::from(Box::leak(Box::new(Fiber {
            stack,
            switch: task_stack::Switch::default(),
            resume: None,
            reply: None,
            start: Some((t, f, args, process_entry)),
            locals: Locals {
                room: (0, usize::MAX),
                base: 0,
                committed,
                current: std::ptr::null_mut(),
                tally: work_tally::Open::default(),
            },
            done: false,
        })));
        // SAFETY: the stack is fresh and the fiber is freed only by `release`,
        // after its body returned or unwound.
        unsafe {
            let p = fiber.as_ptr();
            (*p).switch.sp = (*p).stack.prepare(fiber_entry, p.cast());
            (*p).locals.current = &raw mut (*p).switch;
        }
        Some(fiber)
    }

    /// Switch to the task with `resume` and return what it replies when it
    /// switches back.
    ///
    /// # Safety
    /// `fiber` is live, not done, and not running.
    unsafe fn resume(fiber: NonNull<Self>, resume: Resume<'m>) -> Option<Reply<'m>> {
        let p = fiber.as_ptr();
        // SAFETY: only this thread touches the fiber, and the task reads the
        // mailbox only after the switch.
        unsafe {
            (*p).resume = Some(resume);
            (*p).locals.swap();
            hirsel_stack::switch(&raw mut (*p).switch.driver, (*p).switch.sp);
            task_stack::serve(&raw mut (*p).switch);
            (*p).locals.swap();
            (*p).reply.take()
        }
    }

    /// Unwind a parked task, then unmap its stack and free the fiber.
    ///
    /// # Safety
    /// `fiber` is live and not running, and is not used again.
    unsafe fn release(fiber: NonNull<Self>) {
        // SAFETY: as the caller promises; a started task that is not done is
        // parked, and Teardown unwinds it to its entry, which marks it done.
        unsafe {
            let p = fiber.as_ptr();
            if (*p).start.is_none() && !(*p).done {
                let _ = Self::resume(fiber, Resume::Teardown);
            }
            drop(Box::from_raw(p));
        }
    }
}

/// The run's fibers by task index. Dropping it, as `drive` returns or unwinds,
/// unwinds every parked task and unmaps every stack.
struct Fibers<'m>(Vec<Option<NonNull<Fiber<'m>>>>);
impl Drop for Fibers<'_> {
    fn drop(&mut self) {
        for fiber in self.0.iter_mut().filter_map(Option::take) {
            // SAFETY: the driver is not inside any fiber while it drops this.
            unsafe { Fiber::release(fiber) };
        }
    }
}

/// A fiber's first frame: run its task, then switch back to the driver for good.
unsafe extern "C" fn fiber_entry(first: *mut u8, _: *mut u8) -> ! {
    let p = first.cast::<Fiber<'static>>();
    // SAFETY: the driver pins the fiber until its body ends, and switches here
    // only with a mailbox set.
    unsafe {
        task_body(p);
        (*p).done = true;
        hirsel_stack::switch_abandon((*p).switch.driver)
    }
}

impl Machine<'_> {
    pub(super) fn next_id(&mut self) -> u64 {
        let id = self.host.sched.next;
        self.host.sched.next += 1;
        id
    }
}

pub(super) fn run_world(
    m: &Module,
    f: FuncId,
    args: &[u64],
    limit: u64,
    mut input: WorldInput<'_>,
) -> (Report, Checked) {
    let recipes = compute(&m.types).expect("layouts");
    let native = hirsel_core_ir::native_layout::resolve(std::borrow::Cow::Borrowed(m), &recipes);
    let m = native.as_ref();
    work_tally::module(m);
    let mut mach = Machine::new(m, recipes, limit, &input);
    mach.host.world.random = RandomStream::Seeded(world::random_seed(m, f));
    if input.omit_cleanup_trace {
        mach.trace = None;
    }
    mach.install_statics();
    launch::install(&mut mach, f, input.revisions);
    mach.install_startup(input.startup);
    for a in input.argv {
        let carrier = mach.host_view(a.as_bytes());
        mach.host.world.args.push(carrier);
    }
    mach.host.world.stdin.extend(input.stdin);
    mach.host.world.terminals = input.terminals;
    if let Some(env) = input.env.take() {
        mach.host.world.env_patterns.push(env.patterns);
        for (name, value) in env.entries {
            let name_view = mach.host_view(name.as_bytes());
            let value_view = std::str::from_utf8(&value)
                .ok()
                .map(|s| mach.host_view(s.as_bytes()));
            mach.host
                .world
                .env_entries
                .push((name, name_view, value_view));
        }
    }
    mach.install_descriptors(input.revisions);
    mach.host.world.serving.place = input.serving.take();
    let root = mach.root().clone();
    let primary_charge = if input.process_entry {
        mach.admit(&root, charge::TASK_RECORD + charge::CAUSE_CELL)
            .expect("the entry limit covers its startup charge");
        charge::CAUSE_CELL
    } else {
        // A host call borrows a task with a primary cell outside its allowance.
        0
    };
    let task = mach.root_task(primary_charge);
    if let Some(network) = input.network.take() {
        mach.host.world.network = network;
    }
    // A host caller still receives an aggregate when it only inspects the
    // status. Forwarding a return may lend this place before writing to it.
    let signature = &m.signatures[m.functions[f.index()].signature.index()];
    let destination = mach.destination(f, input.destination.as_deref());
    let arguments = destination
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    mach.host.sched.tasks.push(Rec {
        id: 0,
        state: State::Ready,
        cancel: false,
        polls: POLLS_PER_TURN,
        cancellable: false,
        cancelled: false,
        start: Some((task, f, arguments)),
        refunds: Vec::new(),
        unit: 0,
        notices: VecDeque::new(),
    });
    mach.host.sched.ready.push_back(0);
    let (mut mach, outcome, chain, timed_out) = drive(mach, input.process_entry);
    if let (Some((show, text)), Some(at), Outcome::Returned(_)) =
        (input.error_text.take(), destination, &outcome)
        && let Some(dest) = signature.dest
        && let Layout::Fixed(fixed) = &mach.recipes[dest.index()].layout
        && let Some(tag) = fixed.tag
        && hirsel_core_layout::case_of(&tag, mach.load(at + tag.offset, tag.width as usize)) == 1
    {
        struct Blocks<'b, 'm>(&'b Machine<'m>);
        impl hirsel_core_layout::show::Memory for Blocks<'_, '_> {
            fn read(&self, at: u64, out: &mut [u8]) {
                out.copy_from_slice(self.0.get(at, out.len()));
            }
        }
        *text = Some(show.render(at, &Blocks(&mach)));
    }
    if let Some(bytes) = input.destination.as_mut() {
        bytes.copy_from_slice(&mach.mem[split(destination.unwrap()).0].bytes);
    }
    let cells = std::mem::take(&mut mach.host.world.cell_charges).into_values();
    for (l, n) in std::mem::take(&mut mach.host.world.grant_charges)
        .into_iter()
        .chain(cells)
    {
        l.find().subtract(n);
    }
    for slot in std::mem::take(&mut mach.host.world.secrets)
        .into_iter()
        .flatten()
    {
        slot.charge.0.find().subtract(slot.charge.1);
    }
    mach.host.world.end_run_holds();
    // Refunds still pending when the run ends count toward its final use.
    for k in 0..mach.host.sched.tasks.len() {
        for (l, n) in std::mem::take(&mut mach.host.sched.tasks[k].refunds) {
            l.find().subtract(n);
        }
        for notice in std::mem::take(&mut mach.host.sched.tasks[k].notices) {
            if let conn::UnitNotice::Refund(l, n) = notice {
                l.find().subtract(n);
            }
        }
    }
    if let Some(remaining) = input.network_out {
        *remaining = std::mem::take(&mut mach.host.world.network);
    }
    let sites = chain.iter().map(|c| c.site).collect();
    let heads = mach
        .root_heads
        .take()
        .unwrap_or_else(|| chain.iter().map(|c| mach.cause_head(c)).collect());
    let checked = Checked {
        steps: mach.steps,
        instructions: input.core.instructions - mach.instructions,
        loans: mach.loans,
        roles: mach.role_checks,
        copies: mach.copies,
        calls: mach.calls.take().unwrap_or_default(),
        task_stack_peak: mach.host.task_stack_peak,
        task_call_depth: mach.host.task_call_depth,
        #[cfg(feature = "map-observation")]
        maps: mach.maps.observed.take(),
    };
    let report = Report {
        outcome,
        timed_out,
        steps: mach.steps,
        step_floor: mach.step_floor,
        step_refusal: mach.step_refusal,
        used: mach.root().used(),
        peak_reserved: mach.peak_reserved,
        trace: mach.trace.unwrap_or_default(),
        admissions: mach.admissions,
        stdout: mach.host.world.stdout,
        stderr: mach.host.world.stderr,
        sites,
        details: details(&chain),
        heads,
        events: mach.host.sched.events.take().unwrap_or_default(),
    };
    (report, checked)
}

/// Run the root and every task it spawns to the root's end, by the native default
/// scheduler's turns: pop the head of the ready queue (the poll queue when it is
/// empty) and run that task until it waits, polls past its turn, or ends.
fn drive(mach: Machine<'_>, process_entry: bool) -> (Box<Machine<'_>>, Outcome, Vec<Cause>, bool) {
    let mut fibers = Fibers(Vec::new());
    let mut baton = Box::new(mach);
    loop {
        if baton
            .wall_deadline
            .is_some_and(|deadline| std::time::Instant::now() >= deadline)
        {
            return (baton, Outcome::Stopped("TimedOut"), Vec::new(), true);
        }
        baton.host.sched.take_wakes(baton.host.world.clock);
        baton.publish_shared_notes();
        let s = &mut baton.host.sched;
        if s.ready.is_empty() {
            std::mem::swap(&mut s.ready, &mut s.deferred);
        }
        if s.ready.is_empty()
            && let Some(&(at, _)) = s.timers.first()
        {
            baton.host.world.clock = at;
            s.take_wakes(at);
        }
        if s.ready.is_empty() && baton.quiesce() {
            continue;
        }
        let s = &mut baton.host.sched;
        let Some(k) = s.ready.pop_front() else {
            baton
                .host
                .world
                .stderr
                .extend_from_slice(b"run stop: Deadlock\n");
            return (baton, Outcome::Stopped("Deadlock"), Vec::new(), false);
        };
        s.current = k;
        s.tasks[k].state = State::Running;
        let start = s.tasks[k].start.take();
        baton.take_unit_notices();
        if fibers.0.len() <= k {
            fibers.0.resize_with(k + 1, || None);
        }
        if let Some((task, f, args)) = start {
            let Some(fiber) = Fiber::new(task, f, args, process_entry) else {
                baton
                    .host
                    .world
                    .stderr
                    .extend_from_slice(b"run stop: HostMemory\n");
                return (baton, Outcome::Stopped("HostMemory"), Vec::new(), false);
            };
            fibers.0[k] = Some(fiber);
        }
        let fiber = fibers.0[k].expect("a started task");
        // SAFETY: the fiber is live and parked or fresh; every reply but Parked
        // comes from a body that returned.
        let reply = unsafe { Fiber::resume(fiber, Resume::Run(baton)) }.expect("a task's reply");
        if !matches!(reply, Reply::Parked(_)) {
            fibers.0[k] = None;
            // SAFETY: the task's body returned, so its stack holds no frame.
            unsafe { Fiber::release(fiber) };
        }
        match reply {
            Reply::Parked(b) => baton = b,
            Reply::Ended(b, root) => {
                baton = b;
                if let Some((result, chain)) = root {
                    let outcome = match result {
                        Ok(r) => Outcome::Returned(r),
                        Err(_) => Outcome::Failed(chain.iter().map(|c| c.kind.into()).collect()),
                    };
                    return (baton, outcome, chain, false);
                }
            }
            Reply::Stopped(mut machine, reason) => {
                machine
                    .host
                    .world
                    .stderr
                    .extend_from_slice(format!("run stop: {reason}\n").as_bytes());
                return (machine, Outcome::Stopped(reason), Vec::new(), false);
            }
            Reply::TimedOut(machine) => {
                return (machine, Outcome::Stopped("TimedOut"), Vec::new(), true);
            }
            // The panicking task's machine is gone with its frames; dropping
            // `fibers` unwinds every other task before the panic goes on.
            Reply::Panicked(payload) => std::panic::resume_unwind(payload),
        }
    }
}

/// A task's body on its fiber: take the baton, run the task, reply with the baton.
/// The fiber's link sits in the baton while the task runs (`Machine::park`).
///
/// # Safety
/// `p` is the running fiber, set up by `Fiber::new` and resumed with `Run`.
unsafe fn task_body(p: *mut Fiber<'static>) {
    let origin = 0u8;
    TASK_STACK_ROOM.with(|room| {
        room.set((&origin as *const u8 as usize, TASK_STACK - STACK_HEADROOM));
    });
    // SAFETY: as the caller promises.
    let (mut t, f, args, process_entry) = unsafe { (*p).start.take() }.expect("a fresh fiber");
    let Some(Resume::Run(mut mach)) = (unsafe { (*p).resume.take() }) else {
        return;
    };
    let k = t.k;
    // SAFETY: a fiber is never null.
    mach.host.links[k] = Some(Link(unsafe { NonNull::new_unchecked(p) }));
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let root = if k == 0 {
            let r = mach.run_root(&mut t, f, &args);
            // The root ends as every task does (native `start`): END, failed or not.
            mach.event(END, 0, u64::from(r.is_err()));
            if process_entry {
                mach.retire_root(&mut t);
            }
            Some((r, std::mem::take(&mut t.chain)))
        } else {
            mach.child_main(&mut t, f, &args);
            None
        };
        mach.host.links[k] = None;
        root
    }));
    let reply = match run {
        Ok(root) => Reply::Ended(mach, root),
        Err(payload) if payload.is::<Teardown>() => return,
        Err(payload) if payload.is::<RunStop>() => {
            let reason = payload.downcast::<RunStop>().unwrap().0;
            mach.host.links[k] = None;
            Reply::Stopped(mach, reason)
        }
        Err(payload) if payload.is::<TimedOut>() => {
            mach.host.links[k] = None;
            Reply::TimedOut(mach)
        }
        Err(payload) => Reply::Panicked(payload),
    };
    // SAFETY: as the caller promises.
    unsafe { (*p).reply = Some(reply) };
}

impl<'m> Machine<'m> {
    pub(super) fn new(
        m: &'m Module,
        recipes: Vec<RecipeRow>,
        limit: u64,
        input: &WorldInput<'_>,
    ) -> Self {
        let host = WorldHost {
            world: World {
                compiler: input.compiler.clone(),
                launch: Some(input.launch.cloned().unwrap_or_else(|| {
                    hirsel_core_ids::launch::Metadata::source(
                        "",
                        hirsel_core_ids::launch::DEFAULT_N_PLACE,
                        false,
                    )
                })),
                ..World::default()
            },
            sched: Sched {
                next: 1,
                events: input.events.then(Vec::new),
                ..Sched::default()
            },
            links: vec![None],
            children: Vec::new(),
            chans: Vec::new(),
            conns: Vec::new(),
            latests: Vec::new(),
            task_stack_peak: 0,
            task_call_depth: 0,
        };
        Machine::with_host(m, recipes.into(), limit, &input.core, host)
    }

    /// What a parked task's slot holds while its baton runs elsewhere.
    fn shell(&self) -> Machine<'m> {
        Machine {
            step_book: step_accounts::StepBook::default(),
            m: self.m,
            recipes: std::borrow::Cow::Borrowed(&[]),
            show_programs: HashMap::new(),
            mem: Blocks::default(),
            root: None,
            peak_reserved: 0,
            regions: Vec::new(),
            causes: HashMap::new(),
            arrays: Vec::new(),
            array_steps: Vec::new(),
            trace: Some(Vec::new()),
            dests: 0,
            glue: Vec::new(),
            glue_entry: 0,
            admissions: 0,
            instructions: 0,
            wall_deadline: None,
            owed: 0,
            steps: 0,
            step_floor: 0,
            observe_steps: false,
            step_injection: None,
            step_refusal: None,
            root_heads: None,
            injection: None,
            frozen: Vec::new(),
            loans: 0,
            facts: self.facts.clone(),
            roles: Vec::new(),
            footprints: Vec::new(),
            role_checks: 0,
            copy_size: None,
            copies: 0,
            calls: None,
            inherits: Vec::new(),
            sites: self.sites.clone(),
            scrambled: None,
            descriptors: Vec::new(),
            maps: MapKeys::new([0; 16]),
            checks: self.checks,
            activations: 0,
            results: Vec::new(),
            field_steps: Vec::new(),
            null_guards: Vec::new(),
            words: Vec::new(),
            spare: Vec::new(),
            places: Vec::new(),
            host: WorldHost {
                world: World::default(),
                sched: Sched::default(),
                links: Vec::new(),
                children: Vec::new(),
                chans: Vec::new(),
                conns: Vec::new(),
                latests: Vec::new(),
                task_stack_peak: 0,
                task_call_depth: 0,
            },
        }
    }

    /// Switch to the scheduler. With a wait, the running task blocks until its
    /// condition changes or it can observe cancellation. Otherwise it goes to the poll
    /// queue's tail (native `poll_turn`). It continues when the driver hands the
    /// baton back; its frozen places and footprints stay with it meanwhile.
    pub(super) fn park(&mut self, wait: Option<Wait>) {
        self.park_turn(wait, true);
    }
    pub(super) fn park_turn(&mut self, wait: Option<Wait>, poll: bool) {
        let k = self.host.sched.current;
        match wait {
            Some(Wait::Sleep(deadline)) | Some(Wait::Network(Some(deadline))) => {
                self.host.sched.tasks[k].state = State::Provider;
                let s = &mut self.host.sched;
                let at = s.timers.partition_point(|&(d, _)| d <= deadline);
                s.timers.insert(at, (deadline, k));
            }
            Some(Wait::Network(None) | Wait::Stop) => {
                self.host.sched.tasks[k].state = State::Provider
            }
            Some(Wait::Task(condition, deadline)) => {
                let s = &mut self.host.sched;
                s.tasks[k].state = State::Waiting(condition);
                s.waiting.entry(condition).or_default().push_back(k);
                if let Some(deadline) = deadline {
                    let at = s.timers.partition_point(|&(d, _)| d <= deadline);
                    s.timers.insert(at, (deadline, k));
                }
            }
            None => {
                self.host.sched.tasks[k].state = State::Ready;
                if poll {
                    self.host.sched.deferred.push_back(k);
                } else {
                    self.host.sched.ready.push_back(k);
                }
            }
        }
        assert!(task_stack::on_fiber(), "a task parks only on its own stack");
        let link = self.host.links[k].take().expect("the running task's link");
        let frozen = std::mem::take(&mut self.frozen);
        let footprints = std::mem::take(&mut self.footprints);
        let shell = self.shell();
        let baton = std::mem::replace(self, shell);
        let p = link.0.as_ptr();
        // SAFETY: this task runs on `p`, which the driver pins while the task is
        // parked; the driver reads the reply only after the switch.
        let resume = unsafe {
            (*p).reply = Some(Reply::Parked(Box::new(baton)));
            hirsel_stack::switch(&raw mut (*p).switch.sp, (*p).switch.driver);
            (*p).resume.take()
        };
        match resume.expect("the driver's resume") {
            Resume::Run(baton) => *self = *baton,
            Resume::Teardown => std::panic::resume_unwind(Box::new(Teardown)),
        }
        self.frozen = frozen;
        self.footprints = footprints;
        self.host.links[k] = Some(link);
    }
}

impl Machine<'_> {
    /// Record an event of the running task (CONC-10). A poll uses one of the
    /// task's polls; the last one gives a ready peer the turn (native `poll_event`).
    pub(super) fn world_event(&mut self, kind: u8, object: u64, value: u64) {
        let k = self.host.sched.current;
        if k >= self.host.sched.tasks.len() {
            return;
        }
        self.drain_refunds();
        let task = self.host.sched.tasks[k].id;
        if let Some(events) = &mut self.host.sched.events {
            events.push(Event {
                kind,
                task,
                object,
                value,
                source: None,
            });
        }
        if is_poll(kind, value) {
            let r = &mut self.host.sched.tasks[k];
            r.polls -= 1;
            if r.polls == 0 {
                r.polls = POLLS_PER_TURN;
                if !self.host.sched.ready.is_empty() || !self.host.sched.deferred.is_empty() {
                    self.park(None);
                }
            }
        }
    }
    /// A cancellation point (CONC-7): a pending request takes effect unless the
    /// task is in a finalizer or a shielded cleanup, and observing it fails the
    /// operation with `Cancelled` (native `cancel_takes_effect`).
    pub(super) fn check_cancel(&mut self, t: &Task) -> X<()> {
        if self.check_abort(t) {
            return Err(Stop::Cause("Cancelled"));
        }
        Ok(())
    }

    pub(super) fn check_abort(&mut self, t: &Task) -> bool {
        let r = &mut self.host.sched.tasks[t.k];
        if r.cancel && t.shield == 0 && t.obligations.len() == 1 {
            r.cancel = false;
            self.event(CANCELLED, 0, 0);
            return true;
        }
        false
    }
    /// Request a child's cancellation (CONC-7). A shielded child stays parked.
    pub(super) fn cancel(&mut self, i: usize) {
        let r = &mut self.host.sched.tasks[i + 1];
        r.cancel = true;
        let id = r.id;
        match r.state {
            State::Provider => self.host.sched.cancels.push(i + 1),
            State::Waiting(_) if r.cancellable => self.host.sched.wake_waiting(i + 1),
            _ => {}
        }
        self.event(CANCEL, id, 0);
    }
    /// A child's body: run it, keep its result or chain for the join, then END
    /// and wake its joiner (native `start`).
    fn child_main(&mut self, t: &mut Task, f: FuncId, args: &[u64]) {
        let i = t.k - 1;
        let returned = self
            .call(t, f, args)
            .map(|()| std::mem::take(&mut self.results));
        let (rb, r) = (self.host.children[i].result, self.host.children[i].r);
        if let (Ok(values), Carried::Value(ty)) = (&returned, self.m.types[r.index()].carried)
            && !matches!(ty, Ty::Vector(_))
        {
            self.store(rb, bytes_of(ty), values[0]);
        }
        let limit = t.limits.pop().unwrap();
        let unit_owner = self.host.children[i].unit_owner;
        if unit_owner.is_some() {
            if returned.is_ok() {
                let owners = self.cross_owners(r);
                self.check_cross_sockets(rb, &owners);
                self.host.children[i].crossed_result = Some(self.cross_take(rb, r, &owners));
            }
            self.host.children[i].unit_limit = Some(limit);
        } else {
            self.end_limit(limit, None);
        }
        let status = match t.chain.first().map(|c| c.kind) {
            _ if returned.is_ok() => 0,
            Some("Cancelled") => 2,
            _ => 1,
        };
        let c = &mut self.host.children[i];
        c.status = status;
        c.cells = std::mem::take(&mut t.cells);
        c.chain = std::mem::take(&mut t.chain);
        c.primary = t.obligations[0].take();
        self.end_steps(t);
        let id = self.host.sched.tasks[t.k].id;
        self.event(END, id, u64::from(status != 0));
        self.host.sched.tasks[t.k].state = State::Ended;
        if let Some(owner) = unit_owner {
            self.notify(owner, conn::UnitNotice::HelperEnd(i));
        }
        self.wake(Condition::Join(i));
    }

    fn retire_root(&mut self, t: &mut Task) {
        // FAIL-10: refund the unused obligation and the cells in any failure
        // diagnosed at the process boundary. Keep the cause kinds and sites.
        if let Some(primary) = t.obligations[0].take() {
            self.refund(primary.limit, primary.amount);
        }
        self.root_heads = Some(t.chain.iter().map(|cause| self.cause_head(cause)).collect());
        for (cause, (payer, amount)) in t.chain.iter().zip(t.cells.drain(..)) {
            if cause.kind == "Fail" && cause.message[2] != 0 {
                self.free(cause.message[0]);
            }
            self.refund(payer, amount);
        }
        self.refund(t.limits[0].clone(), charge::TASK_RECORD);
    }

    /// The child task a handle names.
    pub(super) fn child(&self, handle: u64) -> usize {
        handle.checked_sub(TASK_BASE).unwrap_or_else(|| {
            panic!(
                "a task handle that was never spawned ({handle:#x}): a refused \
                 spawn's null handle reached the operation"
            )
        }) as usize
    }
    pub(super) fn chan_id(&self, i: usize) -> u64 {
        self.host.chans[i].id
    }
}
