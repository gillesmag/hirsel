//! Units and connections in the language (CONC-15, CONC-17): the entry points
//! the emitters call for `conn.*` and `task.spawn_unit`, over the unit ledger.
//!
//! Each run of a task scheduler is one unit. Its ledger context (`LangUnit`)
//! lives beside the scheduler; the unit's port readies the scheduler, which
//! takes every arrival at a scheduler turn (`pump`) and wakes the tasks that
//! wait on it. Helper units run on the unit pool beside their spawner.
//!
//! Byte accounting has one authority: the program's limits (`limit.rs`).
//! A connection's or helper's charge is a `Held` admitted from the creating
//! task's limit. A helper's end take splits its charge: the owner gets back
//! the task record, the unused part of `n` and the unused cell, keeps
//! `size(R)` and the result's content until the join, and holds each
//! connection the helper left behind until that connection's last release.
//! The ledger keeps the unit graph (ports, connection words, room balances,
//! settlements, helper ends) and no books of its own: a language unit is
//! unfunded, and every byte it moves is a `Held` or a block's own charge.
//!
//! An item's flat bytes occupy its reserved arrival slot. Sequence content
//! (a `List` of plain elements or a `String`) occupies the room at length
//! capacity. Clients move as handles. Sockets move with their registrations detached.
use crate::readiness::quiescence::{Member, RunView};
use crate::tasks::layout::{Body, TaskLayout};
use crate::{
    Context, block,
    cause::{BOUNDS, CANCELLED, Cause},
    causes::{self, Causes, Cell},
    unit::{
        UnitKey,
        ledger::{
            LedgerTake, Took, UnitCtx, Value,
            conn::{Client, ConnCore, Inbox},
        },
        sockets::CrossingSockets,
    },
};
use crate::{
    context,
    tasks::{self, Waiters},
};
use crate::{limit::Capacity, readiness::Readies, run_stop::stop_static};
use hirsel_core_layout::{
    charge::{self, CONNECTION_MAX_CAPACITY as MAX_CAP, CONNECTION_MAX_ROOM as MAX_ROOM},
    cross::{CLIENT, MEDIA, SEQ, SHARED, SOCKET},
};
use std::{collections::HashMap, mem::MaybeUninit, ptr, sync::Arc};

pub mod held;
pub mod inbox;
use held::{Held, UnitCharges};
pub use inbox::{
    ReceiveOutcome, hirsel_core_conn_receive, hirsel_core_conn_receive_rec,
    hirsel_core_conn_receive_until, hirsel_core_inbox_drop,
};
pub mod crossing;
pub mod ending;
pub mod local;
use crate::unit::spawn::SpawnEntry;
use crossing::{TapeHelper, tape_group};
pub(crate) use ending::{abandon, cancel};
use ending::{end_take, wait_end};
pub mod packing;
#[cfg(feature = "record")]
pub mod replay;
pub mod sockets;
use sockets::{attach_sockets, detach_sockets, socket_offsets, take_sockets};
pub mod takes;
use crate::unit::packing::{
    CrossSend, item_charge, live_charge, live_rows, pack, round8, set_word, word,
};
use packing::{drop_packed_owners, free_owners, unpack, unpack_owners};

/// Keyed by addresses and slot ids; a fixed seed keeps lookups cheap.
type Map<K, V> = HashMap<K, V, foldhash::fast::FixedState>;
fn map<K, V>() -> Map<K, V> {
    HashMap::with_hasher(foldhash::fast::FixedState::with_seed(0))
}

/// A task waiting on one waiting send's settlement.
struct SendWait {
    waiters: Waiters,
    settled: Option<Took>,
}

struct SchedulerHooks {
    bind_readies: fn(&LangUnit, UnitKey, Option<Arc<RunView>>) -> Readies,
    pump: unsafe fn(&mut LangUnit, Option<&tasks::Continuations>),
    drop_root: unsafe fn(*mut LangUnit),
}

// Plain task schedulers reach these entry points only after a language Unit
// installs its inbox. All Units in this image use the same operations.
static SCHEDULER_HOOKS: std::sync::OnceLock<SchedulerHooks> = std::sync::OnceLock::new();

#[expect(clippy::expect_used, reason = "launch installs the hooks")]
fn scheduler_hooks() -> &'static SchedulerHooks {
    SCHEDULER_HOOKS.get().expect("language Unit installed")
}

/// State opened by nested spawns, waiting sends and surviving charges.
#[derive(Default)]
pub(crate) struct UnitOperations {
    spawn_layout: Option<Arc<helper::SpawnLayout>>,
    sends: Option<Box<Map<u32, *mut SendWait>>>,
    charges: Option<Box<UnitCharges>>,
}

pub struct LangUnit {
    pub ctx: UnitCtx,
    /// The unit's recording: its run's, or its helper stream's.
    #[cfg(feature = "record")]
    tape: Option<crate::recording::group::Group>,
    /// Takes now are at a scheduler pump (point kind 1).
    #[cfg(feature = "record")]
    pumping: bool,
    /// A replaying unit's helpers, unstarted until their recorded end take.
    #[cfg(feature = "record")]
    unstarted: Map<usize, (UnitCtx, JoinTerms)>,
    /// The host files of the context that bound the unit's recording, whose
    /// run's `Secret`s an arriving one joins on replay.
    #[cfg(feature = "record")]
    files: *mut hirsel_rt_reactor::Sockets,
    /// Replay: the own connection whose `LastRelease` was just admitted at
    /// this pump, so `inbox_drop` knows whether `on_released` ran at record.
    #[cfg(feature = "record")]
    last_released: Option<usize>,
    /// NET-20: the inboxes a shared receive watches.
    local: local::Local,
}

impl LangUnit {
    fn operations(&mut self) -> &mut UnitOperations {
        self.ctx.rare().operations.get_or_insert_with(Box::default)
    }

    pub(crate) fn socket_registry(&self) -> *mut hirsel_rt_reactor::Sockets {
        self.ctx.socket_registry()
    }

    fn take_send(&mut self, id: u32) -> Option<*mut SendWait> {
        let ops = self.ctx.lang_operations_mut()?;
        let sends = ops.sends.as_mut()?;
        let waiter = sends.remove(&id);
        if sends.is_empty() {
            ops.sends = None;
            if ops.spawn_layout.is_none() && ops.charges.is_none() {
                self.ctx.rare().operations = None;
            }
        }
        waiter
    }

    fn inbox_handle(&self, key: usize) -> Option<*mut InboxH> {
        Some(self.ctx.inbox_handle(key)?.cast::<InboxH>().as_ptr())
    }

    pub(crate) fn bind_readies(&self, key: UnitKey, run: Option<Arc<RunView>>) -> Readies {
        (scheduler_hooks().bind_readies)(self, key, run)
    }

    /// # Safety
    /// The scheduler owns the unit for this commit.
    pub(crate) unsafe fn pump_ready(&mut self, directory: Option<&tasks::Continuations>) {
        self.set_pumping(true);
        // SAFETY: forwarded to the installed unit hook.
        unsafe { (scheduler_hooks().pump)(self, directory) }
        self.set_pumping(false);
    }

    /// # Safety
    /// The scheduler owns the root allocated by `root_unit`; no task runs.
    pub(crate) unsafe fn end_root(unit: *mut Self) {
        // SAFETY: forwarded to the installed unit hook.
        unsafe { (scheduler_hooks().drop_root)(unit) }
    }

    fn new(ctx: UnitCtx) -> Self {
        SCHEDULER_HOOKS.get_or_init(|| SchedulerHooks {
            bind_readies: |unit, key, run| Readies::bind(unit.ctx.port.clone(), key, run),
            pump: |unit, directory| unsafe {
                crate::tasks::host_input::pump_unit(unit, false, directory)
            },
            drop_root: drop_root_unit,
        });
        Self {
            ctx,
            #[cfg(feature = "record")]
            tape: None,
            #[cfg(feature = "record")]
            pumping: false,
            #[cfg(feature = "record")]
            unstarted: map(),
            #[cfg(feature = "record")]
            files: ptr::null_mut(),
            #[cfg(feature = "record")]
            last_released: None,
            local: Default::default(),
        }
    }
}

/// A root unit, made at the first unit operation of a run that is not a helper.
pub(crate) fn root_unit(readies: &Readies) -> *mut LangUnit {
    let unit = Box::new(LangUnit::new(readies.make_language_unit()));
    unit.ctx.port.arm();
    Box::into_raw(unit)
}

/// # Safety
/// The scheduler owns this root unit and no task runs.
unsafe fn drop_root_unit(u: *mut LangUnit) {
    // SAFETY: made by `root_unit`.
    let mut u = unsafe { Box::from_raw(u) };
    #[cfg(feature = "record")]
    crate::recording::units::replay::drain_survivors(u.tape);
    u.ctx.end_root();
}

/// Take every arrival and wake what waits on it; then arm the port so the
/// next publish readies the scheduler. Runs in a commit.
pub(crate) unsafe fn pump(u: &mut LangUnit) {
    // SAFETY: the caller owns the unit for this commit.
    unsafe { crate::tasks::host_input::pump_unit(u, false, None) };
}

/// Wake what waits on one take.
/// # Safety
/// The caller owns the unit for this commit; every registered frame and
/// handle is pinned while registered.
#[inline(always)]
pub(crate) unsafe fn on_take(
    u: &mut LangUnit,
    arrival: crate::tasks::host_input::UnitArrival,
    wake_inboxes: bool,
    directory: Option<&tasks::Continuations>,
) {
    let (took, id) = arrival.into_parts();
    // SAFETY: by the contract.
    unsafe {
        match took {
            Took::Item | Took::Close | Took::SealAnswer => {
                local::took(u, id);
                if let Some(h) = u.inbox_handle(id) {
                    if took == Took::Item {
                        take_sockets(u, &*h);
                    }
                    if wake_inboxes {
                        Waiters::wake_all(
                            Waiters::inbox(&*h),
                            #[cfg(feature = "prof")]
                            (crate::prof::WakeSource::Unknown, ptr::null_mut(), 0),
                        );
                    }
                }
            }
            Took::Accepted(s) | Took::Closed(s) | Took::Withdrawn(s) => {
                if let Took::Closed(s) = took
                    && let Some(v) = u.ctx.closed_value(s)
                {
                    u.ctx.drop_value(v);
                }
                if let Some(w) = u.take_send(s) {
                    (*w).settled = Some(took);
                    Waiters::wake_all(
                        &raw mut (*w).waiters,
                        #[cfg(feature = "prof")]
                        (crate::prof::WakeSource::Unknown, ptr::null_mut(), 0),
                    );
                }
            }
            Took::HelperEnd => {
                let h = std::ptr::with_exposed_provenance_mut::<HelperH>(id);
                end_take(u, &mut *h);
                Waiters::wake_all(
                    &raw mut (*h).waiters,
                    #[cfg(feature = "prof")]
                    (crate::prof::WakeSource::Unknown, ptr::null_mut(), 0),
                );
            }
            Took::LastRelease => u.refund_retained(id),
            Took::Credits => {}
            Took::SharedRelease => crate::shared::clean(u, tasks::current_context(), id as *mut u8),
            Took::Cancel => tasks::cancel_root(directory),
        }
    }
}

/// # Safety
/// A task of this run is running.
pub unsafe fn unit() -> &'static mut LangUnit {
    // SAFETY: the scheduler pins its unit for the run.
    unsafe { &mut *tasks::lang_unit() }
}

// ---------------------------------------------------------------------------
// Connections
// ---------------------------------------------------------------------------

/// A guest inbox owns a counted reference to its channel slot.
pub type InboxH = ConnCore;

pub mod client;
pub use client::ClientH;

#[repr(C)]
pub struct ConnNew {
    pub client: *mut ClientH,
    pub inbox: *mut InboxH,
    pub available: u64,
    /// 0 made or Capacity (null handles), 1 failed (`Bounds` recorded).
    pub status: u8,
}

/// `conn.new[T](cap, bytes b)`: admits `64 + cap × size(T) + b`.
/// # Safety
/// Live task context; `cross` is T's descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_conn_new(
    context: *mut Context,
    cap: u64,
    b: u64,
    item: *const crate::unit::cross::Cross,
    logical: u64,
    site: u64,
) -> ConnNew {
    // SAFETY: the task owns its context; the descriptor lives for the call.
    unsafe {
        let refused = |available| ConnNew {
            client: ptr::null_mut(),
            inbox: ptr::null_mut(),
            available,
            status: 0,
        };
        if cap == 0 {
            causes::record(&mut *context, Cause::new(BOUNDS, site));
            return ConnNew {
                client: ptr::null_mut(),
                inbox: ptr::null_mut(),
                available: 0,
                status: 1,
            };
        }
        let charge = cap
            .checked_mul(logical)
            .and_then(|s| s.checked_add(charge::CONNECTION_BASE))
            .and_then(|s| s.checked_add(b));
        // A connection the connection word cannot hold is refused as one no
        // limit admits.
        let Some(charge) = charge.filter(|_| cap <= MAX_CAP && b <= MAX_ROOM) else {
            return refused(0);
        };
        let held = match Held::admit(&*context, charge) {
            Ok(held) => held,
            Err(e) => return refused(e.available),
        };
        let (u, owners, bytes) = (unit(), (*item).owners(), (*item).bytes as usize);
        let (inbox, client) = u.ctx.conn_open(cap, logical, b, bytes, owners);
        #[cfg(not(feature = "standalone"))]
        crate::unit::ledger::conn::opened(&client);
        let key = Arc::as_ptr(&inbox.0) as usize;
        inbox.0.bind_guest((*context).host_files, held);
        let ih = Arc::into_raw(inbox.0).cast_mut();
        let client = ClientH::publish(client);
        #[cfg(feature = "record")]
        takes::conn_new(u, key, client, &*item, (cap, b, logical));
        ConnNew {
            client,
            inbox: ih,
            available: 0,
            status: 0,
        }
    }
}

/// `conn.client(c)`: one more client; admits nothing.
/// # Safety
/// A live client borrow.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_conn_client(client: *mut ClientH) -> *mut ClientH {
    // SAFETY: the borrow pins the client.
    unsafe {
        let client = ClientH::publish(Client::clone_from_channel(ClientH::channel(client)));
        #[cfg(feature = "record")]
        takes::client_new(unit(), client);
        client
    }
}

/// # Safety
/// Transfers the client.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_client_drop(_context: *mut Context, client: *mut ClientH) {
    // SAFETY: the caller transfers the handle.
    unsafe {
        #[cfg(feature = "record")]
        takes::client_drop(unit(), client);
        unit().drop_client(ClientH::take(client));
    }
}

#[repr(C)]
pub struct SendOutcome {
    /// 0 accepted (x moved), 1 closed, 2 full; x stays the caller's unless
    /// accepted.
    pub outcome: u8,
    /// 1: the task failed (`Cancelled` at the wait, or `Bounds`), x still its.
    pub status: u8,
}

/// `conn.send` (`wait`) and `conn.try_send`.
/// # Safety
/// A live client borrow and an initialized item of the connection's layout.
#[unsafe(no_mangle)]
#[expect(clippy::unreachable, reason = "a stackful send never parks")]
pub unsafe extern "C" fn hirsel_core_conn_send(
    context: *mut Context,
    client: *mut ClientH,
    value: *mut u8,
    site: u64,
    wait: bool,
) -> SendOutcome {
    // SAFETY: by the contract; the stackful form never parks returning.
    unsafe { conn_send::<false>(context, client, value, site, wait, false) }
        .unwrap_or_else(|| unreachable!())
}

/// The returnable form of `conn.send` (`RtOp::Returnable`): `word` is the
/// caller's child word, 1 while the send waits with the stack given back.
/// # Safety
/// As `hirsel_core_conn_send`, in a task that runs a returnable root; a
/// resume passes the same client and item place.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_conn_send_rec(
    context: *mut Context,
    word: *mut u64,
    client: *mut ClientH,
    value: *mut u8,
    site: u64,
) -> SendOutcome {
    // SAFETY: by the contract.
    unsafe {
        let sent = conn_send::<true>(context, client, value, site, true, *word != 0);
        tasks::returned(
            word,
            sent,
            SendOutcome {
                outcome: 0,
                status: 0,
            },
        )
    }
}

/// A waiting send's state from its registration to its settlement: on the
/// stack in the stackful form, in the frame record in the returnable one.
pub struct SendRec {
    frame: SendWait,
    id: u32,
    withdrawn: bool,
    sockets: Option<CrossingSockets>,
}

/// `REC` parks with the stack given back (None) and keeps the waiting
/// send's state in the frame record; `resumed` continues that wait.
#[inline(always)]
unsafe fn conn_send<const REC: bool>(
    context: *mut Context,
    client: *mut ClientH,
    value: *mut u8,
    site: u64,
    wait: bool,
    resumed: bool,
) -> Option<SendOutcome> {
    let out = |outcome| Some(SendOutcome { outcome, status: 0 });
    let failed = Some(SendOutcome {
        outcome: 0,
        status: 1,
    });
    // SAFETY: the caller pins the client and the value; the record outlives
    // the wait and only this task's fiber touches it.
    unsafe {
        let handle = client;
        let client = &*ClientH::channel(client);
        let live = client.live(value);
        let owners: &[[u64; 4]] = live.as_deref().unwrap_or(client.seqs());
        let live_sockets: Option<Vec<u64>> = live.as_deref().map(|r| socket_offsets(r).collect());
        let task = tasks::current_task();
        let sockets_at = live_sockets.as_deref().unwrap_or(client.socket_offsets());
        let offsets = || sockets_at.iter().copied();
        let mut local = MaybeUninit::<SendRec>::uninit();
        // The returnable form's state is in the record; the fast path that
        // never waits leaves it untouched.
        let state: *mut SendRec;
        if REC && resumed {
            state = tasks::held_send();
        } else {
            tasks::before_commit_for(task);
            if wait && tasks::check_cancel_for(context, site, task) != 0 {
                return failed;
            }
            let charge = item_charge(value, owners);
            let sockets = if offsets().next().is_none() {
                None
            } else {
                detach_sockets(context, value, offsets())
            };
            use crate::tasks::host_input::{ConnectionSend, SendAdmission};
            let attempt = ConnectionSend {
                handle,
                value,
                rows: &live,
                sockets: &sockets,
                charge,
                wait,
            };
            let restore = |outcome| {
                attach_sockets(context, value, offsets(), sockets.as_ref());
                outcome
            };
            let id = match attempt.admit(context, task) {
                SendAdmission::Waiting(id) => id,
                SendAdmission::Accepted => {
                    free_owners(Some(&*context), value, owners);
                    return out(0);
                }
                SendAdmission::Closed => return restore(out(1)),
                SendAdmission::Full => return restore(out(2)),
                SendAdmission::Bounds => {
                    let refused = restore(failed);
                    causes::record(&mut *context, Cause::new(BOUNDS, site));
                    return refused;
                }
                #[cfg(feature = "record")]
                SendAdmission::ReplayEnded => return restore(failed),
            };
            let pending = SendRec {
                frame: SendWait {
                    waiters: Waiters::default(),
                    settled: None,
                },
                id,
                withdrawn: false,
                sockets,
            };
            state = if REC {
                tasks::hold_send(&*context, pending)
            } else {
                local.write(pending)
            };
            let unit = tasks::lang_unit_for(task);
            (*unit)
                .operations()
                .sends
                .get_or_insert_with(|| Box::new(map()))
                .insert(id, &raw mut (*state).frame);
            (*unit).ctx.wait_add();
        }
        let unit = tasks::lang_unit_for(task);
        let st = &mut *state;
        // A retry after spinning is the same take-point position.
        let mut spun = false;
        loop {
            let u = &mut *unit;
            if st.frame.settled.is_none() {
                if !std::mem::take(&mut spun) {
                    u.reach();
                }
                pump(u);
            }
            let settled = st.frame.settled.take();
            if settled.is_some() {
                u.ctx.wait_sub();
                let sockets = st.sockets.take();
                if REC {
                    tasks::finish_wait();
                }
                #[cfg(feature = "record")]
                let replaying = u.ctx.parking;
                #[cfg(not(feature = "record"))]
                let replaying = false;
                return match settled {
                    Some(Took::Accepted(_)) => {
                        #[cfg(feature = "record")]
                        if replaying {
                            replay::departed(u, value, client.rows());
                        }
                        free_owners(Some(&*context), value, owners);
                        out(0)
                    }
                    Some(Took::Closed(_)) => {
                        attach_sockets(context, value, offsets(), sockets.as_ref());
                        out(1)
                    }
                    _ => {
                        attach_sockets(context, value, offsets(), sockets.as_ref());
                        failed
                    }
                };
            }
            #[cfg(feature = "record")]
            let replaying = u.ctx.parking;
            #[cfg(not(feature = "record"))]
            let replaying = false;
            if !st.withdrawn && tasks::cancel_pending_for(context, task) {
                // A withdrawal that wins settles Withdrawn; one that loses
                // waits for the acceptance or close on its way.
                st.withdrawn = true;
                if crate::tasks::host_input::withdraw_send(u, client, st.id) {
                    tasks::check_cancel_for(context, site, task);
                }
                continue;
            }
            if !replaying
                && tasks::park_unit_alone(task, REC, || {
                    (*unit)
                        .ctx
                        .port
                        .spin_before_park(Some(client.receiver_port()))
                })
            {
                spun = true;
                continue;
            }
            if REC {
                tasks::park_returning(
                    task,
                    &raw mut st.frame.waiters,
                    #[cfg(feature = "prof")]
                    (crate::prof::Reason::Join, 0),
                );
                return None;
            }
            tasks::park_for(
                task,
                &raw mut st.frame.waiters,
                #[cfg(feature = "prof")]
                (crate::prof::Reason::Join, 0),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Helper units
// ---------------------------------------------------------------------------

pub struct HelperH {
    waiters: Waiters,
    charge: Held,
    state: JoinState,
}

enum JoinState {
    Running(Option<crate::unit::ledger::PortRef>),
    Ended(Box<JoinOutcome>),
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<HelperH>() == 48);

struct JoinTerms {
    layout: Arc<helper::SpawnLayout>,
    resources: Option<Box<HelperResources>>,
}

#[derive(Default)]
pub(crate) struct HelperResources {
    donor: Option<(Arc<crate::steps::Account>, u64)>,
    grant: Option<Arc<crate::steps::Account>>,
    pins: [Option<crate::code::CodePin>; 2],
}

struct JoinOutcome {
    ended: Ended,
    terms: JoinTerms,
    value: Value,
}

impl crate::unit::ledger::JoinResult for JoinOutcome {
    unsafe fn deliver(self: Box<Self>, key: usize) {
        let h = std::ptr::with_exposed_provenance_mut::<HelperH>(key);
        // SAFETY: this end take owns the spawning Unit and its live join.
        unsafe { (*h).state = JoinState::Ended(self) };
    }
}

/// What the helper's thread hands back in the ledger's result value.
struct Ended {
    failed: bool,
    causes: Vec<CrossedCause>,
    /// The result's content.
    result: u64,
    /// The cleaned connections it left behind with clients elsewhere: each
    /// one's key and its retained charge, part of `n`.
    survivors: Vec<(usize, u64)>,
    run_grants: u64,
    /// Live charges for Secret designations and UDP pools paid by this helper.
    /// Its owner pays them from the end take on.
    charges: crate::funding::charge::HandedOver,
    /// MEM-30: the unused part of its step grant, returned to the donor.
    residual: u64,
    /// Its outcome as the owner's end `TAKE` holds it, when it is recorded:
    /// the kind and body, or why it has none.
    #[cfg(feature = "record")]
    tape_end: Option<Result<crate::recording::units::EndTake, &'static str>>,
    /// Replay: the survivors recorded on the owner's helper-end `TAKE`,
    /// partitioned from the helper's reservation at `end_take`.
    #[cfg(feature = "record")]
    replay_survivors: Vec<hirsel_tape_format::Survivor>,
}

/// A tagged task handle names a helper.
pub(crate) fn is_helper(task: *mut tasks::TaskHandle) -> bool {
    task as usize & 1 != 0
}
fn helper_of(task: *mut tasks::TaskHandle) -> *mut HelperH {
    (task as usize & !1) as *mut HelperH
}

#[repr(C)]
pub struct SpawnUnit {
    /// Null when refused: `Capacity { requested, available }`, x still the caller's.
    pub task: *mut tasks::TaskHandle,
    pub requested: u64,
    pub available: u64,
    pub status: u8,
}

/// `task.spawn_unit(tasks, bytes n, take x, f)`.
/// # Safety
/// As `hirsel_core_spawn`; `entry` is the link's static row for X and R.
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_spawn_unit(
    context: *mut Context,
    _tasks: u64,
    n: u64,
    input: *mut u8,
    entry: *const SpawnEntry,
    _site: u64,
) -> SpawnUnit {
    // SAFETY: the spawner owns its context and `input` until the spawn commits.
    unsafe {
        let entry = &*entry;
        let (body, layout) = (entry.bridge, entry.layout);
        let x = &entry.x;
        let refused = |requested, available| SpawnUnit {
            task: ptr::null_mut(),
            requested,
            available,
            status: 0,
        };
        let r_size = layout.result.logical as u64;
        let t = 256u64
            .checked_add(r_size)
            .and_then(|s| s.checked_add(32))
            .and_then(|s| s.checked_add(n));
        let Some(t) = t else {
            return refused(u64::MAX, 0);
        };
        let held = match Held::admit(&*context, t) {
            Ok(b) => b,
            Err(e) => return refused(e.requested, e.available),
        };
        let xl = live_rows(input, x.owners());
        let xs = item_charge(input, &xl);
        if xs > n {
            drop(held);
            return refused(xs, n);
        }
        tasks::before_commit();
        let u = unit();
        // MEM-30: the helper's private grant, debited now that it is admitted.
        let (donor, steps) = crate::steps::grant(&mut *context).unzip();
        // The entry writes each socket as it leaves: detached first.
        let sockets = detach_sockets(context, input, socket_offsets(&xl));
        #[cfg(feature = "record")]
        let replayed = replay::spawn_args(context, n, steps, input, entry, sockets.as_ref());
        #[cfg(feature = "record")]
        let tape = crate::unit::spawn::record(context, n, steps, input, entry, sockets.as_ref());
        #[cfg(not(feature = "record"))]
        let tape = ();
        let data = pack(input, x.bytes, &xl);
        free_owners(None, input, &xl);
        let member = tasks::current_member();
        let spawn_payer = held.payer();
        let terms = JoinTerms {
            layout: helper::SpawnLayout::for_entry(
                &*context,
                entry,
                n,
                crate::unit::files::grants(context),
                &mut u.operations().spawn_layout,
            ),
            resources: donor.zip(steps).map(|donation| {
                Box::new(HelperResources {
                    donor: Some(donation),
                    ..Default::default()
                })
            }),
        };
        let h = Box::into_raw(Box::new(HelperH {
            waiters: Waiters::default(),
            charge: held,
            state: JoinState::Running(None),
        }));
        let k = h.expose_provenance();
        let record = helper::HelperRecord::new(&terms.layout);
        let hctx = u.ctx.child_for_join(k, record.port());
        (*h).state = JoinState::Running(Some(hctx.port.clone()));
        let task = (h as usize | 1) as *mut tasks::TaskHandle;
        #[cfg(feature = "record")]
        if let Some(args) = replayed {
            u.ctx.wait_add();
            replay::spawn(u, k, hctx, terms, args, (input, x.owners()));
            return SpawnUnit {
                task,
                requested: 0,
                available: 0,
                status: 0,
            };
        }
        #[cfg(feature = "record")]
        if let Some(t) = &tape {
            t.record_spawn(k);
        }
        u.ctx.wait_add();
        // PACK-14: a Unit owns its loaded code generation from spawn through end
        // publication. Pin the bridge and the entry's code word if in the slab.
        let unit_pins = [
            crate::code::pin_pc(body as usize),
            if x.bytes >= 8 {
                crate::code::pin_pc(input.cast::<usize>().read_unaligned())
            } else {
                None
            },
        ];
        let job = helper_job(
            spawn_payer.helper_pool(),
            hctx,
            data,
            sockets,
            x.bytes,
            x.owned(),
            terms,
            record,
            body,
            steps,
            member,
            tape,
            unit_pins,
        );
        crate::units::spawn_language_job(job);
        SpawnUnit {
            task,
            requested: 0,
            available: 0,
            status: 0,
        }
    }
}

pub mod helper;
pub(crate) use helper::HelperJob;
use helper::helper_job;

/// Consume an ended helper. A join delivers the result or the cause chain.
/// The spawn's charge is released except what the delivered owners keep.
#[expect(clippy::unreachable, reason = "join runs before end take")]
unsafe fn consume(context: *mut Context, h: *mut HelperH, dest: Option<*mut u8>) -> (bool, Causes) {
    // SAFETY: the owner consumes the sole handle once.
    unsafe {
        let u = unit();
        u.ctx.wait_sub();
        let HelperH {
            state,
            charge: mut held,
            ..
        } = *Box::from_raw(h);
        let JoinState::Ended(outcome) = state else {
            unreachable!("join before end take")
        };
        let JoinOutcome {
            ended,
            terms,
            value,
        } = *outcome;
        if let Some((donor, _)) = terms.resources.and_then(|r| r.donor) {
            crate::steps::settle(donor, ended.residual);
        }
        let mut chain = Causes::default();
        if !ended.failed {
            let v = &value;
            if let Some(dest) = dest
                && !dest.is_null()
            {
                let s = live_charge(v.item().as_ptr(), &terms.layout.owners);
                let payer = held.partition(s);
                unpack(
                    context,
                    payer,
                    v.item(),
                    v.item_sockets(),
                    dest,
                    terms.layout.bytes,
                    &terms.layout.owners,
                );
            } else {
                drop_packed_owners(
                    context,
                    u,
                    v.item().as_ptr(),
                    &terms.layout.owners,
                    v.item_sockets(),
                );
            }
        } else if dest.is_some() {
            for cause in ended.causes {
                let cell = Cell::prepaid(held.partition(charge::CAUSE_CELL));
                cause.unpack_into(&*context, &mut held, cell.as_ptr());
                chain.append(cell);
            }
        }
        u.ctx.drop_value(value);
        drop(held);
        (ended.failed, chain)
    }
}

/// `join` on a helper's handle; `REC` and `resumed` as `wait_end`'s.
#[inline(always)]
pub(crate) unsafe fn join<const REC: bool>(
    context: *mut Context,
    task: *mut tasks::TaskHandle,
    result: *mut u8,
    site: u64,
    resumed: bool,
) -> Option<tasks::Join> {
    let h = helper_of(task);
    // SAFETY: as `hirsel_core_join`.
    unsafe {
        if !wait_end::<REC>(context, h, site, false, resumed)? {
            return Some(tasks::Join {
                kind: 0,
                causes: ptr::null_mut(),
                status: 1,
            });
        }
        let (failed, chain) = consume(context, h, Some(result));
        let cancelled = chain.iter().next().is_some_and(|c| c.kind() == CANCELLED);
        Some(tasks::Join {
            kind: if cancelled { 2 } else { u8::from(failed) },
            causes: chain.into_raw(),
            status: 0,
        })
    }
}

/// `task.try_join` on a helper's handle: take what has reached the unit, then
/// join an ended helper as `join` does, or record a JOIN poll and keep the handle.
/// # Safety
/// As `hirsel_core_try_join`.
pub(crate) unsafe fn try_join(
    context: *mut Context,
    task: *mut tasks::TaskHandle,
    result: *mut u8,
) -> tasks::TryJoin {
    let h = helper_of(task);
    // SAFETY: as `hirsel_core_try_join`; the owner pins the handle.
    unsafe {
        let u = unit();
        if matches!((*h).state, JoinState::Running(_)) {
            u.reach();
            pump(u);
        }
        if !matches!((*h).state, JoinState::Ended(_)) {
            return tasks::TryJoin::running(0);
        }
        let (failed, chain) = consume(context, h, Some(result));
        let cancelled = chain.iter().next().is_some_and(|c| c.kind() == CANCELLED);
        tasks::TryJoin {
            kind: if cancelled { 2 } else { u8::from(failed) },
            causes: chain.into_raw(),
        }
    }
}

#[doc(hidden)]
#[path = "units_lang_cause.rs"]
pub mod cause;
use cause::CrossedCause;
#[path = "units_lang_bench.rs"]
pub mod bench;

#[cfg(any(feature = "unit-check", feature = "testing"))]
#[path = "units_lang_hold.rs"]
pub mod hold;
