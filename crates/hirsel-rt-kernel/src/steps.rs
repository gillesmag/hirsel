//! A lexical account stays on the task stack until a child needs its identity.
use hirsel_core_layout::abi_layout;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Copy)]
pub struct Balance {
    pub left: u64,
    pub exhausted: bool,
}

impl Balance {
    pub fn new(left: u64) -> Self {
        Self {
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
    let mut parent = start.map(|i| match &stack[i] {
        Bound::Shared(account) => account.clone(),
        Bound::Inline { .. } => unreachable!(),
    });
    for bound in &mut stack[start.map_or(0, |i| i + 1)..] {
        let Bound::Inline { id, balance } = *bound else {
            unreachable!()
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
