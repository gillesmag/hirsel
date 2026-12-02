//! The unit runtime's ledger: limit records, charges, values, the lock-free
//! arrival port, owned helpers, shared nodes and boards. Connections are in
//! `units_conn.rs`.
//!
//! Byte accounting has one authority, the limit table (`limit.rs`). A unit
//! of the language keeps no books here: the program's limits admit its
//! connections and helpers (`units_lang.rs`). A model unit (the ledger law,
//! the pool checker, the ABI and its bench) holds a `Funding` of its own:
//! its root, its bounds (`enter`/`exit`), and for each helper a root and a
//! cell reservation prepaid from the record that admitted the spawn, ended
//! at the owner's end take.
//!
//! Every byte a model unit holds is a `Charge` with exactly one payer
//! `Account`: a limit record, or a connection's room, whose balance is the
//! byte field of the connection word until the clean and the record that
//! admitted the connection after it. A balance changes only at an operation
//! of the unit that holds the charge, or at that unit's take of an arrival (a
//! credit). Shared state between units is limited to the arrival port, a
//! connection's word and lock, a shared node's count and a board's lock; all
//! of their atomics and locks go through `units_sync.rs`. The model
//! harnesses run their units one at a time, so a helper's charges, which
//! are records in its owner's table, are never touched by two threads at once.

/// Name an arrival for a harness (test builds only; the names are never built otherwise).
#[cfg(feature = "unit-check")]
macro_rules! named {
    ($to:expr, $a:expr, $src:expr, $id:expr) => {
        crate::unit::ledger::name_it(&$to, $a, || $src, || $id)
    };
}
#[cfg(not(feature = "unit-check"))]
macro_rules! named {
    ($to:expr, $a:expr, $src:expr, $id:expr) => {
        $a
    };
}

pub mod conn;
#[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
mod hold;
#[cfg(feature = "unit-check")]
pub mod model;
mod operations;
mod root;
mod value;

use crate::funding::{Funding, Payer};
use crate::unit::atomics::AtomicPtr;
use crate::unit::atomics::AtomicU64;
pub mod charge;
mod reached;
mod registrations;
use conn::{ConnCore, Taken};
use std::{
    cell::UnsafeCell,
    collections::VecDeque,
    ptr::{self, NonNull},
    sync::{Arc, atomic::Ordering},
};

/// A refused admission: the bytes asked for and what the record had left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cap {
    pub req: u64,
    pub avail: u64,
}

/// Who pays for a charge: a limit record, or a connection's room. One
/// tagged word; a room is tagged in its low bit (`ConnCore` is word-aligned).
/// A zero-byte charge pins nothing, so its account is never read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Account(NonNull<u8>);
// SAFETY: an account is read only by the unit that holds its charge (a
// room's survivors by the connection's owner); the model harnesses run
// their units one at a time.
unsafe impl Send for Account {}

enum Payee<'a> {
    Limit(Payer),
    Room(&'a ConnCore),
}

impl Account {
    fn limit(p: Payer) -> Self {
        Self(NonNull::new(p.record_pointer().cast()).unwrap())
    }

    fn room(c: &ConnCore) -> Self {
        Self(NonNull::from(c).cast::<u8>().map_addr(|a| a | 1))
    }

    /// The caller holds a nonzero charge on this account, which pins it: a
    /// limit record by its outstanding bytes, a room by its connection,
    /// which the owner keeps.
    fn payee<'a>(self) -> Payee<'a> {
        let p = self.0.as_ptr();
        if p.addr() & 1 != 0 {
            // SAFETY: by the contract.
            Payee::Room(unsafe { &*p.map_addr(|a| a & !1).cast::<ConnCore>() })
        } else {
            Payee::Limit(unsafe { Payer::from_current(p.cast()) })
        }
    }
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Account({:p})", self.0)
    }
}

/// Give `n` bytes back to `to`. The only refund of a model unit's charges
/// and credits; a zero refund touches nothing.
fn repay(to: Account, n: u64) {
    if n == 0 {
        return;
    }
    match to.payee() {
        Payee::Limit(p) => p.unit_refund(n),
        Payee::Room(c) => c.room_repay(n),
    }
}

/// One payer for `size` bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Charge {
    pub(crate) size: u64,
    pub(crate) payer: Account,
}

/// A pending credit: `amount` bytes back to `to`, at the take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Credit {
    pub(crate) amount: u64,
    pub(crate) to: Account,
}

/// What a resource's finalizer does when the resource is dropped.
#[derive(Clone, Default, Debug)]
pub struct Fin {
    pub fails: bool,
    pub fail_msg: u64,
    pub spawn_shared: u64,
    /// The node it makes is handed out (to `UnitCtx::fin_made`), not dropped.
    pub share_out: bool,
    pub keep_survivor: u64,
    pub run_lifetime: u64,
}

struct Res {
    cell: usize,
    grant: Option<usize>,
    grant_size: u64,
    fin: Option<Fin>,
}

/// Plain blocks carry their charge with the value. Combining values or
/// adding a second charge spills the list in its original order.
#[derive(Default)]
enum Charges {
    #[default]
    Empty,
    One(Charge),
    Many(Vec<Charge>),
}

impl Charges {
    fn push(&mut self, charge: Charge) {
        match self {
            Self::Empty => *self = Self::One(charge),
            Self::One(first) => *self = Self::Many(vec![*first, charge]),
            Self::Many(charges) => charges.push(charge),
        }
    }

    fn extend(&mut self, charges: impl IntoIterator<Item = Charge>) {
        for charge in charges {
            self.push(charge);
        }
    }
}

impl std::ops::Deref for Charges {
    type Target = [Charge];

    fn deref(&self) -> &[Charge] {
        match self {
            Self::Empty => &[],
            Self::One(charge) => std::slice::from_ref(charge),
            Self::Many(charges) => charges,
        }
    }
}

impl std::ops::DerefMut for Charges {
    fn deref_mut(&mut self) -> &mut [Charge] {
        match self {
            Self::Empty => &mut [],
            Self::One(charge) => std::slice::from_mut(charge),
            Self::Many(charges) => charges,
        }
    }
}

#[derive(Default)]
struct ValueExtra {
    charges: Charges,
    shared: Vec<Shared>,
    res: Option<Res>,
    /// A helper's packed result, including its sequence contents.
    /// Empty for values the ledger makes itself.
    item: Vec<u8>,
    sockets: Option<crate::unit::sockets::CrossingSockets>,
}

/// An owned value with exclusive charges and optional resource or share data.
pub struct Value {
    data: ValueData,
    #[cfg(feature = "unit-check")]
    pub tag: u64,
}

type CrossRoom = Box<[std::mem::MaybeUninit<u64>]>;

struct SocketItem {
    room: CrossRoom,
    sockets: crate::unit::sockets::CrossingSockets,
}

enum ValueData {
    Empty,
    One(Charge),
    Many(Vec<Charge>),
    Extra(Box<ValueExtra>),
    // Flat bytes live in the reserved arrival slot. The room allocation is
    // empty or begins with its logical charge followed by native owner bytes.
    Scalar(std::mem::MaybeUninit<u64>),
    Cross(CrossRoom),
    CrossSockets(Box<SocketItem>),
}

// ---------------------------------------------------------------------------
// The arrival port
// ---------------------------------------------------------------------------

/// The unit is parked or about to park: the publisher that replaces this wakes it.
const WAITING: *mut Arrival = std::ptr::without_provenance_mut(1);
/// The unit ended and its owner took the end: re-publish to `fwd`.
const FORWARD: *mut Arrival = std::ptr::without_provenance_mut(2);
/// The run root ended: drop the arrival.
const DEAD: *mut Arrival = std::ptr::without_provenance_mut(3);

fn marker(p: *mut Arrival) -> bool {
    (p as usize) <= 3
}

/// A unit's inbox: an intrusive stack of arrivals pushed with one
/// compare-exchange each and taken whole with one swap.
mod port_owner;
pub use port_owner::{PooledPort, PortAllocation, PortHeader, PortOwner, PortRecord, PortRef};

pub struct Port {
    pins: std::sync::atomic::AtomicUsize,
    head: AtomicPtr<Arrival>,
    fwd: AtomicPtr<Port>,
    /// The pool unit to wake when a publish replaces `WAITING`.
    wake: SchedulerWake,
    /// The most recent publishing Unit, used only to bound a receiver's spin.
    last_waker: AtomicU64,
    /// A model harness reads names on what reaches this port (test builds).
    #[cfg(feature = "unit-check")]
    naming: std::sync::atomic::AtomicBool,
}

static DROP_INBOX: std::sync::OnceLock<fn(&mut Port)> = std::sync::OnceLock::new();

use crate::readiness::SchedulerWake;

// SAFETY: the port's fields are atomics; the arrivals it owns are Send.
unsafe impl Send for Port {}
unsafe impl Sync for Port {}

impl Port {
    /// A helper owns its parent's pin from spawn. Only publishing FORWARD
    /// lets foreign senders follow it; before that they use the helper's inbox.
    fn set_parent(&self, parent: PortRef) {
        let raw = parent.into_raw().cast_mut();
        if self
            .fwd
            .compare_exchange(ptr::null_mut(), raw, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            // SAFETY: installation failed, so ownership never left this call.
            drop(unsafe { PortRef::from_raw(raw) });
            panic!("helper port already has a parent");
        }
    }

    /// The caller owns the helper context through this clone. The end
    /// publication can then release that context before publish returns.
    fn parent_pin(&self) -> PortRef {
        let raw = self.fwd.load(Ordering::Acquire);
        assert!(!raw.is_null(), "helper parent");
        // SAFETY: the helper holds the installed pin until its end take or
        // abandonment. Leave that pin in the port and copy a publisher's pin.
        let parent = std::mem::ManuallyDrop::new(unsafe { PortRef::from_raw(raw) });
        PortRef::clone(&parent)
    }

    fn release_parent(&self) {
        let raw = self.fwd.swap(ptr::null_mut(), Ordering::AcqRel);
        if !raw.is_null() {
            // SAFETY: this swap takes the pin installed by set_parent.
            drop(unsafe { PortRef::from_raw(raw) });
        }
    }

    pub fn request_cancel(&self) {
        self.publish(ArrivalRef::boxed(Body::Cancel));
    }

    /// # Safety
    /// The caller transfers the final release of this live shared node to its owning unit.
    pub unsafe fn release_shared(&self, address: usize) {
        self.publish(ArrivalRef::boxed(Body::SharedRelease(address)));
    }

    pub fn new() -> PortRef {
        Self::install_inbox_drop();
        PortOwner::dormant(()).into_port()
    }

    pub(crate) fn with_scheduler(wake: SchedulerWake) -> PortRef {
        PortOwner::allocate((), wake).into_port()
    }

    fn header(wake: SchedulerWake) -> Port {
        Port {
            pins: std::sync::atomic::AtomicUsize::new(1),
            head: AtomicPtr::new(ptr::null_mut()),
            fwd: AtomicPtr::new(ptr::null_mut()),
            wake,
            last_waker: AtomicU64::new(crate::unit::UnitKey::NONE.0),
            #[cfg(feature = "unit-check")]
            naming: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Name what is published here from now on (model harnesses).
    #[cfg(feature = "unit-check")]
    pub(crate) fn name_arrivals(&self) {
        self.naming.store(true, Ordering::Relaxed);
    }

    pub(crate) fn install_inbox_drop() {
        DROP_INBOX.get_or_init(|| Self::drop_inbox);
    }

    pub(crate) fn wake(&self) -> &SchedulerWake {
        &self.wake
    }

    pub(crate) fn scheduler(&self) -> &SchedulerWake {
        debug_assert!(self.wake.bound().is_some());
        &self.wake
    }

    /// Whether anything is published and not yet drained.
    pub fn pending(&self) -> bool {
        !marker(self.head.load(Ordering::Acquire))
    }

    pub(crate) fn set_wake(&self, unit: crate::unit::UnitKey) {
        self.wake.bind_direct(unit);
    }

    /// The pool Unit a publish wakes. A pooled record's port carries its own key.
    pub fn key(&self) -> crate::unit::UnitKey {
        self.wake.unit_key()
    }

    /// Before the directory publishes a pooled record: its key and its view.
    pub fn publish_unit(
        &self,
        unit: crate::unit::UnitKey,
        run: std::sync::Arc<crate::readiness::quiescence::RunView>,
    ) {
        self.wake.publish_key(unit);
        self.wake.publish_run(run);
    }

    pub fn run_view(&self) -> Option<&crate::readiness::quiescence::RunView> {
        self.wake.run_view()
    }

    pub fn run(&self) -> Option<std::sync::Arc<crate::readiness::quiescence::RunView>> {
        self.wake.run()
    }

    pub fn spin_before_park(&self, settling_on: Option<&Self>) -> bool {
        let peer = match settling_on {
            Some(port) => port.key(),
            None => crate::unit::UnitKey(self.last_waker.load(Ordering::Acquire)),
        };
        // A language wait normally leaves the port armed. Disarm only when
        // about to spin so a publication caught here needs no scheduler wake.
        let mut armed = None;
        let ready = crate::unit::spin_peer(peer, &mut || {
            armed.get_or_insert_with(|| self.disarm());
            self.pending()
        });
        if !ready && armed == Some(true) {
            // A publish that skipped the wake won the race with rearming.
            return !self.arm();
        }
        ready
    }

    /// Push one arrival. Wakes the unit only if it was parked on the port.
    /// Whether a publish here reaches `to`: the same port, or a closed port
    /// that forwards there. A helper's port forwards to its owner from the
    /// owner's end take on.
    pub fn leads_to(&self, to: &Port) -> bool {
        let mut p = self;
        loop {
            if ptr::eq(p, to) {
                return true;
            }
            if p.head.load(Ordering::Acquire) != FORWARD {
                return false;
            }
            // SAFETY: `fwd` is stored before FORWARD and never changes after.
            p = unsafe { &*p.fwd.load(Ordering::Acquire) };
        }
    }

    pub(crate) fn publish(&self, a: ArrivalRef) {
        self.publish_arrival(a, false);
    }

    #[inline(always)]
    fn publish_arrival(&self, a: ArrivalRef, owner_takes: bool) {
        let a = a.into_raw();
        // A parked publisher can see the same head address after a pop and
        // reuse. Links follow the live node at that address.
        a.expose_provenance();
        // An empty port is the common ready handoff. Try the publish
        // directly so a sender does not first ask for a shared copy.
        let mut h = ptr::null_mut();
        loop {
            if h == FORWARD {
                // SAFETY: `fwd` is stored before FORWARD and never changes after.
                let f = unsafe { &*self.fwd.load(Ordering::Acquire) };
                // SAFETY: publish still owns the node.
                let a = unsafe { ArrivalRef::from_raw(a) };
                if a.body.forwarded() {
                    f.publish(a);
                }
                return;
            }
            if h == DEAD {
                // SAFETY: as above.
                drop(unsafe { ArrivalRef::from_raw(a) });
                return;
            }
            // SAFETY: `a` is not yet visible to any other thread.
            unsafe {
                (*a).next = if h == WAITING {
                    ptr::null_mut()
                } else {
                    ptr::with_exposed_provenance_mut(h.addr())
                };
            }
            match self
                .head
                .compare_exchange(h, a, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    if h == WAITING {
                        let sender = crate::unit::current_key();
                        if sender != crate::unit::UnitKey::NONE
                            && sender.0 != self.last_waker.load(Ordering::Relaxed)
                        {
                            self.last_waker.store(sender.0, Ordering::Release);
                        }
                        if let Some(wake) = self.wake.bound() {
                            let takes_here = owner_takes
                                && sender != crate::unit::UnitKey::NONE
                                && sender == wake.unit_key();
                            wake.publish_port_ready(takes_here);
                        }
                    }
                    return;
                }
                Err(x) => h = x,
            }
        }
    }

    /// Take and rearm in one exchange when the only published arrival is an
    /// item for this inbox. A racing publication takes the normal drain path.
    fn take_single_item(&self, c: *const ConnCore) -> Option<ArrivalRef> {
        let head = self.head.load(Ordering::Acquire);
        if marker(head) {
            return None;
        }
        // SAFETY: only this port's owner removes published nodes. A
        // publisher can prepend a node but cannot change the visible head.
        if unsafe {
            !(*head).next.is_null() || !matches!((*head).body, Body::Item(conn, _) if conn == c)
        } {
            return None;
        }
        self.head
            .compare_exchange(head, WAITING, Ordering::AcqRel, Ordering::Acquire)
            .ok()?;
        // SAFETY: the successful exchange detached this one node.
        Some(unsafe { ArrivalRef::from_raw(head) })
    }

    /// Take every published arrival, oldest first: one swap, and the stack
    /// is reversed in place.
    fn drain(&self) -> Chain {
        let h = self.head.load(Ordering::Acquire);
        if h.is_null() || marker(h) {
            return Chain(ptr::null_mut());
        }
        let mut p = self.head.swap(ptr::null_mut(), Ordering::Acquire);
        // SAFETY: the head belongs to this taker after the swap.
        if unsafe { (*p).next.is_null() } {
            return Chain(p);
        }
        let mut prev = ptr::null_mut();
        while !p.is_null() {
            // SAFETY: the taker owns every detached node after the swap.
            unsafe {
                let next = (*p).next;
                (*p).next = prev;
                prev = p;
                p = next;
            }
        }
        Chain(prev)
    }

    /// Install a marker, returning what was published before it.
    fn close_with(&self, m: *mut Arrival, into: &mut VecDeque<ArrivalRef>) {
        let mut p = self.head.swap(m, Ordering::AcqRel);
        if marker(p) {
            return;
        }
        let mut list = Vec::new();
        while !p.is_null() {
            // SAFETY: as in `drain`.
            let a = unsafe { ArrivalRef::from_raw(p) };
            p = a.next;
            list.push(a);
        }
        into.extend(list.into_iter().rev());
    }

    /// Arm the port before parking. False if something is already published.
    pub fn arm(&self) -> bool {
        self.head
            .compare_exchange(
                ptr::null_mut(),
                WAITING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
            || self.head.load(Ordering::Acquire) == WAITING
    }

    /// Disarm after a wake or a timeout; true if nothing was published.
    pub(crate) fn disarm(&self) -> bool {
        self.head
            .compare_exchange(
                WAITING,
                ptr::null_mut(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    fn drop_inbox(&mut self) {
        let mut rest = VecDeque::new();
        self.close_with(DEAD, &mut rest);
        self.release_parent();
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // A scheduler without a language Unit only uses this port for readiness.
        // Unit construction installs cleanup before the port can own arrivals.
        if let Some(drop_inbox) = DROP_INBOX.get() {
            drop_inbox(self);
        }
    }
}

/// One arrival. The payload is written once by the publisher and read in
/// place by the taker.
pub(crate) struct Arrival {
    next: *mut Arrival,
    body: Body,
    #[cfg(feature = "unit-check")]
    pub(crate) names: Option<Box<Names>>,
}

#[cfg(all(not(feature = "unit-check"), target_arch = "x86_64"))]
const _: () = assert!(std::mem::size_of::<Arrival>() == 48);

// SAFETY: an arrival is owned by exactly one port or one unit at a time.
unsafe impl Send for Arrival {}

#[cfg(feature = "unit-check")]
pub struct Names {
    pub(crate) src: String,
    pub ident: String,
    /// What the arrival carried, written at its take (for the checker's
    /// determinism law: an arrival's content is part of its taker's input).
    pub content: String,
}

pub(crate) enum Settle {
    Accepted(Vec<Credit>),
    Closed(Value),
    Withdrawn(Value),
}

pub enum Body {
    /// A shared node's or board's last release.
    Credits(Vec<Credit>),
    /// A connection's retirement: its retained header and unused room, and
    /// the retired connection, whose admitting record they go back to.
    LastRelease(u64, Arc<conn::ConnCore>),
    /// A helper's end, carrying the whole helper.
    HelperEnd(HelperEnd),
    /// The settlement of a waiting send, to its sender.
    Settlement(u32, Settle),
    Item(*const ConnCore, Value),
    Close(Arc<ConnCore>),
    /// Made by the owner itself, after the items accepted before the seal.
    SealAnswer(*const ConnCore),
    /// The owner asks a helper's root to cancel (units_lang).
    Cancel,
    /// A `Shared` node's last release away from home, which cleans it (CONC-15).
    SharedRelease(usize),
}

impl Body {
    /// Forwarded from an ended helper to its owner: credits and notices only.
    fn forwarded(&self) -> bool {
        matches!(
            self,
            Body::Credits(_) | Body::LastRelease(..) | Body::SharedRelease(_)
        )
    }
}

struct FinishedHelper {
    context: UnitCtx,
    result: HelperResult,
}

pub(crate) struct HelperEnd(NonNull<FinishedHelper>);
// SAFETY: the helper's context moves to its owner with the arrival.
unsafe impl Send for HelperEnd {}
impl Drop for HelperEnd {
    fn drop(&mut self) {
        // SAFETY: made by Box::into_raw in `end_helper`; taken at most once
        // (the end take forgets it).
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

/// Arrivals taken from a port, oldest first, owned by the taker.
struct Chain(*mut Arrival);

impl Iterator for Chain {
    type Item = ArrivalRef;
    fn next(&mut self) -> Option<ArrivalRef> {
        if self.0.is_null() {
            return None;
        }
        // SAFETY: the chain owns each node (see `Port::drain`).
        let a = unsafe { ArrivalRef::from_raw(self.0) };
        self.0 = a.next;
        Some(a)
    }
}

impl Drop for Chain {
    fn drop(&mut self) {
        for a in self.by_ref() {
            drop(a);
        }
    }
}

/// Owns an arrival until it is published or dropped. Items occupy slots
/// pinned by the receiving unit until it cleans the connection.
pub(crate) struct ArrivalRef(NonNull<Arrival>);

// SAFETY: the handle owns the node and transfers exclusive access with it.
unsafe impl Send for ArrivalRef {}

impl ArrivalRef {
    /// The caller owns this initialized node and its backing outlives the handle.
    unsafe fn from_raw(p: *mut Arrival) -> Self {
        Self(NonNull::new(p).unwrap())
    }

    fn into_raw(self) -> *mut Arrival {
        std::mem::ManuallyDrop::new(self).0.as_ptr()
    }

    pub(crate) fn boxed(body: Body) -> Self {
        assert!(!matches!(body, Body::Item(..)));
        Self(NonNull::from(Box::leak(Box::new(Arrival::new(body)))))
    }

    /// The caller reserved this slot and keeps its connection live through publish.
    unsafe fn item(node: *mut Arrival, c: &ConnCore, value: Value) -> Self {
        // SAFETY: the reservation grants exclusive access to the uninitialized slot.
        unsafe {
            node.write(Arrival::new(Body::Item(c, value)));
            Self::from_raw(node)
        }
    }

    /// Move an item out of its slot. The receiver still owns the reservation.
    fn into_item(self) -> Result<(*const ConnCore, Taken, TakeInfo), Self> {
        let node = self.0.as_ptr();
        // SAFETY: this handle owns the initialized node. Only the Value
        // and test name move out. The connection still owns the storage.
        unsafe {
            #[cfg(feature = "unit-check")]
            crate::unit::checked_lock::read_arrival(node);
            let Body::Item(c, value) = &(*node).body else {
                return Err(self);
            };
            let c = *c;
            let slot = (*c).arrival_index(node);
            let (info, value) = (Self::take_info(node), ptr::read(value));
            let _ = self.into_raw();
            Ok((c, Taken::new(slot, value), info))
        }
    }

    /// Move the detached notice out and free the allocation that carried it.
    fn into_notice(self) -> (TakeInfo, Body) {
        let node = self.into_raw();
        // SAFETY: the handle owns this boxed, non-item node.
        unsafe {
            let arrival = (Self::take_info(node), ptr::addr_of!((*node).body).read());
            drop(Box::from_raw(node.cast::<std::mem::MaybeUninit<Arrival>>()));
            arrival
        }
    }

    /// The caller owns this initialized arrival and takes its name once.
    unsafe fn take_info(_node: *mut Arrival) -> TakeInfo {
        TakeInfo {
            #[cfg(feature = "unit-check")]
            // SAFETY: the caller still owns the live body the name describes.
            names: unsafe {
                ptr::addr_of!((*_node).names).read().map(|mut names| {
                    names.content = (*_node).body.content();
                    names
                })
            },
            #[cfg(feature = "record")]
            connection: None,
        }
    }
}

impl std::ops::Deref for ArrivalRef {
    type Target = Arrival;

    fn deref(&self) -> &Arrival {
        // SAFETY: the handle owns the node.
        unsafe { self.0.as_ref() }
    }
}

impl std::ops::DerefMut for ArrivalRef {
    fn deref_mut(&mut self) -> &mut Arrival {
        // SAFETY: the handle owns the node.
        unsafe { self.0.as_mut() }
    }
}

impl Drop for ArrivalRef {
    fn drop(&mut self) {
        let node = self.0.as_ptr();
        if matches!(self.body, Body::Item(..)) {
            // SAFETY: the handle owns the node. The slot is still reserved
            // and the backing is pinned by the receiver or publisher.
            unsafe { node.drop_in_place() };
        } else {
            // SAFETY: all other arrivals are allocated by `boxed`.
            drop(unsafe { Box::from_raw(node) });
        }
    }
}

impl Arrival {
    fn new(body: Body) -> Self {
        Self {
            next: ptr::null_mut(),
            body,
            #[cfg(feature = "unit-check")]
            names: None,
        }
    }
}

/// Information carried with a take for recording or the ledger laws.
pub struct TakeInfo {
    #[cfg(feature = "unit-check")]
    names: Option<Box<Names>>,
    /// Keep a notice's connection named until the recorder observes the take.
    #[cfg(feature = "record")]
    connection: Option<Arc<ConnCore>>,
}

#[cfg(feature = "unit-check")]
impl TakeInfo {
    /// The arrival's name and content for the ledger checker.
    pub fn names(&self) -> Option<&Names> {
        self.names.as_deref()
    }
}

#[cfg(feature = "unit-check")]
pub(crate) fn name_it(
    to: &Port,
    mut a: ArrivalRef,
    src: impl FnOnce() -> String,
    ident: impl FnOnce() -> String,
) -> ArrivalRef {
    if to.naming.load(Ordering::Relaxed) {
        a.names = Some(Box::new(Names {
            src: src(),
            ident: ident(),
            content: String::new(),
        }));
    }
    a
}

// ---------------------------------------------------------------------------
// Shared nodes and boards
// ---------------------------------------------------------------------------

struct Node {
    count: AtomicU64,
    charge: Charge,
    payload: UnsafeCell<(Charges, Vec<Shared>)>,
    home: PortRef,
    #[cfg(feature = "unit-check")]
    label: String,
}

/// One counted share of a shared node.
pub struct Shared(NonNull<Node>);
// SAFETY: the node's count is atomic and its payload is touched only by the
// last releaser.
unsafe impl Send for Shared {}

// ---------------------------------------------------------------------------
// Units
// ---------------------------------------------------------------------------

struct Handle {
    /// A model helper's task record and result slot, charged to its owner.
    charges: Option<[Charge; 2]>,
    state: HState,
}
enum HState {
    Running,
    Ended(Option<Value>),
    Consumed,
}

/// A language result transported by the end arrival. Only the spawning
/// Unit's end take installs it in the join slot that it owns.
pub trait JoinResult: Send {
    /// # Safety
    /// The owner pins the join designated by this result until delivery.
    unsafe fn deliver(self: Box<Self>, join: usize);
}

enum HelperResult {
    Ledger(Option<Value>),
    Join(Box<dyn JoinResult>),
}

/// A named balance a snapshot reports (test builds).
#[cfg(feature = "unit-check")]
enum Book {
    Root(Payer),
    Bound(Payer),
    Scope(Payer),
    Room(Arc<ConnCore>),
}

/// What a take did.
#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    Credits,
    LastRelease,
    HelperEnd,
    Accepted(u32),
    Closed(u32),
    Withdrawn(u32),
    Item,
    Close,
    SealAnswer,
    Cancel,
    SharedRelease,
}

/// The arrival kind, affected identity, and optional checker name.
pub type LedgerTake = (Took, usize, TakeInfo);

/// A ledger's rarely live state: arrivals reached but not yet taken,
/// surviving storage, a wait count above one, the socket registry a taken
/// item opened and its language operations.
/// The ledger keeps none of it inline.
#[derive(Default)]
pub(crate) struct Rare {
    reached: reached::Queue,
    retained: Option<Box<UnitRetention>>,
    waits: usize,
    /// Set once a taken item opens the unit's registry with an active
    /// poller; the scheduler adopts it after the pump.
    pub(crate) sockets: *mut hirsel_core_net::Sockets,
    pub(crate) operations: Option<Box<crate::units_lang::UnitOperations>>,
}

/// Storage surviving a connection cleanup or a resource finalizer.
#[derive(Default)]
struct UnitRetention {
    funding: Option<Funding>,
    other_connections: std::collections::HashMap<usize, Arc<ConnCore>>,
    settled: Vec<(u32, Value)>,
    helpers: Vec<Option<Handle>>,
    rooms: Vec<Arc<ConnCore>>,
    run_lifetime: Vec<Charge>,
    fin_made: Vec<Option<Shared>>,
}

/// One unit's runtime state, touched only by the thread running the unit.
pub struct UnitCtx {
    pub(crate) owns_registration: bool,
    pub port: PortRef,
    #[cfg(feature = "unit-check")]
    books: Vec<(String, Book)>,
    /// Pins connection slots until all their arrivals have been taken or dropped.
    first_connection: Option<Arc<ConnCore>>,
    /// Test hook: arrivals published to the unit wait here until the harness
    /// names the source whose oldest one reaches the unit next.
    #[cfg(any(feature = "unit-check", feature = "testing", feature = "record"))]
    held: Option<VecDeque<ArrivalRef>>,
    /// A replaying unit parks what is published to it: it takes only what
    /// its own `TAKE`s deliver (units_conn_replay.rs).
    #[cfg(feature = "record")]
    pub parking: bool,
    /// A parked release was the owner's own: its take point follows.
    #[cfg(feature = "record")]
    pub released_own: bool,
    join: usize,
    /// Until the end take, this context alone can retire its port's parent pin.
    helper: bool,
    #[cfg(feature = "unit-check")]
    cell_res: Option<Funding>,
    /// The ledger model reserves its own primary cell. Language tasks use Context.
    #[cfg(feature = "unit-check")]
    cell: Option<Charge>,
    rare: Option<Box<Rare>>,
    #[cfg(feature = "unit-check")]
    next_conn: u32,
    #[cfg(feature = "unit-check")]
    next_spawn: u32,
    #[cfg(feature = "unit-check")]
    next_shared: u32,
    #[cfg(feature = "unit-check")]
    next_board: u32,
    next_send: u32,
    /// Zero, one or more waits: more keeps the count in `rare`.
    wait_form: u8,
    #[cfg(feature = "unit-check")]
    next_bound: u32,
    #[cfg(feature = "unit-check")]
    pub label: String,
}

// SAFETY: a context is used by one thread at a time; it moves between threads
// only whole (a helper's end).
unsafe impl Send for UnitCtx {}
