//! The serial dispatcher's task identities. A wait belongs to its directory even
//! when a different worker runs the next turn. Child slots can be reused after
//! retirement; keys kept by an earlier arm never resolve to the new task.
use super::{Positions, Task, Timer, WaitTimer};
use crate::limit::SlotPages;
use std::cell::UnsafeCell;
use std::{mem::ManuallyDrop, num::NonZeroU32, ptr};

impl Task {
    /// The slot outlives a dispatcher's stack and pins the task identity until retirement.
    /// # Safety
    /// A non-null task must be mounted on its serial dispatcher.
    pub(crate) unsafe fn dispatch_owner(task: *mut Self) -> usize {
        if task.is_null() {
            return 0;
        }
        // SAFETY: the mounted task has a live slot in this run.
        unsafe { (*(*task).run).tasks.handle((*task).key).addr() }
    }
}

pub use crate::tasks::wait_queue::TaskKey;
use crate::tasks::wait_queue::WaitQueue;

/// The register and its wait queues have fixed addresses across worker turns.
#[derive(Default)]
struct SiblingLinks {
    waiters: Waiters,
    ready_next: Option<TaskKey>,
    previous: Option<TaskKey>,
    next: Option<TaskKey>,
}

/// A guest handle owns its slot until join or abandonment. Only the serial
/// dispatcher reads the mounted descriptor, after any call that can suspend.
/// Helper handles use the low bit of the same pointer-sized ABI word.
#[repr(transparent)]
#[derive(Default)]
pub struct TaskHandle(*mut Task);

impl TaskHandle {
    /// # Safety
    /// The caller holds a live local handle on its serial dispatcher.
    pub(super) unsafe fn mounted(handle: *const Self) -> *mut Task {
        unsafe { (*handle).0 }
    }
}

#[derive(Default)]
pub(super) struct MountedSlot {
    task: TaskHandle,
    pub(super) waiting_on: *mut Waiters,
    /// Created by the slot's first deadline wait and kept, idle, for later
    /// waits and later occupants, so a registration never allocates.
    timer: Option<Box<WaitTimer>>,
}

impl MountedSlot {
    pub(super) fn timer_storage(&mut self) -> &mut WaitTimer {
        self.timer.get_or_insert_with(Box::default)
    }

    #[inline(never)]
    pub(super) fn armed(&self) -> Option<&WaitTimer> {
        self.timer
            .as_deref()
            .filter(|timer| !matches!(timer, WaitTimer::Host(timer) if timer.arm == 0))
    }

    pub(super) fn disarm(&mut self) -> WaitTimer {
        self.timer
            .as_deref_mut()
            .map_or_else(WaitTimer::default, std::mem::take)
    }
}

#[derive(Default)]
struct Slot {
    mounted: MountedSlot,
    links: SiblingLinks,
    generation: Option<NonZeroU32>,
    next_free: Option<NonZeroU32>,
    older: Option<TaskKey>,
    newer: Option<TaskKey>,
}

struct Children {
    root_links: UnsafeCell<SiblingLinks>,
    slots: SlotPages<UnsafeCell<Slot>>,
    free: Option<NonZeroU32>,
    newest: Option<TaskKey>,
    operations: &'static ChildOperations,
}

struct ChildOperations {
    slot: fn(&Children, usize) -> Option<&UnsafeCell<Slot>>,
    release: fn(Box<Children>),
}

impl Children {
    fn open() -> ManuallyDrop<Box<Self>> {
        ManuallyDrop::new(Box::new(Self {
            root_links: UnsafeCell::default(),
            slots: SlotPages::default(),
            free: None,
            newest: None,
            operations: &ChildOperations {
                slot: |children, index| children.slots.get(index),
                release: drop,
            },
        }))
    }
}

#[cfg(feature = "prof")]
pub(super) struct ProfileId(pub(super) u64);

#[cfg(feature = "prof")]
impl Default for ProfileId {
    fn default() -> Self {
        Self(super::prof::run_id())
    }
}

#[derive(Default)]
pub struct Continuations {
    #[cfg(feature = "prof")]
    pub(super) profile: ProfileId,
    root: UnsafeCell<MountedSlot>,
    children: UnsafeCell<Option<ManuallyDrop<Box<Children>>>>,
    _pinned: std::marker::PhantomPinned,
}

impl Drop for Continuations {
    fn drop(&mut self) {
        if let Some(children) = self.children.get_mut().take() {
            let children = ManuallyDrop::into_inner(children);
            (children.operations.release)(children);
        }
    }
}

/// The exclusive dispatcher claim supplies mutation rights. Wait FIFOs keep a
/// shared pointer to the directory and resolve generation-checked slots through it.
pub struct MountedDirectory(ptr::NonNull<Continuations>);

impl std::ops::Deref for MountedDirectory {
    type Target = Continuations;
    fn deref(&self) -> &Continuations {
        // SAFETY: bind requires the owning allocation to outlive the run.
        unsafe { self.0.as_ref() }
    }
}

impl MountedDirectory {
    /// The caller holds the only dispatcher's claim and pins this directory
    /// for all its turns and for every queue containing keys from this run.
    pub unsafe fn bind(directory: std::pin::Pin<&Continuations>) -> Self {
        Self(ptr::NonNull::from(directory.get_ref()))
    }

    pub fn mount_root(&mut self, task: *mut Task) {
        // SAFETY: only the worker with the claim mounts the descriptor.
        // A queued wait can still designate the disjoint record in this slot.
        unsafe {
            (*self.root.get()).task.0 = task;
        }
    }

    pub fn insert(&mut self, task: *mut Task) -> TaskKey {
        let older = self.newest();
        // SAFETY: only the dispatcher can add child slots.
        let children = unsafe { &mut *self.children.get() }.get_or_insert_with(Children::open);
        let (index, slot) = match children.free {
            Some(index) => {
                let slot = children.slots.get(index.get() as usize).unwrap().get();
                // SAFETY: only the dispatcher has access to a vacant slot.
                children.free = unsafe { (*slot).next_free.take() };
                (index, slot)
            }
            None => {
                let index = children
                    .slots
                    .len()
                    .checked_add(1)
                    .and_then(|n| u32::try_from(n).ok())
                    .and_then(NonZeroU32::new)
                    .unwrap_or_else(|| crate::run_stop::stop_static(b"TaskIds"));
                let slot = children.slots.fresh(|_| UnsafeCell::default());
                (index, UnsafeCell::raw_get(slot.as_ptr()))
            }
        };
        // SAFETY: the dispatcher owns this slot exclusively through publication.
        let entry = unsafe { &mut *slot };
        let generation = entry
            .generation
            .map_or(NonZeroU32::MIN, |old| old.checked_add(1).unwrap());
        entry.generation = Some(generation);
        entry.mounted.task.0 = task;
        let key = TaskKey {
            slot: index.get(),
            generation,
        };
        entry.older = older;
        entry.newer = None;
        children.newest = Some(key);
        if let Some(old) = older.filter(|&key| key != TaskKey::ROOT) {
            // SAFETY: the serial dispatcher publishes a new youngest task.
            unsafe { (*self.child(old).unwrap().as_ptr()).newer = Some(key) };
        }
        key
    }
}

impl Continuations {
    fn child_slots(&self) -> Option<&Children> {
        // SAFETY: readers run in the serial dispatcher. The owning field is
        // modified only when children are added or retired.
        unsafe { (&*self.children.get()).as_deref().map(|owned| &**owned) }
    }

    fn child(&self, key: TaskKey) -> Option<ptr::NonNull<Slot>> {
        let children = self.child_slots()?;
        let cell = (children.operations.slot)(children, key.slot as usize)?;
        let slot = ptr::NonNull::new(cell.get())?;
        // SAFETY: the serial dispatcher checks the occupant before using a
        // link. Retired handles stay unresolved through generation exhaustion.
        unsafe {
            ((*slot.as_ptr()).generation == Some(key.generation)
                && !(*slot.as_ptr()).mounted.task.0.is_null())
            .then_some(slot)
        }
    }

    fn slot(&self, key: TaskKey) -> Option<ptr::NonNull<MountedSlot>> {
        // SAFETY: only this dispatcher can replace a mount. The root's one
        // generation lasts for the entire directory and has no creation links.
        unsafe {
            if key.slot == 0 {
                return (key == TaskKey::ROOT && !(*self.root.get()).task.0.is_null())
                    .then(|| ptr::NonNull::new_unchecked(self.root.get()));
            }
            let slot = self.child(key)?.as_ptr();
            Some(ptr::NonNull::new_unchecked(&raw mut (*slot).mounted))
        }
    }

    /// Visit live children while their dispatcher's lease is changing.
    /// This walk uses only the directory, even with every run pointer unbound.
    pub(super) fn children(&self, mut visit: impl FnMut(*mut Task)) {
        let mut next = self.child_slots().and_then(|children| children.newest);
        while let Some(key) = next.filter(|key| *key != TaskKey::ROOT) {
            let slot = self.child(key).expect("child in creation order");
            // SAFETY: the worker owns this Unit. The visitor only changes the
            // mounted task or its heap, and never removes a slot.
            unsafe {
                next = (*slot.as_ptr()).older;
                visit((*slot.as_ptr()).mounted.task.0);
            }
        }
    }

    fn newest(&self) -> Option<TaskKey> {
        self.child_slots()
            .and_then(|children| children.newest)
            .or_else(|| self.slot(TaskKey::ROOT).map(|_| TaskKey::ROOT))
    }

    pub(super) fn first_task(&self) -> *mut Task {
        self.newest()
            .and_then(|key| self.resolve(key))
            .map_or(ptr::null_mut(), ptr::NonNull::as_ptr)
    }

    fn older(&self, key: TaskKey) -> *mut Task {
        if key == TaskKey::ROOT {
            return ptr::null_mut();
        }
        let slot = self.child(key).expect("live task in creation order");
        // SAFETY: only the serial dispatcher can unlink an older task.
        unsafe { (*slot.as_ptr()).older }
            .and_then(|older| self.resolve(older))
            .map_or(ptr::null_mut(), ptr::NonNull::as_ptr)
    }

    pub(super) fn handle(&self, key: TaskKey) -> *mut TaskHandle {
        let slot = self.slot(key).expect("live child handle");
        // SAFETY: the guest owns this pinned slot until its handle is consumed.
        unsafe { &raw mut (*slot.as_ptr()).task }
    }

    pub(super) fn resolve(&self, key: TaskKey) -> Option<ptr::NonNull<Task>> {
        // SAFETY: a live slot holds the dispatcher's task until retirement.
        unsafe { ptr::NonNull::new((*self.slot(key)?.as_ptr()).task.0) }
    }

    /// Only a run with local children can link two distinct tasks. A sole root
    /// is the entire FIFO and has no local joiner or following ready task.
    fn links(&self, key: TaskKey) -> Option<ptr::NonNull<SiblingLinks>> {
        if key == TaskKey::ROOT {
            return self
                .child_slots()
                .map(|children| ptr::NonNull::from(&children.root_links).cast());
        }
        let slot = self.child(key)?.as_ptr();
        // SAFETY: the generation check pins this child for the scheduler turn.
        Some(unsafe { ptr::NonNull::new_unchecked(&raw mut (*slot).links) })
    }
}

impl MountedDirectory {
    pub fn take_timer(&mut self, key: TaskKey, arm: u64) -> Option<ptr::NonNull<Task>> {
        let slot = self.slot(key)?.as_ptr();
        // SAFETY: the serial dispatcher has the slot's only scheduling turn.
        let slot = unsafe { &mut *slot };
        if !matches!(slot.armed(), Some(WaitTimer::Host(timer)) if timer.arm == arm) {
            return None;
        }
        slot.disarm();
        ptr::NonNull::new(slot.task.0)
    }

    pub fn retire(&mut self, key: TaskKey) {
        let index = NonZeroU32::new(key.slot).expect("child task");
        let slot = self.child(key).expect("live child").as_ptr();
        // SAFETY: the dispatcher unlinks the consumed handle before slot reuse.
        unsafe {
            let (newer, older) = ((*slot).newer, (*slot).older);
            if let Some(newer) = newer {
                (*self.child(newer).unwrap().as_ptr()).older = older;
            } else {
                (&mut *self.children.get()).as_mut().unwrap().newest =
                    older.filter(|&k| k != TaskKey::ROOT);
            }
            if let Some(older) = older.filter(|&key| key != TaskKey::ROOT) {
                (*self.child(older).unwrap().as_ptr()).newer = newer;
            }
        }
        // SAFETY: retirement holds the dispatcher claim.
        let children = unsafe { &mut *self.children.get() }.as_mut().unwrap();
        // SAFETY: the dispatcher has drained the child's wait and consumed its handle.
        unsafe {
            (*slot).mounted.disarm();
            let timer = (*slot).mounted.timer.take();
            (*slot).mounted = MountedSlot {
                timer,
                ..MountedSlot::default()
            };
            (*slot).links = SiblingLinks::default();
            if key.generation.get() < u32::MAX {
                (*slot).next_free = children.free.replace(index);
            }
        }
    }
}

impl Positions<TaskKey> for MountedDirectory {
    fn timer(&mut self, task: TaskKey) -> &mut Timer {
        // SAFETY: the dispatcher holds sole custody of this task and timer.
        let slot = unsafe { &mut *self.slot(task).expect("live timer").as_ptr() };
        let WaitTimer::Host(timer) = slot.timer_storage() else {
            unreachable!("host timer")
        };
        timer
    }

    fn remove_timer(&mut self, task: TaskKey) -> Option<Timer> {
        // SAFETY: only the serial dispatcher removes this registration.
        let slot = unsafe { &mut *self.slot(task).expect("live timer").as_ptr() };
        match slot.disarm() {
            WaitTimer::Host(timer) => Some(timer),
            WaitTimer::Cell(_) => unreachable!("host timer"),
        }
    }
}

impl crate::tasks::queue::ReadyLinks<TaskKey> for MountedDirectory {
    fn next(&self, key: TaskKey) -> Option<TaskKey> {
        // SAFETY: every queued key is live until the dispatcher removes it.
        self.links(key)
            .and_then(|links| unsafe { links.as_ref().ready_next })
    }
    fn set_next(&mut self, key: TaskKey, next: Option<TaskKey>) {
        // SAFETY: only the dispatcher changes scheduling links.
        if let Some(mut links) = self.links(key) {
            unsafe { links.as_mut().ready_next = next };
        } else {
            debug_assert!(next.is_none());
        }
    }
    fn take_next(&mut self, key: TaskKey) -> Option<TaskKey> {
        // SAFETY: only the dispatcher changes scheduling links.
        self.links(key)
            .and_then(|mut links| unsafe { links.as_mut().ready_next.take() })
    }
}

impl Task {
    /// # Safety
    /// The dispatcher holds this live task throughout the lookup.
    pub(super) unsafe fn older_task(task: *mut Self) -> *mut Self {
        unsafe { (*(*task).run).tasks.older((*task).key) }
    }
    // SAFETY: the caller owns the live task's scheduling turn.
    #[inline(never)]
    pub(super) unsafe fn continuation(task: *mut Self) -> *mut MountedSlot {
        unsafe {
            (*(*task).run)
                .tasks
                .slot((*task).key)
                .expect("live task")
                .as_ptr()
        }
    }

    /// The finishing task owns its join queue until every local joiner is ready.
    pub(super) unsafe fn wake_joiners(task: *mut Self) {
        unsafe {
            if (*task).key != TaskKey::ROOT {
                Waiters::wake_all(
                    Self::joiners(task),
                    #[cfg(feature = "prof")]
                    (super::WakeSource::Task, task, (*task).running.id),
                );
            }
        }
    }

    /// A guest task handle can join only a locally spawned child.
    pub(super) unsafe fn joiners(task: *mut Self) -> *mut Waiters {
        unsafe {
            let links = (*(*task).run).tasks.links((*task).key).expect("local join");
            &raw mut (*links.as_ptr()).waiters
        }
    }
}

/// A circular FIFO. The last waiter's successor is the oldest waiter.
/// The condition and its dispatcher stay live until the last waiter unlinks.
#[derive(Default)]
#[repr(transparent)]
pub struct Waiters(WaitQueue);

impl Waiters {
    pub(crate) fn inbox(core: &crate::unit::ledger::conn::ConnCore) -> *mut Self {
        core.receive_waiters().cast()
    }

    #[cfg(feature = "unit-check")]
    pub fn is_empty(&self) -> bool {
        self.0.last.is_none()
    }

    unsafe fn links(&self, key: TaskKey) -> Option<ptr::NonNull<SiblingLinks>> {
        // SAFETY: the occupied wait queue pins its owning directory.
        unsafe { (*self.0.directory.cast::<Continuations>()).links(key) }
    }

    pub(super) unsafe fn push(queue: *mut Self, task: *mut Task) {
        // SAFETY: the active task owns the queue. An occupied queue belongs to this run.
        unsafe {
            let key = (*task).key;
            (*queue).0.directory = (*(*task).run).tasks.0.as_ptr().cast();
            let record = Task::continuation(task);
            (*record).waiting_on = queue;
            let Some(last) = (*queue).0.last.replace(key) else {
                return;
            };
            let tail = (*queue).links(last).unwrap().as_ptr();
            let first = (*tail).next.unwrap_or(last);
            let links = (*queue).links(key).unwrap().as_ptr();
            (*links).previous = Some(last);
            (*links).next = Some(first);
            (*tail).next = Some(key);
            (*(*queue).links(first).unwrap().as_ptr()).previous = Some(key);
        }
    }

    pub(super) unsafe fn remove(task: *mut Task) {
        // SAFETY: the wait pins its queue. Removal happens before the key can retire.
        unsafe {
            (*(*task).run).disarm(task);
            let record = Task::continuation(task);
            let queue = &mut *(*record).waiting_on;
            let key = (*task).key;
            let neighbours = queue.links(key).and_then(|mut links| {
                let links = links.as_mut();
                links.next.take().zip(links.previous.take())
            });
            if let Some((next, previous)) = neighbours.filter(|(next, _)| *next != key) {
                (*queue.links(previous).unwrap().as_ptr()).next = Some(next);
                (*queue.links(next).unwrap().as_ptr()).previous = Some(previous);
                if queue.0.last == Some(key) {
                    queue.0.last = Some(previous);
                }
            } else {
                queue.0.last = None;
                queue.0.directory = ptr::null();
            }
            (*record).waiting_on = ptr::null_mut();
        }
    }

    /// # Safety
    /// The current commit holds the queue and its dispatcher throughout the wake.
    pub(crate) unsafe fn wake_all(
        queue: *mut Self,
        #[cfg(feature = "prof")] source: (super::WakeSource, *mut Task, u64),
    ) -> usize {
        let mut count = 0;
        // SAFETY: unlinking the head advances the FIFO before its task becomes runnable.
        unsafe {
            while let Some(last) = (*queue).0.last {
                let first = (*queue)
                    .links(last)
                    .and_then(|links| links.as_ref().next)
                    .unwrap_or(last);
                let task = (*(*queue).0.directory.cast::<Continuations>())
                    .resolve(first)
                    .unwrap()
                    .as_ptr();
                #[cfg(feature = "prof")]
                super::prof_wake(task, source.0, source.1, source.2);
                Self::remove(task);
                (*(*task).run).ready(task);
                count += 1;
            }
        }
        count
    }
}

#[cfg(feature = "unit-check")]
pub unsafe fn task_stack(handle: *const TaskHandle) -> Option<usize> {
    // SAFETY: the test owns the live task handle and the task is off-CPU.
    unsafe {
        (*TaskHandle::mounted(handle))
            .stack
            .as_ref()
            .map(|stack| stack.bounds().0)
    }
}

#[cfg(feature = "unit-check")]
pub unsafe fn task_waits_for_provider(handle: *const TaskHandle) -> bool {
    // SAFETY: the fixture owns this live handle throughout the check.
    unsafe { (*TaskHandle::mounted(handle)).state == super::State::Provider }
}
