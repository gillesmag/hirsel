//! Connections between units: an inbox owned by one unit, client handles
//! held by any, and a bounded room that pays for the items in flight.
//!
//! The connection word packs the room's byte balance, the slots in use and two
//! flags. A send accepted at issue is one update of the word, one publish to
//! the owner's port, and a wake only if the owner is parked; a ready receiver
//! takes the item with no lock and frees its slot and bytes with one
//! subtraction. Up to 22 slots, the word records exactly which ones are in
//! use. Larger connections keep the count in the word and use a free list.
//! The connection lock is taken only on the slow paths: a send that has to
//! wait, the service of waiting sends, a withdrawal, the seal, the last client
//! and the cleaning's end.
use super::{
    Account, Arrival, ArrivalRef, Body, Cap, Credit, CrossRoom, LedgerTake, Settle, UnitCtx, Value,
    repay,
};
use crate::funding::Payer;
use crate::unit::Mutex;
use crate::unit::atomics::AtomicU64;
pub(crate) use hirsel_core_layout::charge::{
    CONNECTION_MAX_CAPACITY as MAX_CAP, CONNECTION_MAX_ROOM as MAX_ROOM,
};
use std::{
    cell::{Cell, UnsafeCell},
    collections::VecDeque,
    mem::MaybeUninit,
    sync::{Arc, atomic::Ordering},
};

use crate::unit::room::{BITMAP_CAP, Room, SEALED, WAITERS};

struct Waiter {
    id: u32,
    sender: super::PortRef,
    item: Outgoing,
    bytes: u64,
    hold: Option<reserve::Hold>,
    #[cfg(feature = "unit-check")]
    label: String,
}

enum Outgoing {
    Ledger(Value),
    Cross(crate::unit::packing::CrossSend),
}

impl Outgoing {
    fn rejected(self) -> Value {
        match self {
            Self::Ledger(v) => v,
            Self::Cross(_) => Value::plain(Default::default()),
        }
    }
}

struct Slow {
    waiters: Option<Box<VecDeque<Waiter>>>,
    clients: u64,
}

/// The owner's side, touched only by the owner.
pub struct Side {
    pub taken: TakenQueue,
    #[cfg(feature = "record")]
    guest_files: crate::unit::files::HostFiles,
    /// Reached reservations that have not yet been released; bounded by capacity.
    reservations: u32,
    #[cfg(feature = "unit-check")]
    pub(crate) intaken: u64,
    pub closed: bool,
    pub seal_taken: bool,
    sealed: bool,
}

impl Side {
    // Before sealing this counts reached reservations. At the seal the
    // owner replaces it with the number of accepted items still to arrive.
    pub(super) fn intake(&mut self) -> bool {
        if self.sealed {
            self.reservations -= 1;
            self.reservations == 0
        } else {
            self.reservations += 1;
            false
        }
    }

    fn release(&mut self) {
        if !self.sealed {
            self.reservations -= 1;
        }
    }
}

type ArrivalSlot = UnsafeCell<MaybeUninit<Arrival>>;

#[repr(C)]
struct Hot {
    word: AtomicU64,
    first: ArrivalSlot,
}

#[cfg(all(not(feature = "unit-check"), target_arch = "x86_64"))]
const _: () = assert!(std::mem::size_of::<Hot>() == 56);

struct FreeArrivals {
    returned: Vec<u32>,
    next: u32,
}

#[path = "reserve.rs"]
mod reserve;
pub use reserve::{Reservation, RoomWake};
#[path = "taken.rs"]
mod taken;
pub use taken::{Taken, TakenQueue};

/// Storage used by multi-slot channels and non-scalar crossings. A one-slot
/// channel whose flat value fits in a word holds both value and arrival inline.
struct ExtraSlots {
    stride: usize,
    header: u64,
    admitting: Option<Payer>,
    #[cfg(not(feature = "record"))]
    guest_files: Cell<crate::unit::files::HostFiles>,
    spares: Box<[ArrivalSlot]>,
    flat: Box<[UnsafeCell<MaybeUninit<u8>>]>,
    spare: UnsafeCell<CrossRoom>,
    rows: Box<[[u64; 4]]>,
    guarded: bool,
    seqs: Box<[[u64; 4]]>,
    socket_offsets: Box<[u64]>,
    free: Option<Mutex<FreeArrivals>>,
}

pub struct ConnCore {
    guest_payer: Cell<Option<Payer>>,
    receive_waiters: UnsafeCell<crate::tasks::wait_queue::WaitQueue>,
    hot: Hot,
    extra: Option<Box<ExtraSlots>>,
    scalar_stride: u8,
    scalar_element_charge: u8,
    room: Room,
    owner: super::PortRef,
    // Published under the slow lock when cleaning transfers the room's survivors.
    cleaned: std::sync::atomic::AtomicBool,
    slow: Mutex<Slow>,
    side: UnsafeCell<Side>,
    #[cfg(feature = "unit-check")]
    pub(crate) label: String,
}

// SAFETY: slots pass from sender to port to taker. Reuse follows the
// connection word's bitmap, or the free-list lock on larger connections.
// The owner alone touches `side`, `guest_payer` and the guest charge.
unsafe impl Send for ConnCore {}
unsafe impl Sync for ConnCore {}

impl ConnCore {
    /// Bind guest custody before publishing the two endpoints.
    /// # Safety
    /// Only the receiving Unit may initialize these fields.
    pub unsafe fn bind_guest(
        &self,
        files: crate::unit::files::HostFiles,
        mut charge: super::charge::Held,
    ) {
        #[cfg(feature = "record")]
        {
            self.side().guest_files = files;
        }
        #[cfg(not(feature = "record"))]
        if let Some(extra) = &self.extra {
            extra.guest_files.set(files);
        }
        let total = self.header() + self.room.bytes();
        assert_eq!(charge.bytes(), total);
        self.guest_payer.set(Some(charge.partition(total)));
    }

    /// # Safety
    /// The owning Unit is cleaning this inbox and will retain its charge.
    pub unsafe fn take_guest_charge(&self) -> Option<super::charge::Held> {
        let payer = self.guest_payer.take()?;
        // SAFETY: bind_guest transferred exactly header + room to this slot.
        Some(unsafe { super::charge::Held::from_channel(payer, self.header() + self.room.bytes()) })
    }

    /// # Safety
    /// The receiving Unit pins its file binding through the take.
    pub unsafe fn guest_files(&self) -> crate::unit::files::HostFiles {
        #[cfg(feature = "record")]
        return unsafe { (*self.side.get()).guest_files };
        #[cfg(not(feature = "record"))]
        self.extra
            .as_ref()
            .expect("socket crossing layout")
            .guest_files
            .get()
    }

    pub(super) fn has_guest_inbox(&self) -> bool {
        // The owner looks up its active connection under the dispatcher claim.
        self.guest_payer.get().is_some()
    }

    pub fn receive_waiters(&self) -> *mut crate::tasks::wait_queue::WaitQueue {
        self.receive_waiters.get()
    }

    /// The room `b`: an item whose charge exceeds it fails `Bounds`, which
    /// writes no frame, so a replay recomputes it.
    pub fn room(&self) -> u64 {
        self.room.bytes()
    }

    pub fn stride(&self) -> usize {
        self.extra
            .as_ref()
            .map_or(usize::from(self.scalar_stride), |extra| extra.stride)
    }

    fn header(&self) -> u64 {
        self.extra
            .as_ref()
            .map_or(64 + u64::from(self.scalar_element_charge), |extra| {
                extra.header
            })
    }

    fn admitting(&self) -> Option<Payer> {
        self.extra.as_ref()?.admitting
    }

    pub fn rows(&self) -> &[[u64; 4]] {
        self.extra.as_ref().map_or(&[], |extra| &extra.rows)
    }

    pub fn guarded(&self) -> bool {
        self.extra.as_ref().is_some_and(|extra| extra.guarded)
    }

    pub fn seqs(&self) -> &[[u64; 4]] {
        self.extra.as_ref().map_or(&[], |extra| &extra.seqs)
    }

    pub fn socket_offsets(&self) -> &[u64] {
        self.extra
            .as_ref()
            .map_or(&[], |extra| &extra.socket_offsets)
    }

    fn free_list(&self) -> Option<&Mutex<FreeArrivals>> {
        self.extra.as_ref()?.free.as_ref()
    }

    fn arrival_slot(&self, before: u64) -> (u32, *mut Arrival) {
        let i = if let Some(free) = self.free_list() {
            let mut free = free.lock().unwrap();
            free.returned.pop().unwrap_or_else(|| {
                let i = free.next;
                free.next += 1;
                i
            })
        } else {
            Room::first_free_slot(before)
        };
        (i, self.slot_ptr(i))
    }

    fn slot_ptr(&self, i: u32) -> *mut Arrival {
        if i == 0 {
            self.hot.first.get().cast()
        } else {
            self.extra.as_ref().unwrap().spares[i as usize - 1]
                .get()
                .cast()
        }
    }

    fn flat_slot(extra: &ExtraSlots, i: u32) -> *mut u8 {
        extra
            .flat
            .as_ptr()
            .cast_mut()
            .cast::<u8>()
            .wrapping_add(i as usize * extra.stride)
    }

    /// The caller owns this connection's published slot.
    pub(super) unsafe fn arrival_index(&self, node: *mut Arrival) -> u32 {
        if node == self.hot.first.get().cast() {
            0
        } else {
            // SAFETY: all other slot addresses come from this slice.
            unsafe {
                node.cast::<ArrivalSlot>()
                    .offset_from(self.extra.as_ref().unwrap().spares.as_ptr())
                    as u32
                    + 1
            }
        }
    }

    fn release_item(&self, index: u32, bytes: u64) -> u64 {
        // A slot stays reserved through take. Receive or cleaning releases it
        // only after all reads of the node have finished.
        if let Some(free) = self.free_list() {
            free.lock().unwrap().returned.push(index);
        }
        self.room.release(&self.hot.word, index, bytes)
    }
    #[cfg(feature = "unit-check")]
    pub(crate) fn room_used(&self) -> u64 {
        Room::used(&self.hot.word)
    }
    #[cfg(feature = "unit-check")]
    pub(crate) fn room_limit(&self) -> u64 {
        self.room.bytes()
    }
    /// A refund to the room: to its word until the clean, then to the
    /// record that admitted the connection.
    pub(super) fn room_repay(&self, n: u64) {
        if !self.cleaned.load(Ordering::Relaxed) {
            Room::refund(&self.hot.word, n);
        } else {
            self.admitting()
                .expect("a room survivor of a connection the program's limits hold")
                .unit_refund(n);
        }
    }
    // Once cleaned, the seal excludes new admissions and surviving room
    // charges refund their payer directly. The occupancy word is final.
    fn retained_after_clean(&self) -> u64 {
        self.header() + (self.room.bytes() - Room::used(&self.hot.word))
    }

    /// The header a cleaned connection retains, and all it retains.
    #[cfg(feature = "record")]
    pub fn retained(&self) -> (u64, u64) {
        let cleaned = self.cleaned.load(Ordering::Acquire);
        (
            self.header(),
            if cleaned {
                self.retained_after_clean()
            } else {
                0
            },
        )
    }

    /// The last release's take: the retained header and unused room go back
    /// to a model unit's admitting record.
    pub(super) fn retire(&self, retained: u64) {
        if let Some(p) = self.admitting() {
            p.unit_refund(retained);
        }
    }
    /// # Safety
    /// Only the connection's owning unit can read the side. No take or clean may overlap the borrow.
    pub unsafe fn owner_side(&self) -> &Side {
        unsafe { &*self.side.get() }
    }

    #[allow(clippy::mut_from_ref)]
    pub(crate) fn side(&self) -> &mut Side {
        // SAFETY: only the owner calls this, from its own thread, and never
        // holds two of these at once.
        unsafe { &mut *self.side.get() }
    }
}

/// The owner's handle: receive, seal, clean.
pub struct Inbox(pub Arc<ConnCore>);

impl std::ops::Deref for Inbox {
    type Target = ConnCore;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// One owned send capability, with a strong reference to its channel.
pub struct Client(pub Arc<ConnCore>);

unsafe extern "Rust" {
    /// A unit's code opened a connection in an embedded place: the embedding
    /// may keep a clone of `client`. A standalone program neither defines nor
    /// calls it.
    #[link_name = "hirsel_rt_unit_conn_opened"]
    pub safe fn opened(client: &Client);
}

impl ConnCore {
    pub fn receiver_port(&self) -> &super::Port {
        &self.owner
    }
}

impl Client {
    /// # Safety
    /// A live client owns a strong reference at this address throughout the call.
    pub unsafe fn clone_from_channel(channel: *const ConnCore) -> Self {
        // SAFETY: the caller pins the channel while a new client acquires its reference.
        unsafe {
            Arc::increment_strong_count(channel);
            let core = Arc::from_raw(channel);
            core.slow.lock().unwrap().clients += 1;
            Self(core)
        }
    }

    pub fn clone_client(&self) -> Client {
        // SAFETY: this capability pins its channel.
        unsafe { Self::clone_from_channel(Arc::as_ptr(&self.0)) }
    }
}

#[cfg(feature = "record")]
#[path = "replay.rs"]
mod replay;

#[derive(Debug)]
pub enum Sent {
    /// Bigger than the whole room: refused before issue, the value dropped.
    Bounds,
    Closed(Value),
    Accepted,
    Full(Value),
    Waiting(u32),
}

#[derive(Debug)]
pub enum Received {
    Ok(Value),
    Empty,
    Closed,
    Capacity(Cap),
}

impl std::fmt::Debug for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Value({} bytes)", self.bytes())
    }
}

impl UnitCtx {
    /// A connection with `cap` slots of `elem` bytes of header each and a
    /// room of `b` bytes, both admitted here; this unit owns its inbox.
    pub fn conn_new(&mut self, cap: u64, elem: u64, b: u64) -> Result<(Inbox, Client), Cap> {
        self.conn_new_cross(cap, elem, b, 0, &[])
    }

    /// As `conn_new`, for items laid out by `stride` and `owners`.
    pub fn conn_new_cross(
        &mut self,
        cap: u64,
        elem: u64,
        b: u64,
        stride: usize,
        owners: &[[u64; 4]],
    ) -> Result<(Inbox, Client), Cap> {
        let room = Room::new(cap, b);
        let h = 64 + cap * elem;
        // SAFETY: the assembled connection retains the admitted charge until teardown.
        let payer = unsafe { self.funding().unit_charge(h + b) }
            .map_err(|avail| Cap { req: h + b, avail })?;
        let (inbox, client) = self.make_conn(room, h, stride, owners, Some(payer));
        #[cfg(feature = "unit-check")]
        self.book_room(&inbox.0);
        Ok((inbox, client))
    }

    /// A connection whose charge the program's limits hold (units_lang).
    pub fn conn_open(
        &mut self,
        cap: u64,
        elem: u64,
        b: u64,
        stride: usize,
        owners: &[[u64; 4]],
    ) -> (Inbox, Client) {
        self.make_conn(Room::new(cap, b), 64 + cap * elem, stride, owners, None)
    }

    fn make_conn(
        &mut self,
        room: Room,
        h: u64,
        stride: usize,
        owners: &[[u64; 4]],
        admitting: Option<Payer>,
    ) -> (Inbox, Client) {
        let cap = room.slots();
        #[cfg(feature = "unit-check")]
        let label = {
            let k = self.next_conn;
            self.next_conn += 1;
            format!("{}.C{k}", self.label)
        };
        let owner = self.port.clone();
        let c = Arc::new(ConnCore {
            guest_payer: Cell::new(None),
            receive_waiters: Default::default(),
            hot: Hot {
                word: AtomicU64::new(0),
                first: UnsafeCell::new(MaybeUninit::uninit()),
            },
            extra: (cap != 1
                || stride > 8
                || !owners.is_empty()
                || admitting.is_some()
                || h - 64 > u64::from(u8::MAX))
            .then(|| {
                let bytes = (cap as usize)
                    .checked_mul(stride)
                    .expect("connection slot extent");
                Box::new(ExtraSlots {
                    admitting,
                    header: h,
                    stride,
                    #[cfg(not(feature = "record"))]
                    guest_files: Cell::new(crate::unit::files::HostFiles::Installed(
                        std::ptr::null_mut(),
                    )),
                    spares: (1..cap)
                        .map(|_| UnsafeCell::new(MaybeUninit::uninit()))
                        .collect(),
                    // SAFETY: every slot byte is MaybeUninit and written by its sender.
                    flat: unsafe {
                        Box::<[UnsafeCell<MaybeUninit<u8>>]>::new_uninit_slice(bytes).assume_init()
                    },
                    spare: UnsafeCell::new(Box::default()),
                    rows: owners.into(),
                    guarded: hirsel_core_layout::cross::guarded(owners),
                    seqs: owners
                        .iter()
                        .copied()
                        .filter(|o| o[1] == hirsel_core_layout::cross::SEQ)
                        .collect(),
                    socket_offsets: owners
                        .iter()
                        .filter(|o| o[1] == hirsel_core_layout::cross::SOCKET)
                        .map(|o| o[0])
                        .collect(),
                    free: (cap > u64::from(BITMAP_CAP)).then(|| {
                        Mutex::new(FreeArrivals {
                            returned: Vec::with_capacity(cap as usize),
                            next: 0,
                        })
                    }),
                })
            }),
            scalar_stride: stride as u8,
            scalar_element_charge: (h - 64) as u8,
            room,
            owner,
            cleaned: false.into(),
            slow: Mutex::new(Slow {
                waiters: None,
                clients: 1,
            }),
            side: UnsafeCell::new(Side {
                taken: TakenQueue::default(),
                #[cfg(feature = "record")]
                guest_files: crate::unit::files::HostFiles::Installed(std::ptr::null_mut()),
                reservations: 0,
                #[cfg(feature = "unit-check")]
                intaken: 0,
                closed: false,
                seal_taken: false,
                sealed: false,
            }),
            #[cfg(feature = "unit-check")]
            label,
        });
        self.insert_connection(c.clone());
        (Inbox(c.clone()), Client(c))
    }

    /// The room pays for an item from here on; the sender's own payers are
    /// credited now (accepted at issue).
    fn pay_into_room(c: &ConnCore, v: &mut Value) {
        for ch in v.charges_mut() {
            repay(ch.payer, ch.size);
            ch.payer = Account::room(c);
        }
    }

    fn publish_item(c: &ConnCore, before: u64, item: Outgoing, bytes: u64) {
        let (index, node) = c.arrival_slot(before);
        let v = match item {
            Outgoing::Ledger(v) => v,
            // SAFETY: admission owns this slot. The sender pins the source
            // through publication or through the settlement of its wait.
            Outgoing::Cross(source) => unsafe {
                #[cfg(feature = "unit-check")]
                let tag = source.tag;
                let v = if let Some(extra) = &c.extra {
                    let mut empty = Box::default();
                    let spare = if index == 0 {
                        &mut *extra.spare.get()
                    } else {
                        &mut empty
                    };
                    let room = source.copy_into(ConnCore::flat_slot(extra, index), c, bytes, spare);
                    Value::cross(room, source.sockets)
                } else {
                    Value::scalar(source.copy_scalar(c.stride()))
                };
                #[cfg(feature = "unit-check")]
                let v = Value { tag, ..v };
                v
            },
        };
        let a = named!(
            c.owner,
            // SAFETY: the connection admitted this item before choosing the slot.
            unsafe { ArrivalRef::item(node, c, v) },
            format!("conn:{}", c.label),
            String::new()
        );
        c.owner.publish(a);
    }

    /// Issue a send (`blocking`) or a try-send.
    pub fn send(&mut self, to: &Client, mut v: Value, blocking: bool) -> Sent {
        let c = &*to.0;
        let bytes = v.bytes();
        if bytes > c.room.bytes() {
            self.drop_value(v);
            return Sent::Bounds;
        }
        match c.room.admit_fast(&c.hot.word, bytes) {
            Ok(w) => {
                Self::pay_into_room(c, &mut v);
                Self::publish_item(c, w, Outgoing::Ledger(v), bytes);
                Sent::Accepted
            }
            Err(w) if w & SEALED != 0 => Sent::Closed(v),
            Err(_) => self.issue_slow(c, Outgoing::Ledger(v), bytes, blocking),
        }
    }

    /// The caller keeps the source and its owners live and immutable until
    /// it observes acceptance or takes the settlement of a waiting send.
    pub unsafe fn send_cross<'a>(
        c: &ConnCore,
        source: crate::unit::packing::CrossSend,
        bytes: u64,
        blocking: bool,
        unit: impl FnOnce() -> &'a mut UnitCtx,
    ) -> Sent {
        if bytes > c.room.bytes() {
            return Sent::Bounds;
        }
        let item = Outgoing::Cross(source);
        match c.room.admit_fast(&c.hot.word, bytes) {
            Ok(w) => {
                Self::publish_item(c, w, item, bytes);
                Sent::Accepted
            }
            Err(w) if w & SEALED != 0 => Sent::Closed(item.rejected()),
            Err(_) => unit().issue_slow(c, item, bytes, blocking),
        }
    }

    #[cold]
    fn issue_slow(&mut self, c: &ConnCore, mut item: Outgoing, bytes: u64, blocking: bool) -> Sent {
        let mut s = c.slow.lock().unwrap();
        let mut w = c.hot.word.load(Ordering::Acquire);
        loop {
            if w & SEALED != 0 {
                return Sent::Closed(item.rejected());
            }
            if w & WAITERS != 0
                && let Some(before) = c.claim(&mut s, &self.port, bytes)
            {
                Self::place(c, &mut s, before, item, bytes);
                return Sent::Accepted;
            }
            if w & WAITERS == 0
                && let Some(updated) = c.room.admit_item(w, bytes)
            {
                match c
                    .hot
                    .word
                    .compare_exchange(w, updated, Ordering::AcqRel, Ordering::Acquire)
                {
                    Ok(_) => {
                        drop(s);
                        if let Outgoing::Ledger(v) = &mut item {
                            Self::pay_into_room(c, v);
                        }
                        Self::publish_item(c, w, item, bytes);
                        return Sent::Accepted;
                    }
                    Err(x) => {
                        w = x;
                        continue;
                    }
                }
            }
            if !blocking {
                return Sent::Full(item.rejected());
            }
            if w & WAITERS == 0 {
                if let Err(x) =
                    c.hot
                        .word
                        .compare_exchange(w, w | WAITERS, Ordering::AcqRel, Ordering::Acquire)
                {
                    w = x;
                    continue;
                }
            }
            let id = self.next_send;
            self.next_send += 1;
            s.waiters
                .get_or_insert_with(Box::default)
                .push_back(Waiter {
                    id,
                    sender: self.port.clone(),
                    item,
                    bytes,
                    hold: None,
                    #[cfg(feature = "unit-check")]
                    label: format!("{}.W{id}", self.label),
                });
            return Sent::Waiting(id);
        }
    }

    /// Accept waiting sends, oldest first, while the oldest fits. The room
    /// pays for each item at once; the sender's charges stay as a
    /// reservation, released at its take of the settlement.
    fn serve(c: &ConnCore, s: &mut Slow) {
        loop {
            let Some(head) = s.waiters.as_ref().and_then(|q| q.front()) else {
                s.waiters = None;
                let _ = c
                    .hot
                    .word
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                        (w & WAITERS != 0).then_some(w & !WAITERS)
                    });
                return;
            };
            if head.hold.is_some() {
                return c.offer(s);
            }
            let bytes = head.bytes;
            let Ok(w) = c
                .hot
                .word
                .try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                    if w & SEALED == 0 {
                        c.room.admit_item(w, bytes)
                    } else {
                        None
                    }
                })
            else {
                return;
            };
            let mut wt = s.waiters.as_mut().unwrap().pop_front().unwrap();
            let credits = match &mut wt.item {
                Outgoing::Ledger(v) => v
                    .charges_mut()
                    .iter_mut()
                    .map(|ch| {
                        let cr = Credit {
                            amount: ch.size,
                            to: ch.payer,
                        };
                        ch.payer = Account::room(c);
                        cr
                    })
                    .collect(),
                Outgoing::Cross(_) => Vec::new(),
            };
            Self::publish_item(c, w, wt.item, bytes);
            let a = named!(
                wt.sender,
                ArrivalRef::boxed(Body::Settlement(wt.id, Settle::Accepted(credits))),
                format!("conn:{}", c.label),
                format!("settlement:{}:Accepted", wt.label)
            );
            wt.sender.publish(a);
        }
    }

    /// Withdraw a waiting send on cancellation. True if it was still waiting:
    /// its settlement (`Withdrawn`, carrying the value) comes to this unit.
    pub fn withdraw(&mut self, c: &ConnCore, id: u32) -> bool {
        let mut s = c.slow.lock().unwrap();
        let Some(waiters) = s.waiters.as_mut() else {
            return false;
        };
        let Some(i) = waiters
            .iter()
            .position(|w| w.id == id && std::ptr::eq(&*w.sender, &*self.port))
        else {
            return false;
        };
        let wt = waiters.remove(i).unwrap();
        let a = named!(
            self.port,
            ArrivalRef::boxed(Body::Settlement(
                wt.id,
                Settle::Withdrawn(wt.item.rejected())
            )),
            format!("conn:{}", c.label),
            format!("settlement:{}:Withdrawn", wt.label)
        );
        self.port.publish(a);
        Self::serve(c, &mut s);
        true
    }

    /// Receive the oldest taken item into the current record.
    pub fn receive(&mut self, inbox: &Inbox) -> Received {
        let c = &*inbox.0;
        let side = c.side();
        let Some(front) = side.taken.front(c) else {
            return if side.closed {
                Received::Closed
            } else {
                Received::Empty
            };
        };
        let bytes = front.value.bytes();
        let r = match self.admit(bytes) {
            Ok(r) => r,
            Err(cap) => return Received::Capacity(cap),
        };
        let Taken {
            slot, value: mut v, ..
        } = side.taken.pop_front(c).unwrap();
        for ch in v.charges_mut() {
            ch.payer = r;
        }
        side.release();
        let w = c.release_item(slot, bytes);
        if w & WAITERS != 0 {
            Self::serve(c, &mut c.slow.lock().unwrap());
        }
        Received::Ok(v)
    }

    /// Seal: every waiting send settles `Closed`; the seal answer comes after
    /// the items accepted before the seal.
    pub fn seal(&mut self, inbox: &Inbox) {
        let c = &*inbox.0;
        let side = c.side();
        assert!(!side.sealed, "sealed twice");
        side.sealed = true;
        let mut s = c.slow.lock().unwrap();
        let w = c
            .hot
            .word
            .try_update(Ordering::AcqRel, Ordering::Acquire, |w| {
                Some((w | SEALED) & !WAITERS)
            })
            .unwrap();
        for wt in s.waiters.take().into_iter().flat_map(|queue| *queue) {
            if let Some(hold) = &wt.hold {
                hold.closed();
                continue;
            }
            let a = named!(
                wt.sender,
                ArrivalRef::boxed(Body::Settlement(wt.id, Settle::Closed(wt.item.rejected()))),
                format!("conn:{}", c.label),
                format!("settlement:{}:Closed", wt.label)
            );
            wt.sender.publish(a);
        }
        drop(s);
        let due = c.room.occupied(w) as u32 - side.reservations;
        side.reservations = due;
        if due == 0 {
            self.seal_answer(c);
        }
    }

    pub(super) fn seal_answer(&mut self, c: &ConnCore) {
        let a = named!(
            self.port,
            ArrivalRef::boxed(Body::SealAnswer(c as *const ConnCore)),
            format!("conn:{}", c.label),
            format!("seal_answer:{}", c.label)
        );
        // Through the port, so it follows everything already published on
        // this connection (the seal's own `Closed` settlements, a close).
        self.port.publish(a);
    }

    /// After the seal answer: drop the unreceived items, last accepted first,
    /// then split the room. The room joins the admitting record (its
    /// survivors are charged there from now on) and the header plus the
    /// unused room stay charged until the last-release notice is taken. When
    /// no client is left the cleaning is the owner's own release: it takes
    /// through its notice before returning (`release_take`).
    pub fn clean(&mut self, inbox: &Inbox) -> (Vec<Value>, Vec<LedgerTake>) {
        let c = &*inbox.0;
        let side = c.side();
        assert!(
            side.seal_taken && !c.cleaned.load(Ordering::Relaxed),
            "cleaning before the seal answer, or twice"
        );
        let mut causes = Vec::new();
        while let Some(Taken { slot, value, .. }) = side.taken.pop_back(c) {
            side.release();
            if let Some(room) = value.cross_room() {
                c.release_item(slot, Value::cross_bytes(room));
            } else {
                c.release_item(slot, 0);
                if let Some(cause) = self.drop_value(value) {
                    causes.push(cause);
                }
            }
        }
        #[cfg(feature = "unit-check")]
        self.close_room(c);
        if c.admitting().is_some() {
            self.retention().rooms.push(inbox.0.clone());
        }
        let last = {
            let s = c.slow.lock().unwrap();
            c.cleaned.store(true, Ordering::Release);
            s.clients == 0
        };
        self.remove_connection(Arc::as_ptr(&inbox.0).addr());
        let took = if last {
            inbox.0.owner.publish(Self::last_release(&inbox.0));
            self.own_release(&inbox.0)
        } else {
            Vec::new()
        };
        (causes, took)
    }

    fn last_release(c: &Arc<ConnCore>) -> ArrivalRef {
        named!(
            c.owner,
            ArrivalRef::boxed(Body::LastRelease(c.retained_after_clean(), c.clone())),
            format!("retire:{}", c.label),
            format!("last_release:{}", c.label)
        )
    }

    /// Drop a client. The last one closes an unsealed inbox, and retires a
    /// cleaned connection.
    /// cleaned connection; when this unit owns it, that is its own release
    /// and it takes through the notice before returning.
    pub fn drop_client(&mut self, cl: Client) -> Vec<LedgerTake> {
        let c = &*cl.0;
        let (close, last) = {
            let mut s = c.slow.lock().unwrap();
            s.clients -= 1;
            if s.clients > 0 {
                return Vec::new();
            }
            let sealed = c.hot.word.load(Ordering::Acquire) & SEALED != 0;
            // Cloning requires a live client, so this is the sole transition to zero.
            (!sealed, c.cleaned.load(Ordering::Relaxed))
        };
        if close {
            let a = named!(
                c.owner,
                ArrivalRef::boxed(Body::Close(cl.0.clone())),
                format!("conn:{}", c.label),
                format!("close:{}", c.label)
            );
            c.owner.publish(a);
        }
        if last {
            let notice = Self::last_release(&cl.0);
            #[cfg(feature = "record")]
            let takes_now = !self.parking;
            #[cfg(not(feature = "record"))]
            let takes_now = true;
            if takes_now && c.owner.leads_to(&self.port) {
                // Forward links cannot change. Publish in the same port order
                // and take through our own notice during this Unit's turn.
                self.port.publish_arrival(notice, true);
                self.release_take(Arc::as_ptr(&cl.0).addr())
            } else {
                c.owner.publish(notice);
                self.own_release(&cl.0)
            }
        } else {
            Vec::new()
        }
    }

    /// After a retirement notice was published: when it went to this unit
    /// (the owner, or a helper whose port now forwards here), this was the
    /// owner's own release and it takes through the notice. A peer's release
    /// takes nothing; its notice waits for the owner's next take.
    fn own_release(&mut self, c: &Arc<ConnCore>) -> Vec<LedgerTake> {
        if !c.owner.leads_to(&self.port) {
            return Vec::new();
        }
        self.release_take(Arc::as_ptr(c).addr())
    }
}
