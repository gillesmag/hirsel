//! FFI-6: the pointer index is retired at issue and the ordinal at delivery.
//! Reserved slots account for every make in flight, so delivery allocates nothing.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{Kind, Parameter, RELEASE_WAIT_OP};
use crate::tasks::{self, Outside};
use crate::{
    Context,
    provider::{Outcome, Provider, Request, Step, Wait},
};
use std::{hash::RandomState, ptr, sync::Mutex};

/// A thunk takes a pair of words per argument. Scalars use the first,
/// loans use both, and handles start with the ordinal in the first word and
/// are passed to C using the pointer resolved into the second.
pub type Argument = [u64; 2];

pub const RELEASED: u8 = 2;
pub const IN_USE: u8 = 3;
pub const WRONG_KIND: u8 = 4;
pub const ALREADY_HELD: u8 = 5;
pub const NEEDS_HOST_DIR: u8 = 6;
/// FFI-13: the handle's instance was discarded.
pub const DISCARDED: u8 = 7;

unsafe extern "Rust" {
    /// A host Dir grant's stable descriptor and whether it may write, or
    /// `None` for a Dir the OS provider does not serve. The OS provider
    /// defines it and retains the descriptor until the run ends.
    #[link_name = "hirsel_rt_foreign_host_root"]
    fn host_root(context: *const Context, grant: u64) -> Option<(i32, bool)>;
}

#[derive(Default)]
pub struct Handles(Mutex<Table>);

// This table alone grows fallibly. Its own hash table crate keeps that path
// out of the growth code every infallible kernel table shares, which the
// optimizer specializes for infallible growth.
#[derive(Default)]
struct Table {
    entries: hashbrown::HashMap<u64, Handle, RandomState>,
    /// Pointers held, by instance generation (FFI-12); a native one is 0.
    pointers: hashbrown::HashSet<(u64, u64), RandomState>,
    last_ordinal: u64,
    newest: u64,
    reserved: usize,
}

struct Handle {
    pointer: u64,
    kind: &'static Kind,
    /// The contained instance generation that made it; 0 for native.
    instance: u64,
    /// Its instance was discarded (FFI-13): every use refuses.
    orphaned: bool,
    in_flight: bool,
    older: u64,
    newer: u64,
    release_waiters: Option<WaitLink>,
}

#[derive(Clone, Copy)]
pub struct Operands {
    pub table: *const Handles,
    pub arguments: *mut Argument,
    pub parameters: *const Parameter,
    pub count: usize,
    pub result: Option<&'static Kind>,
    pub release: bool,
    /// The contained instance the call enters; 0 for native.
    pub instance: u64,
}

impl Operands {
    /// # Safety
    /// The call owns its packed argument words across all three phases. The
    /// kinds table is immutable and all nonnull kinds name live descriptors.
    unsafe fn for_handles(self, mut apply: impl FnMut(*mut Argument, &'static Kind)) {
        for i in 0..self.count {
            // SAFETY: the descriptor and words have the same, live extent.
            unsafe {
                if let Some(kind) = (*self.parameters.add(i)).kind.as_ref() {
                    apply(self.arguments.add(i), kind);
                }
            }
        }
    }

    /// # Safety
    /// As for_handles. Caller owns the frame until delivery.
    pub unsafe fn prepare(self, context: *mut Context, site: u64) -> u8 {
        if let Err(stop) = crate::worker_fault::room(crate::worker_fault::RUNTIME_ROOM) {
            crate::run_stop::raise(stop);
        }
        // SAFETY: the pinned run owns the handle table.
        let table = unsafe { &*self.table };
        {
            // SAFETY: the descriptor supplies exactly count immutable parameter rows.
            let params = if self.count == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(self.parameters, self.count) }
            };
            let mut state = table
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // SAFETY: descriptor and args are the caller's pinned operands.
            match unsafe { state.preflight(context, self, params) } {
                Preflight::Ready => return 0,
                Preflight::Refused(status) => return status,
                Preflight::Stop(stop) => {
                    drop(state);
                    crate::run_stop::raise(stop);
                }
                Preflight::Wait => {}
            }
        }
        // SAFETY: Wait is possible only for a single release operand.
        unsafe { wait_for_use(context, self, site) }
    }

    /// # Safety
    /// Exactly one rollback may run, before issue, after successful preflight.
    pub unsafe fn rollback(self) {
        // SAFETY: preflight owns these in-flight handles and any reservation.
        unsafe {
            let mut state = (*self.table)
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.for_handles(|word, _| {
                #[expect(clippy::unwrap_used, reason = "preflight marked these handles")]
                state.entries.get_mut(&(*word)[0]).unwrap().make_live();
            });
            if self.result.is_some() {
                state.reserved -= 1;
            }
        }
    }

    /// # Safety
    /// Exactly once after successful preflight, when C starts.
    pub unsafe fn issue(self) {
        if self.release {
            // SAFETY: release preflight marked the single handle in flight.
            unsafe {
                let mut state = (*self.table)
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state
                    .pointers
                    .remove(&(self.instance, (*self.arguments)[1]));
            }
        }
        for i in 0..self.count {
            // SAFETY: preflight pinned this open directory in the run, and the
            // issued thunk alone receives and owns the new descriptor.
            unsafe {
                if (*self.parameters.add(i)).dir {
                    let word = &mut *self.arguments.add(i);
                    let fd = libc::openat(
                        word[0] as i32,
                        c".".as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
                    );
                    word[0] = fd as i64 as u64;
                }
            }
        }
    }

    /// # Safety
    /// Exactly once after the thunk has returned, for a prepared issued call.
    pub unsafe fn deliver(self, bits: u64) -> Outcome {
        // SAFETY: this call owns each in-flight operand and its result reservation.
        unsafe {
            let mut state = (*self.table)
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.release {
                state.remove((*self.arguments)[0]).wake_releases();
            } else {
                self.for_handles(|word, _| {
                    #[expect(clippy::unwrap_used, reason = "preflight marked these handles")]
                    state.entries.get_mut(&(*word)[0]).unwrap().make_live();
                });
            }
            let Some(kind) = self.result else {
                return Outcome {
                    value: bits,
                    ..Outcome::default()
                };
            };
            state.reserved -= 1;
            if bits == 0 {
                return Outcome::default();
            }
            if !state.pointers.insert((self.instance, bits)) {
                return Outcome {
                    status: ALREADY_HELD,
                    ..Outcome::default()
                };
            }
            Outcome {
                value: state.insert(bits, kind, self.instance),
                ..Outcome::default()
            }
        }
    }
}

enum Preflight {
    Ready,
    Refused(u8),
    Wait,
    Stop(crate::run_stop::Stop),
}

impl Handle {
    fn make_live(&mut self) {
        self.in_flight = false;
        self.wake_releases();
    }

    fn wake_releases(&mut self) {
        let mut next = self.release_waiters.take();
        while let Some(link) = next {
            // SAFETY: each waiter is pinned until it runs its next check, and
            // only the table lock reads and clears this link and wake token.
            unsafe {
                next = (*link.0).next.take();
                (*link.0).armed = false;
                #[expect(clippy::unwrap_used, reason = "an armed waiter has its job")]
                (*link.0).outside.as_ref().unwrap().ready((*link.0).token);
            }
        }
    }
}

impl Table {
    /// # Safety
    /// The queue and words are pinned and this call is entering preflight.
    unsafe fn preflight(
        &mut self,
        context: *mut Context,
        call: Operands,
        params: &[Parameter],
    ) -> Preflight {
        // SAFETY: preflight examines the words only. No state changes unless
        // the left-to-right check succeeds for every argument.
        unsafe {
            for (i, parameter) in params.iter().enumerate() {
                let word = call.arguments.add(i);
                if parameter.dir {
                    let Some((fd, rights)) = host_root(context, (*word)[0]) else {
                        return Preflight::Refused(NEEDS_HOST_DIR);
                    };
                    word.write([fd as u64, u64::from(rights)]);
                }
                let Some(kind) = parameter.kind.as_ref() else {
                    continue;
                };
                let ordinal = (*word)[0];
                let Some(handle) = self.entries.get(&ordinal) else {
                    return Preflight::Refused(RELEASED);
                };
                if handle.orphaned {
                    // FFI-13: a release passing an orphaned handle consumes it.
                    if call.release && i == 0 {
                        self.remove(ordinal);
                    }
                    return Preflight::Refused(DISCARDED);
                }
                let duplicate = (0..i).any(|prior| {
                    !params[prior].kind.is_null() && (*call.arguments.add(prior))[0] == ordinal
                });
                if duplicate || (handle.in_flight && !call.release) {
                    return Preflight::Refused(IN_USE);
                } else if !ptr::eq(handle.kind, kind) {
                    return Preflight::Refused(WRONG_KIND);
                } else if handle.in_flight {
                    return Preflight::Wait;
                }
            }
            if call.result.is_some()
                && let Err(stop) = self.reserve()
            {
                return Preflight::Stop(stop);
            }
            call.for_handles(|word, _| {
                #[expect(clippy::unwrap_used, reason = "preflight checked each handle")]
                let handle = self.entries.get_mut(&(*word)[0]).unwrap();
                handle.in_flight = true;
                (*word)[1] = handle.pointer;
            });
        }
        Preflight::Ready
    }

    fn reserve(&mut self) -> Result<(), crate::run_stop::Stop> {
        let needed = self
            .reserved
            .checked_add(1)
            .ok_or_else(|| crate::run_stop::Stop::from_static(b"HostHandles"))?;
        if self.last_ordinal.checked_add(needed as u64).is_none() {
            return Err(crate::run_stop::Stop::from_static(b"HostHandles"));
        }
        if self.entries.try_reserve(needed).is_err() || self.pointers.try_reserve(needed).is_err() {
            return Err(crate::run_stop::Stop::from_static(b"HostMemory"));
        }
        self.reserved = needed;
        Ok(())
    }

    fn insert(&mut self, pointer: u64, kind: &'static Kind, instance: u64) -> u64 {
        self.last_ordinal += 1;
        let ordinal = self.last_ordinal;
        if let Some(newest) = self.entries.get_mut(&self.newest) {
            newest.newer = ordinal;
        }
        self.entries.insert(
            ordinal,
            Handle {
                pointer,
                kind,
                instance,
                orphaned: false,
                in_flight: false,
                older: self.newest,
                newer: 0,
                release_waiters: None,
            },
        );
        self.newest = ordinal;
        ordinal
    }

    fn remove(&mut self, ordinal: u64) -> Handle {
        #[expect(clippy::unwrap_used, reason = "callers remove a held handle")]
        let handle = self.entries.remove(&ordinal).unwrap();
        if let Some(older) = self.entries.get_mut(&handle.older) {
            older.newer = handle.newer;
        }
        if let Some(newer) = self.entries.get_mut(&handle.newer) {
            newer.older = handle.older;
        } else {
            self.newest = handle.older;
        }
        handle
    }
}

impl Handles {
    pub fn kind(&self, ordinal: u64) -> Option<&'static Kind> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&ordinal)
            .map(|handle| handle.kind)
    }

    /// FFI-13: a mechanical release skips an orphaned handle and consumes it.
    /// Whether it did.
    pub fn consume_orphan(&self, ordinal: u64) -> bool {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.entries.get(&ordinal).is_some_and(|h| h.orphaned) {
            return false;
        }
        state.remove(ordinal);
        true
    }

    /// FFI-13: a discarded instance's live and in-flight handles are
    /// orphaned, and a call that made none returns its reservation.
    pub fn orphan(&self, instance: u64, reserved: bool) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if reserved {
            state.reserved -= 1;
        }
        let Table {
            entries, pointers, ..
        } = &mut *state;
        for handle in entries.values_mut().filter(|h| h.instance == instance) {
            handle.orphaned = true;
            handle.in_flight = false;
            pointers.remove(&(instance, handle.pointer));
        }
    }

    /// FFI-13: at its task's end an instance is dropped, and its handles are
    /// consumed with no release.
    pub fn consume(&self, instance: u64) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ordinals: Vec<u64> = state
            .entries
            .iter()
            .filter(|(_, h)| h.instance == instance)
            .map(|(&ordinal, _)| ordinal)
            .collect();
        for ordinal in ordinals {
            let handle = state.remove(ordinal);
            state.pointers.remove(&(instance, handle.pointer));
        }
    }

    /// Take the most recently made remaining obligation after the last task.
    pub fn pop(&self) -> Option<(&'static Kind, Argument)> {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ordinal = state.newest;
        let handle = state.entries.get(&ordinal)?;
        let pointer = handle.pointer;
        let kind = handle.kind;
        let instance = handle.instance;
        state.pointers.remove(&(instance, pointer));
        state.remove(ordinal);
        Some((kind, [ordinal, pointer]))
    }
}

struct ReleaseWait {
    context: *mut Context,
    operands: Operands,
    outcome: Outcome,
    outside: Option<Outside>,
    token: u64,
    armed: bool,
    next: Option<WaitLink>,
}

#[derive(Clone, Copy)]
struct WaitLink(*mut ReleaseWait);
// SAFETY: the scheduler pins a registered waiter. The table mutex owns every
// link, and wakes relinquish it before the waiting task can return.
unsafe impl Send for WaitLink {}

/// # Safety
/// A release was blocked on an in-flight use. Its single handle argument and
/// the current task are pinned until delivery.
unsafe fn wait_for_use(context: *mut Context, operands: Operands, site: u64) -> u8 {
    unsafe extern "C" fn wait(raw: *mut u8, _: *mut Request, token: u64) -> Wait {
        let link = WaitLink(raw.cast());
        // SAFETY: the caller pins this frame. The table lock owns all changes
        // to its wait link and recognizes a delivered use before reserving it.
        unsafe {
            let mut state = (*(*link.0).operands.table)
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let frame = &mut *link.0;
            let parameter = &*frame.operands.parameters;
            debug_assert!(!parameter.dir && frame.operands.count == 1);
            match state.preflight(
                frame.context,
                frame.operands,
                std::slice::from_ref(parameter),
            ) {
                Preflight::Ready => Wait::default(),
                Preflight::Refused(status) => {
                    frame.outcome.status = status;
                    Wait::default()
                }
                Preflight::Stop(stop) => {
                    drop(state);
                    crate::run_stop::record(stop);
                    Wait::default()
                }
                Preflight::Wait => {
                    if !frame.armed {
                        let ordinal = (*frame.operands.arguments)[0];
                        #[expect(clippy::unwrap_used, reason = "preflight checked the handle")]
                        let handle = state.entries.get_mut(&ordinal).unwrap();
                        frame.outside.get_or_insert_with(Outside::begin);
                        frame.token = token;
                        frame.next = handle.release_waiters.replace(link);
                        frame.armed = true;
                    }
                    Wait {
                        kind: crate::provider::WAIT_PARK,
                        ..Wait::default()
                    }
                }
            }
        }
    }

    unsafe extern "C" fn issue(raw: *mut u8, _: *mut Request, _: u64) -> Step {
        // SAFETY: wait detached the frame after marking a result; issue is
        // synchronous and no consumer can still reach it.
        unsafe {
            Step {
                outcome: (*raw.cast::<ReleaseWait>()).outcome,
                ..Step::default()
            }
        }
    }

    #[expect(clippy::unreachable, reason = "release issues synchronously")]
    unsafe extern "C" fn resume(_: *mut u8, _: *mut Request, _: u64) -> Step {
        unreachable!("release eligibility yields a synchronous issue");
    }
    #[expect(clippy::unreachable, reason = "a release is not cancellable")]
    unsafe extern "C" fn abort(_: *mut u8, _: *mut Request, _: u64, _: u8) -> Outcome {
        unreachable!("a release is not cancellable");
    }

    let mut frame = ReleaseWait {
        context,
        operands,
        outcome: Outcome::default(),
        outside: None,
        token: 0,
        armed: false,
        next: None,
    };
    let provider = Provider {
        state: (&raw mut frame).cast(),
        wait,
        issue,
        resume,
        abort,
        deliver: crate::provider::port::os_deliver,
    };
    tasks::before_provider_entry();
    let mut request = super::helpers::request(RELEASE_WAIT_OP, site);
    // SAFETY: the frame and task stay pinned while waiting for this release.
    unsafe {
        tasks::provider_operation(context, &provider, &mut request, Default::default()).status
    }
}
