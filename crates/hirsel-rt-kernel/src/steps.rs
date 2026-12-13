//! A lexical account stays on the task stack until a child needs its identity.
use hirsel_core_layout::abi_layout;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Copy)]
pub struct Balance {
    budget: u64,
    pub left: u64,
    pub exhausted: bool,
}

impl Balance {
    pub fn new(budget: u64, left: u64) -> Self {
        Self {
            budget,
            left,
            exhausted: false,
        }
    }

    pub fn available(&self) -> u64 {
        if self.exhausted { 0 } else { self.left }
    }
}

pub struct Account {
    id: u64,
    parent: Option<Arc<Account>>,
    state: Mutex<State>,
}

pub struct State {
    pub balance: Balance,
    pub interest: u32,
}

impl Account {
    pub fn new(id: u64, balance: Balance, parent: Option<Arc<Account>>) -> Arc<Self> {
        Arc::new(Self {
            id,
            parent,
            state: Mutex::new(State {
                balance,
                interest: 1,
            }),
        })
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn participate(&self) {
        self.state().interest += 1;
    }
}

pub enum Bound {
    Inline { id: u64, balance: Balance },
    Shared(Arc<Account>),
}

/// The first scope fits in the task itself. A task that nests scopes keeps
/// its spill vector for later calls.
#[derive(Default)]
pub enum Bounds {
    #[default]
    Empty,
    One(Bound),
    Nested(Vec<Bound>),
}

impl std::ops::Deref for Bounds {
    type Target = [Bound];

    fn deref(&self) -> &[Bound] {
        match self {
            Self::Empty => &[],
            Self::One(bound) => std::slice::from_ref(bound),
            Self::Nested(bounds) => bounds,
        }
    }
}

impl std::ops::DerefMut for Bounds {
    fn deref_mut(&mut self) -> &mut [Bound] {
        match self {
            Self::Empty => &mut [],
            Self::One(bound) => std::slice::from_mut(bound),
            Self::Nested(bounds) => bounds,
        }
    }
}

impl Bounds {
    pub fn is_empty(&self) -> bool {
        match self {
            Self::Empty => true,
            Self::One(_) => false,
            Self::Nested(bounds) => bounds.is_empty(),
        }
    }

    #[inline]
    pub fn push(&mut self, bound: Bound) {
        match self {
            Self::Empty => *self = Self::One(bound),
            Self::Nested(bounds) => bounds.push(bound),
            Self::One(_) => self.spill(bound),
        }
    }

    #[cold]
    fn spill(&mut self, second: Bound) {
        #[expect(clippy::expect_used, reason = "spill follows an inline scope")]
        let first = self.pop().expect("one inline scope");
        *self = Self::Nested(vec![first, second]);
    }

    pub fn pop(&mut self) -> Option<Bound> {
        if let Self::Nested(bounds) = self {
            return bounds.pop();
        }
        match std::mem::take(self) {
            Self::One(bound) => Some(bound),
            _ => None,
        }
    }
}

impl Bound {
    pub fn id(&self) -> u64 {
        match self {
            Self::Inline { id, .. } => *id,
            Self::Shared(account) => account.id,
        }
    }

    pub fn available(&self) -> u64 {
        match self {
            Self::Inline { balance, .. } => balance.available(),
            Self::Shared(account) => account.state().balance.available(),
        }
    }

    pub fn with_balance<R>(&mut self, f: impl FnOnce(&mut Balance) -> R) -> R {
        match self {
            Self::Inline { balance, .. } => f(balance),
            Self::Shared(account) => f(&mut account.state().balance),
        }
    }

    pub fn close(self, window: u64, parent: Option<&mut Self>) {
        match self {
            Self::Inline { balance, .. } => {
                if let Some(parent) = parent {
                    parent.with_balance(|b| b.left += balance.left + window);
                }
            }
            Self::Shared(account) => {
                account.state().balance.left += window;
                release(account);
            }
        }
    }
}

/// A child can outlive every lexical scope on this stack. Promote the inline
/// suffix from its funder outwards, giving each new edge one interest. A
/// running parent's prepaid window remains with that fiber until it suspends.
pub fn promote(stack: &mut [Bound]) -> Option<Arc<Account>> {
    let start = stack.iter().rposition(|b| matches!(b, Bound::Shared(_)));
    let mut parent = start.and_then(|i| match &stack[i] {
        Bound::Shared(account) => Some(account.clone()),
        Bound::Inline { .. } => None,
    });
    // Every bound after the last shared one is inline.
    for bound in &mut stack[start.map_or(0, |i| i + 1)..] {
        let Bound::Inline { id, balance } = *bound else {
            continue;
        };
        if let Some(funder) = &parent {
            funder.participate();
        }
        let account = Account::new(id, balance, parent);
        *bound = Bound::Shared(account.clone());
        parent = Some(account);
    }
    parent
}

/// Drop one interest; the last participant returns the residual once per edge.
pub fn release(mut account: Arc<Account>) {
    loop {
        let left = {
            let mut state = account.state();
            state.interest -= 1;
            if state.interest != 0 {
                return;
            }
            state.balance.left
        };
        let Some(parent) = account.parent.clone() else {
            return;
        };
        parent.state().balance.left += left;
        account = parent;
    }
}

pub const UNBOUNDED: i64 = 1 << 62;
/// EMB-3: in contained/embed mode, tasks without an explicit `bound steps`
/// initialize their countdown to 65,536 so pure loops observe generation end
/// without emitting any scheduling event or ending a slice.
pub const EMBED_QUANTUM: i64 = 65_536;
pub const SLICE: u64 = abi_layout::STEP_SLICE as u64;
/// The first id no task has taken. Ids are nonzero and never reused in a
/// process: a caught `OutOfTime` names its account by id (`is_active`).
static NEXT: AtomicU64 = AtomicU64::new(1);
/// The ids one task takes from [`NEXT`] at a time.
pub const ID_RANGE: u64 = 64;

/// A task's unspent account ids: `next..end`. A new task holds none and takes
/// its first range at its first `bound steps`, so opening an account writes no
/// line another worker reads.
#[derive(Default)]
pub struct Ids {
    next: u64,
    end: u64,
}

impl Ids {
    pub(crate) fn has_remaining(&self) -> bool {
        self.next != self.end
    }

    pub fn take(&mut self) -> u64 {
        if self.next == self.end {
            self.refill();
        }
        let id = self.next;
        self.next += 1;
        id
    }

    #[cold]
    fn refill(&mut self) {
        self.next = NEXT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                id.checked_add(ID_RANGE)
            })
            .unwrap_or_else(|_| crate::run_stop::stop_static(b"StepIds"));
        self.end = self.next + ID_RANGE;
    }
}

/// A native fixture's view of the steps its context spends and its first
/// refusal site.
#[cfg(feature = "testing")]
pub struct Observation {
    pub inject: Option<u64>,
    /// `Context::steps` when the current window was drawn.
    pub window: Option<i64>,
    pub steps: u64,
    pub refusal: Option<u64>,
}

#[cfg(feature = "testing")]
impl Observation {
    pub fn new(inject: Option<u64>) -> Self {
        Self {
            inject,
            window: None,
            steps: 0,
            refusal: None,
        }
    }

    pub fn report(&self, window: i64) -> (u64, Option<u64>) {
        (self.spent(window), self.refusal)
    }

    /// A step that outran its window and was paid by the next draw counts.
    pub fn spent(&self, steps: i64) -> u64 {
        let open = self.window.map_or(0, |start| (start - steps).max(0) as u64);
        self.steps.saturating_add(open)
    }
}

pub fn is_active(context: &crate::Context, id: u64) -> bool {
    context.step_bounds.iter().any(|bound| bound.id() == id)
}

use crate::cause;
use crate::{Context, causes};
use hirsel_core_ids::work_steps::Work;

#[inline(always)]
pub(crate) fn initial_unbounded_steps() -> i64 {
    if crate::run_stop::is_contained() {
        EMBED_QUANTUM
    } else {
        UNBOUNDED
    }
}

/// Start observing this context before a native fixture enters its bound.
///
/// # Safety
/// The fixture owns an exclusive live context.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_test_step_observe(
    context: *mut Context,
    inject: bool,
    limit: u64,
) {
    unsafe { (*context).step_observation = Some(Observation::new(inject.then_some(limit))) };
}

/// Read the steps and first refusal of a native fixture's context.
///
/// # Safety
/// The fixture owns the live context and a writable refusal-site output.
#[cfg(feature = "testing")]
#[unsafe(no_mangle)]
#[expect(clippy::unwrap_used, reason = "a report follows an observe")]
pub unsafe extern "C" fn hirsel_core_test_step_report(
    context: *const Context,
    refusal: *mut u64,
) -> u64 {
    let context = unsafe { &*context };
    let (steps, first) = context
        .step_observation
        .as_ref()
        .unwrap()
        .report(context.steps);
    unsafe { refusal.write(first.unwrap_or(0)) };
    steps
}

fn window_left(context: &Context) -> u64 {
    context.steps.max(0) as u64
}

/// Change the window, keeping a fixture's observation of what it spent.
#[inline(always)]
fn rewindow(context: &mut Context, change: impl FnOnce(&mut Context)) {
    #[cfg(feature = "testing")]
    if let Some(obs) = &mut context.step_observation {
        obs.steps = obs.spent(context.steps);
        obs.window = None;
    }
    change(context);
    #[cfg(feature = "testing")]
    if let Some(obs) = &mut context.step_observation {
        obs.window = (!context.step_bounds.is_empty()).then_some(context.steps);
    }
}

/// Return the unspent window to the innermost account, keeping slice phase.
fn flush(context: &mut Context) {
    if context.steps < 0 {
        return;
    }
    rewindow(context, |context| {
        let window = window_left(context);
        if let Some(current) = context.step_bounds.last_mut() {
            current.with_balance(|b| b.left += window);
            context.step_slice_tail += window;
            if let Some(credit) = &mut context.import_credit {
                *credit += window;
            }
            context.steps -= window as i64;
        }
    });
}

/// Lend the running fiber the rest of its slice the innermost account funds.
fn draw(context: &mut Context) -> u64 {
    #[expect(clippy::expect_used, reason = "a funded fiber has an account")]
    let current = context.step_bounds.last_mut().expect("a step account");
    let window = current.with_balance(|b| {
        let window = b
            .available()
            .min(context.step_slice_tail)
            .min(context.import_credit.unwrap_or(SLICE));
        b.left -= window;
        window
    });
    if window != 0 {
        rewindow(context, |context| {
            context.step_slice_tail -= window;
            if let Some(credit) = &mut context.import_credit {
                *credit -= window;
            }
            context.steps += window as i64;
        });
    }
    window
}

/// The fiber is leaving the CPU: it holds no credit while it does not run.
#[inline(never)]
pub fn suspend(context: &mut Context) {
    if matches!(context.step_bounds.last(), Some(Bound::Shared(_))) {
        flush(context);
    }
}

pub fn remaining(context: &Context) -> Option<u64> {
    context
        .step_bounds
        .last()
        .map(|current| current.available() + window_left(context))
}

/// # Safety
/// The running task owns the context and has flushed its native counter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_remaining(context: *const Context) -> u64 {
    remaining(unsafe { &*context }).unwrap_or(u64::MAX)
}

/// A same-unit child participates in the spawner's innermost account.
pub fn share(child: &mut Context, parent: &mut Context) {
    if let Some(account) = promote(&mut parent.step_bounds) {
        account.participate();
        child.step_bounds.push(Bound::Shared(account));
        child.step_slice_tail = SLICE;
        child.steps = 0;
    }
}

/// A flow stage's private copy of the wiring task's remaining steps (MEM-30).
pub fn copy(stage: &mut Context, parent: &Context) {
    if let Some(left) = remaining(parent) {
        stage.step_slice_tail = SLICE;
        open_inline(stage, left);
    }
}

/// A helper's grant: floor(R / 2) of the spawner's available R, and the donor
/// account the handle keeps open until it settles.
pub fn grant(context: &mut Context) -> Option<(Arc<Account>, u64)> {
    flush(context);
    let donor = promote(&mut context.step_bounds)?;
    let grant = {
        let mut s = donor.state();
        let grant = s.balance.available() / 2;
        s.balance.left -= grant;
        s.interest += 1;
        grant
    };
    draw(context);
    Some((donor, grant))
}

/// A helper's root context starts with its private grant, the account
/// returned to read its residual once the helper's unit is done.
pub(crate) fn install_grant(context: &mut Context, grant: Option<u64>) -> Option<Arc<Account>> {
    let left = grant?;
    let account = Account::new(context.step_ids.take(), Balance::new(left, left), None);
    context.step_bounds.push(Bound::Shared(account.clone()));
    context.step_slice_tail = SLICE;
    context.steps = 0;
    draw(context);
    Some(account)
}

/// A helper root's unused credit once every participant has ended; credit
/// a participant still holds is not returned.
pub(crate) fn residual(root: &Account) -> u64 {
    let s = root.state();
    if s.interest == 0 { s.balance.left } else { 0 }
}

/// The owner consumed or abandoned a helper's handle: its residual goes to the
/// donor once, and the handle's interest goes.
pub fn settle(donor: Arc<Account>, residual: u64) {
    donor.state().balance.left += residual;
    release(donor);
}

/// A task ended: its interest in each account still on its stack.
pub fn end(context: &mut Context) {
    flush(context);
    while let Some(bound) = context.step_bounds.pop() {
        bound.close(0, context.step_bounds.last_mut());
    }
    context.steps = initial_unbounded_steps();
}

/// Whether two tasks hold a common account.
#[cfg(feature = "record")]
pub(crate) fn shares(a: &Context, b: &Context) -> bool {
    a.step_bounds
        .iter()
        .any(|x| b.step_bounds.iter().any(|y| x.id() == y.id()))
}

pub fn leave(context: &mut Context) {
    #[cfg(feature = "prof")]
    if let Some(left) = remaining(context) {
        crate::mem_prof::step_remaining(left);
        crate::mem_prof::scope_exit(1);
    }
    let window = window_left(context);
    rewindow(context, |context| {
        context.step_slice_tail += window;
        if let Some(credit) = &mut context.import_credit {
            *credit += window;
        }
        if matches!(context.step_bounds, Bounds::One(Bound::Inline { .. })) {
            // The unpublished root has neither a funder nor another participant.
            context.step_bounds = Bounds::Empty;
        } else {
            context.steps -= window as i64;
            #[expect(clippy::expect_used, reason = "the scope being closed is open")]
            let bound = context.step_bounds.pop().expect("an open step scope");
            bound.close(window, context.step_bounds.last_mut());
        }
    });
    if context.step_bounds.is_empty() {
        context.steps = context
            .import_credit
            .as_mut()
            .map_or_else(initial_unbounded_steps, |credit| {
                std::mem::take(credit) as i64
            });
    } else {
        draw(context);
    }
}

/// # Safety
/// The current task owns context exclusively; its native counter is flushed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_enter(context: *mut Context, steps: u64) -> bool {
    unsafe { hirsel_core_step_enter_at(context, steps, 0) }
}

/// # Safety
/// The current task owns context exclusively; its native counter is flushed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_enter_at(
    context: *mut Context,
    steps: u64,
    _site: u64,
) -> bool {
    // SAFETY: the caller provides its live exclusive task context.
    let context = unsafe { &mut *context };
    #[cfg(feature = "testing")]
    let steps = context
        .step_observation
        .as_mut()
        .and_then(|obs| obs.inject.take())
        .unwrap_or(steps);
    if !context.step_bounds.is_empty() && !fund_nested(context, steps, _site) {
        return false;
    }
    open_inline(context, steps);
    #[cfg(feature = "prof")]
    crate::mem_prof::scope_enter(1, 0, steps, false);
    true
}

/// Debit the parent before opening the inner account. The outermost entry
/// does not need the shared-account locking or refusal paths.
#[inline(never)]
fn fund_nested(context: &mut Context, steps: u64, _site: u64) -> bool {
    flush(context);
    #[expect(clippy::unwrap_used, reason = "a funded fiber has an account")]
    let current = context.step_bounds.last_mut().unwrap();
    let admitted = current.with_balance(|b| {
        if b.available() < steps {
            #[cfg(feature = "prof")]
            crate::mem_prof::step_remaining(b.available());
            return false;
        }
        b.left -= steps;
        #[cfg(feature = "prof")]
        crate::mem_prof::step_remaining(b.left);
        true
    });
    if !admitted {
        #[cfg(feature = "testing")]
        if let Some(obs) = &mut context.step_observation {
            obs.refusal.get_or_insert(_site);
        }
        #[cfg(feature = "prof")]
        crate::mem_prof::scope_enter(1, 0, steps, true);
        draw(context);
        return false;
    }
    true
}

/// Opens a step scope and returns the amount reserved.
///
/// # Safety
/// The current task owns context exclusively; its native counter is flushed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_enter_clamped(
    context: *mut Context,
    maximum: u64,
) -> u64 {
    // SAFETY: the caller provides its live exclusive task context.
    let context = unsafe { &mut *context };
    #[cfg(feature = "testing")]
    let maximum = context
        .step_observation
        .as_mut()
        .and_then(|obs| obs.inject.take())
        .unwrap_or(maximum);
    flush(context);
    let steps = context.step_bounds.last_mut().map_or(maximum, |parent| {
        parent.with_balance(|balance| {
            let steps = maximum.min(balance.available());
            balance.left -= steps;
            #[cfg(feature = "prof")]
            crate::mem_prof::step_remaining(balance.left);
            steps
        })
    });
    open_inline(context, steps);
    #[cfg(feature = "prof")]
    crate::mem_prof::scope_enter(1, 0, steps, false);
    steps
}

/// Install the first window directly. Only a published account needs a lock.
#[inline]
fn open_inline(context: &mut Context, steps: u64) {
    if context.step_bounds.is_empty() && context.import_credit.is_some() {
        context.import_credit = Some(window_left(context));
    }
    let window = steps
        .min(context.step_slice_tail)
        .min(context.import_credit.unwrap_or(SLICE));
    if let Some(credit) = &mut context.import_credit {
        *credit -= window;
    }
    rewindow(context, |context| {
        context.step_bounds.push(Bound::Inline {
            id: context.step_ids.take(),
            balance: Balance::new(steps, steps - window),
        });
        context.step_slice_tail -= window;
        context.steps = window as i64;
    });
}

/// # Safety
/// The current task is closing its innermost lexical step scope.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_leave(context: *mut Context) {
    // SAFETY: the caller owns this task and an entered scope.
    leave(unsafe { &mut *context });
}

#[repr(C)]
pub struct StepCatch {
    pub caught: bool,
    pub site: u64,
}

/// # Safety
/// Cleanup finished under the current exhausted scope; its counter is flushed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_catch(context: *mut Context) -> StepCatch {
    // SAFETY: the caller owns this task and an entered scope.
    let context = unsafe { &mut *context };
    #[expect(clippy::expect_used, reason = "catch runs in an entered scope")]
    let id = context.step_bounds.last().expect("an open step scope").id();
    let caught = context.causes.iter().next().is_some()
        && context
            .causes
            .iter()
            .all(|c| c.kind() == cause::OUT_OF_TIME && c.message.len == id);
    let site = context.causes.iter().next().map_or(0, |cause| cause.site);
    if caught {
        let mut chain = std::mem::take(&mut context.causes);
        let obligation = if context.active_resource.is_null() {
            &mut context.primary
        } else {
            // SAFETY: an active resource is the live current finalizer's obligation.
            unsafe { &mut (*context.active_resource).cell }
        };
        if obligation.is_none() {
            #[expect(clippy::expect_used, reason = "a caught chain has a primary")]
            let mut cell = chain.take_first().expect("a caught chain's primary cell");
            // SAFETY: cell is exclusively owned and being recycled into an empty obligation.
            unsafe {
                cell.release_owner();
                cell.set_cause(cause::Cause::default());
            }
            *obligation = Some(cell);
        }
        drop(chain);
    }
    leave(context);
    StepCatch { caught, site }
}

const INTERVAL: u64 = 1024;

/// Keep the native Step fast path. Cap each existing window by the unused
/// callback credit, including when there is no step account.
pub fn enter_import(ctx: &mut Context) {
    flush(ctx);
    if ctx.step_bounds.is_empty() {
        ctx.import_credit = Some(0);
        ctx.steps = INTERVAL as i64;
    } else {
        ctx.import_credit = Some(INTERVAL);
        draw(ctx);
    }
}

pub fn leave_import(ctx: &mut Context) {
    flush(ctx);
    ctx.import_credit = None;
    if ctx.step_bounds.is_empty() {
        ctx.steps = initial_unbounded_steps();
    } else {
        draw(ctx);
    }
}

/// # Safety
/// The current task owns its context and has settled prior work.
pub unsafe fn contained_checkpoint(context: *mut Context, site: u64) -> bool {
    // SAFETY: this task pins its cause chain and request flag.
    unsafe {
        if (*context).contained_release || !(*context).causes.is_empty() {
            return true;
        }
        crate::tasks::before_commit();
        crate::tasks::check_cancel(context, site) == 0
    }
}

/// Charge work at its source call, including slice boundaries.
/// An unbounded task pays no additional steps.
/// # Safety
/// `context` is the running task's.
pub unsafe fn take_many(context: *mut Context, mut count: u64, site: u64) -> bool {
    if unsafe { (*context).step_bounds.is_empty() && (*context).import_credit.is_none() } {
        return true;
    }
    // A charge inside the window leaves it positive, so it ends no slice.
    if count < unsafe { window_left(&*context) } {
        unsafe { (*context).steps -= count as i64 };
        return true;
    }
    while count != 0 {
        let n = count.min(unsafe { window_left(&*context) }.max(1));
        count -= n;
        unsafe {
            (*context).steps -= n as i64;
            if (*context).steps <= 0 && hirsel_core_step_out(context, site) != 0 {
                return false;
            }
        }
    }
    true
}

/// Charge a work-table row before carrying out its operation.
/// # Safety
/// `context` is the running task's.
#[inline]
pub unsafe fn take_work(context: *mut Context, work: Work, units: &[u64], site: u64) -> bool {
    if unsafe { (*context).step_bounds.is_empty() && (*context).import_credit.is_none() } {
        return true;
    }
    let check = Work::check_ceiling();
    let before = check.then(|| remaining(unsafe { &*context })).flatten();
    let count = work.steps_sum(units);
    if !unsafe { take_many(context, count, site) } {
        return false;
    }
    if let Some(before) = before {
        #[expect(clippy::expect_used, reason = "work keeps its step bound")]
        let after = remaining(unsafe { &*context }).expect("work keeps its step bound");
        work.assert_ceiling(units, before - after);
    }
    true
}

/// # Safety
/// The current task owns the context and has flushed its native step counter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_work_steps(
    context: *mut Context,
    units: u64,
    shift: u64,
    weight: u64,
    site: u64,
) -> u8 {
    u8::from(!unsafe { take_work(context, Work::from_operands(shift, weight), &[units], site) })
}

/// # Safety
/// Called immediately after a source Step decremented the flushed window to <= 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_step_out(context: *mut Context, site: u64) -> u8 {
    // SAFETY: the engine supplies the exclusively running task's context.
    let ctx = unsafe { &mut *context };
    if ctx.step_bounds.is_empty() {
        // EMB-3: unbound tasks in the embed slot check generation end here and
        // reload 65,536 without emitting any scheduling event or ending a slice.
        if ctx.execution_ended() {
            crate::run_stop::leave_on_ended();
        }
        if ctx.import_credit.is_some() {
            ctx.steps = INTERVAL as i64;
            // SAFETY: the unbounded callback just finished a window.
            return u8::from(!unsafe { contained_checkpoint(context, site) });
        }
        ctx.steps = initial_unbounded_steps();
        return 0;
    }
    if ctx.execution_ended() {
        crate::run_stop::leave_on_ended();
    }
    // The window is spent (0) or a step outran it (< 0): end a full slice,
    // then draw for any unpaid step and the rest of the slice.
    while ctx.steps <= 0 {
        if ctx.step_slice_tail == 0 {
            ctx.step_slice_tail = SLICE;
            crate::tasks::before_commit();
            crate::tasks::event(hirsel_core_layout::event::STEP_SLICE, 0, SLICE);
            #[cfg(feature = "record")]
            if let Some(group) = crate::tasks::provider_group() {
                group.slice();
            }
            // SAFETY: the window is flushed at the switch; no borrow spans it.
            unsafe { crate::tasks::step_checkpoint() };
            continue;
        }
        if ctx.import_credit == Some(0) && ctx.steps == 0 {
            ctx.import_credit = Some(INTERVAL);
            // SAFETY: after any slice switch, before drawing more steps.
            if !unsafe { contained_checkpoint(ctx, site) } {
                return 1;
            }
        }
        if draw(ctx) != 0 {
            continue;
        }
        if ctx.steps == 0 {
            // Nothing left to lend: the next step is refused here.
            return 0;
        }
        #[cfg(feature = "testing")]
        if let Some(obs) = &mut ctx.step_observation {
            obs.refusal.get_or_insert(site);
        }
        #[expect(clippy::unwrap_used, reason = "a refusal has an open scope")]
        let current = ctx.step_bounds.last_mut().unwrap();
        let budget = current.with_balance(|b| {
            b.exhausted = true;
            b.budget
        });
        let id = current.id();
        #[cfg(feature = "prof")]
        crate::mem_prof::step_refused();
        ctx.steps = 0;
        let mut cause = cause::Cause::new(cause::OUT_OF_TIME, site);
        cause.message.data = std::ptr::without_provenance_mut(budget as usize);
        cause.message.len = id;
        // SAFETY: the failed step owns the active obligation's primary cell.
        unsafe { causes::record(ctx, cause) };
        return 1;
    }
    0
}
