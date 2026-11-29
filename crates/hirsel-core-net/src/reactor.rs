//! Readiness interests, adapted from Go runtime/netpoll_epoll.go.
//! Slot generations identify sockets across poll and dispatch.
//!
//! Two kernel interfaces carry them, both persistently: epoll keeps one
//! edge-triggered interest per descriptor, and io_uring one multishot poll
//! per descriptor for every direction. A poller is owned: only its owner (a
//! unit pool's worker slot, or a tied run's driver) submits to it and waits
//! in it; other threads post to its mailbox and wake it ([`slot_pollers`]).
//! One interface is chosen once per process ([`reactor`]); both turn a
//! kernel turn into the same [`Event`]s, so dispatch is shared.
use std::{
    io,
    mem::ManuallyDrop,
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, Mutex, MutexGuard, OnceLock, TryLockError},
};
#[cfg(target_os = "linux")]
pub(crate) mod epoll;
#[cfg(target_vendor = "apple")]
pub(crate) mod kqueue;
#[cfg(target_os = "linux")]
mod sendzc;
#[cfg(target_os = "linux")]
pub(crate) use epoll as sys;
#[cfg(target_vendor = "apple")]
pub(crate) use kqueue as sys;
mod plan;
use plan::{NetworkSettings, TurnPlan};
pub use plan::{ReactorPlan, slot_pollers, slot_readiness_pollers};
mod udp_group;
#[cfg(target_os = "linux")]
mod uring;
use crate::ready::{Event, Handle, Waker};
#[cfg(target_os = "linux")]
pub use sendzc::TxSlot;
#[cfg(target_vendor = "apple")]
pub use sys::{FileEntry, FileRequest, TxSlot};
pub use udp_group::UdpMember;
#[cfg(target_os = "linux")]
pub use uring::{FileEntry, FileRequest};
pub mod file_ring {
    #[cfg(target_os = "linux")]
    pub use super::uring::{FileBuffer, FileBuffers, FileRing};
}
#[cfg(target_os = "linux")]
use uring::{Uring, msg_ring_wake};

/// What a transmit slot's latest send has done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxState {
    /// Nothing submitted since the slot was taken.
    Filling,
    /// The kernel has not answered the send yet.
    Sending,
    /// The kernel accepted this many bytes, or failed with `-errno`. Its
    /// bytes stay immutable until the slot is dropped.
    Sent(i32),
}

const POLL_BATCH: i32 = ReactorPlan::DEFAULT.poll_batch as i32;

/// A wake's tag: the eventfd's on epoll, a MSG_RING completion's on io_uring,
/// the user event's on kqueue.
const WAKE: u64 = u64::MAX;
/// io_uring: the completion of a poll removal, which carries no readiness.
#[cfg(target_os = "linux")]
const REMOVED: u64 = u64::MAX - 1;
/// `IORING_REGISTER_SEND_MSG_RING`: a MSG_RING issued without a source ring.
#[cfg(target_os = "linux")]
const REGISTER_SEND_MSG_RING: libc::c_long = 31;

/// The kernel interface behind the Net transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reactor {
    #[cfg(target_os = "linux")]
    Epoll,
    #[cfg(target_os = "linux")]
    IoUring,
    #[cfg(target_vendor = "apple")]
    Kqueue,
}
impl Reactor {
    pub fn name(self) -> &'static str {
        match self {
            #[cfg(target_os = "linux")]
            Reactor::Epoll => "epoll",
            #[cfg(target_os = "linux")]
            Reactor::IoUring => "io_uring",
            #[cfg(target_vendor = "apple")]
            Reactor::Kqueue => "kqueue",
        }
    }
    /// Whether its pollers are completion rings, which also complete a
    /// unit's file operations (`Poller::submit_file`).
    pub fn completes_files(self) -> bool {
        match self {
            #[cfg(target_os = "linux")]
            Reactor::Epoll => false,
            #[cfg(target_os = "linux")]
            Reactor::IoUring => true,
            #[cfg(target_vendor = "apple")]
            Reactor::Kqueue => false,
        }
    }
}

/// `auto`, and an unset variable, use io_uring when this kernel allows it and
/// its release is at least 6.13, and epoll otherwise; `epoll` forces epoll and
/// `io_uring` forces io_uring.
pub const REACTOR_ENV: &str = "HIRSEL_NET_REACTOR";
static CHOSEN: OnceLock<Result<Reactor, String>> = OnceLock::new();

/// When an io_uring ring sends from runtime slots zero-copy (`IORING_OP_SEND_ZC`):
/// `auto`, and an unset variable, for every TCP peer but a loopback one;
/// `always` for loopback too; `never` for none. On loopback the kernel copies
/// every zero-copy send at delivery (`ZC_COPIED`), so it only adds the
/// notification and page pinning: TLS PUT measured 17% slower there.
pub const SEND_ZC_ENV: &str = "HIRSEL_NET_SEND_ZC";

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SendZc {
    Auto,
    Always,
    Never,
}
#[cfg(target_os = "linux")]
static SEND_ZC: OnceLock<SendZc> = OnceLock::new();

#[cfg(target_os = "linux")]
fn send_zc() -> SendZc {
    *SEND_ZC.get().unwrap_or(&SendZc::Auto)
}
#[cfg(target_os = "linux")]
/// The ring and wake descriptor the probe built, for the first poller.
static PROBED: Mutex<Option<Uring>> = Mutex::new(None);

#[cfg(target_os = "linux")]
/// Whether `auto` may take io_uring on a kernel of this release
/// (`uname -r`). Through 6.12, a request reached from the exit fallback
/// (`io_fallback_req_func`) puts its task through `io_put_task_remote`, which
/// oopsed on 6.8 when a process was killed with multishot polls armed. 6.13
/// removed requests' task pointers and that function; 6.12.y still has them.
fn release_allows_uring(release: &str) -> bool {
    let mut parts = release
        .split(|c: char| !c.is_ascii_digit())
        .map(str::parse::<u32>);
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= (6, 13),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn kernel_release() -> String {
    // SAFETY: uname fills the zeroed struct; release is NUL-terminated.
    unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut name) != 0 {
            return String::new();
        }
        std::ffi::CStr::from_ptr(name.release.as_ptr())
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(target_os = "linux")]
/// Whether sends to `fd`'s peer go zero-copy under [`SEND_ZC_ENV`]: TCP
/// only, and under `auto` not to a loopback address.
fn zero_copy_peer(fd: i32) -> bool {
    let mode = send_zc();
    if mode == SendZc::Never {
        return false;
    }
    // SAFETY: a live socket; the storage holds any address family.
    let peer = unsafe {
        let mut storage: libc::sockaddr_storage = std::mem::zeroed();
        let mut len = size_of::<libc::sockaddr_storage>() as libc::socklen_t;
        if libc::getpeername(fd, (&raw mut storage).cast(), &mut len) != 0 {
            return false;
        }
        match i32::from(storage.ss_family) {
            libc::AF_INET => {
                let v4 = &*(&raw const storage).cast::<libc::sockaddr_in>();
                std::net::SocketAddr::from((
                    std::net::Ipv4Addr::from(u32::from_be(v4.sin_addr.s_addr)),
                    0,
                ))
            }
            libc::AF_INET6 => {
                let v6 = &*(&raw const storage).cast::<libc::sockaddr_in6>();
                std::net::SocketAddr::from((std::net::Ipv6Addr::from(v6.sin6_addr.s6_addr), 0))
            }
            _ => return false,
        }
    };
    mode == SendZc::Always || !is_loopback(&peer)
}

#[cfg(target_os = "linux")]
fn is_loopback(peer: &std::net::SocketAddr) -> bool {
    match peer.ip() {
        std::net::IpAddr::V4(ip) => ip.is_loopback(),
        std::net::IpAddr::V6(ip) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// The process's reactor, chosen at its first use and fixed after.
pub fn reactor() -> io::Result<Reactor> {
    reactor_with(configured_plan(ReactorPlan::DEFAULT)?)
}

/// The host's IMDSv2 token lifetime, checked before binding credentials.
pub fn imds_ttl_s() -> io::Result<u32> {
    NetworkSettings::configured().map(NetworkSettings::imds_ttl_s)
}

pub(crate) fn tls_settings() -> io::Result<crate::tls::Settings> {
    NetworkSettings::configured().map(|settings| settings.tls)
}

fn configured_plan(plan: ReactorPlan) -> io::Result<ReactorPlan> {
    NetworkSettings::configured()?
        .bind(plan)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

fn reactor_with(plan: ReactorPlan) -> io::Result<Reactor> {
    CHOSEN
        .get_or_init(|| choose(plan))
        .clone()
        .map_err(|message| {
            eprintln!("{message}");
            io::Error::new(io::ErrorKind::InvalidInput, message)
        })
}

/// Darwin has one reactor; `auto` and `kqueue` name it.
#[cfg(target_vendor = "apple")]
fn choose(_plan: ReactorPlan) -> Result<Reactor, String> {
    match std::env::var_os(REACTOR_ENV) {
        Some(v) if v != "auto" && v != "kqueue" => Err(format!(
            "{REACTOR_ENV}={} is not a reactor; use auto or kqueue",
            v.to_string_lossy()
        )),
        _ => Ok(Reactor::Kqueue),
    }
}

#[cfg(target_os = "linux")]
fn choose(plan: ReactorPlan) -> Result<Reactor, String> {
    {
        {
            let send_zc = match std::env::var_os(SEND_ZC_ENV) {
                None => SendZc::Auto,
                Some(v) if v == "auto" => SendZc::Auto,
                Some(v) if v == "always" => SendZc::Always,
                Some(v) if v == "never" => SendZc::Never,
                Some(v) => {
                    return Err(format!(
                        "{SEND_ZC_ENV}={} is not a choice; use auto, always or never",
                        v.to_string_lossy()
                    ));
                }
            };
            let _ = SEND_ZC.set(send_zc);
            let forced = match std::env::var_os(REACTOR_ENV) {
                Some(v) if v == "epoll" => return Ok(Reactor::Epoll),
                Some(v) if v == "io_uring" => true,
                Some(v) if v != "auto" => {
                    return Err(format!(
                        "{REACTOR_ENV}={} is not a reactor; use auto, epoll or io_uring",
                        v.to_string_lossy()
                    ));
                }
                _ => false,
            };
            if plan.force_epoll || (!forced && !release_allows_uring(&kernel_release())) {
                return Ok(Reactor::Epoll);
            }
            match Uring::open_with(plan) {
                Ok(probed) => {
                    *PROBED.lock().unwrap_or_else(|e| e.into_inner()) = Some(probed);
                    Ok(Reactor::IoUring)
                }
                Err(e) if forced => Err(format!("{REACTOR_ENV}=io_uring: {e}")),
                Err(_) => Ok(Reactor::Epoll),
            }
        }
    }
}

pub(crate) fn default_udp_budget() -> crate::udp::TurnBudget {
    let turn = ReactorPlan::DEFAULT.turn;
    crate::udp::TurnBudget::new(turn.udp_batch, turn.udp_bytes)
}

pub struct Poller {
    backend: Backend,
    /// The UDP group state, dropped by `PollOperations::release` with the
    /// backend: only a program that can build a poller links its teardown.
    udp_groups: ManuallyDrop<OnceLock<Mutex<udp_group::Groups>>>,
    udp_budget: Mutex<crate::udp::TurnBudget>,
    turn_plan: TurnPlan,
    udp_deferred: ManuallyDrop<Mutex<udp_group::Deferred>>,
    /// The owner's turn: held while a thread submits to or waits in this
    /// poller, which makes it the poller's owner for that turn.
    events: Mutex<Vec<Event>>,
    operations: &'static PollOperations,
}

enum Backend {
    /// The epoll fd and its wake eventfd, watched edge-triggered and never
    /// read: each write is a fresh edge.
    #[cfg(target_os = "linux")]
    Epoll { epoll: OwnedFd, wake: OwnedFd },
    /// Dropped by `PollOperations::release`.
    #[cfg(target_os = "linux")]
    Uring(ManuallyDrop<Box<Uring>>),
    /// The kqueue, whose wake is a user event in it.
    #[cfg(target_vendor = "apple")]
    Kqueue { kq: OwnedFd },
}

/// The backend's operations, installed by its constructor: a program that
/// never builds a ring links none of its code, though it may still drop a
/// `Sockets` or a poller handle.
struct PollOperations {
    poll_registry:
        fn(&Poller, &mut [Slot], &mut usize, i32, &mut dyn FnMut(u64)) -> io::Result<usize>,
    poll: for<'a> fn(&'a Poller, Turn<'a>, Option<u64>) -> io::Result<Option<PollEvents<'a>>>,
    wake: fn(&Poller),
    add: fn(&Poller, &Arc<OwnedFd>, u64, bool) -> io::Result<()>,
    remove: fn(&Poller, i32, u64, bool, bool) -> io::Result<()>,
    release: fn(&mut Poller),
}

impl Drop for Poller {
    fn drop(&mut self) {
        (self.operations.release)(self)
    }
}

/// The driver token: one thread at a time submits, polls and dispatches.
type Turn<'a> = MutexGuard<'a, Vec<Event>>;

/// One kernel turn's events, the first `.1` of the turn buffer, held until
/// registry dispatch.
pub struct PollEvents<'a>(Turn<'a>, usize);
fn checked(rc: i32) -> io::Result<i32> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}
fn timeout_ns(timeout_ms: i32) -> Option<u64> {
    u64::try_from(timeout_ms).ok().map(|ms| ms * 1_000_000)
}
impl Poller {
    fn new() -> io::Result<Arc<Self>> {
        let plan = configured_plan(ReactorPlan::DEFAULT)?;
        match reactor_with(plan)? {
            #[cfg(target_os = "linux")]
            Reactor::Epoll => Self::new_readiness_with(plan),
            #[cfg(target_os = "linux")]
            Reactor::IoUring => Self::new_uring_with(plan),
            #[cfg(target_vendor = "apple")]
            Reactor::Kqueue => Self::new_readiness_with(plan),
        }
    }
    #[cfg(test)]
    fn new_readiness() -> io::Result<Arc<Self>> {
        Self::new_readiness_with(ReactorPlan::DEFAULT)
    }
    #[cfg(target_os = "linux")]
    fn new_uring_with(plan: ReactorPlan) -> io::Result<Arc<Self>> {
        let probed = PROBED.lock().unwrap_or_else(|e| e.into_inner()).take();
        let ring = probed.filter(|ring| ring.plan == plan);
        Ok(Self::from_uring(
            ring.map_or_else(|| Uring::open_with(plan), Ok)?,
        ))
    }
    #[cfg(target_os = "linux")]
    fn from_uring(ring: Uring) -> Arc<Self> {
        let event_capacity = 2 * ring.plan.poll_batch as usize;
        let turn_plan = ring.plan.turn;
        Arc::new(Self {
            backend: Backend::Uring(ManuallyDrop::new(Box::new(ring))),
            udp_groups: ManuallyDrop::new(OnceLock::new()),
            udp_budget: Mutex::new(crate::udp::TurnBudget::new(
                turn_plan.udp_batch,
                turn_plan.udp_bytes,
            )),
            turn_plan,
            udp_deferred: ManuallyDrop::new(Mutex::new(udp_group::Deferred::new(turn_plan))),
            events: Mutex::new(Vec::with_capacity(event_capacity)),
            operations: &PollOperations {
                poll_registry: Sockets::poll_registry,
                poll: Self::poll_uring,
                wake: Self::wake_ring,
                add: Self::add_uring,
                remove: Self::remove_uring,
                release: |poller| {
                    if let Backend::Uring(ring) = &mut poller.backend {
                        // SAFETY: the poller's Drop releases its backend once.
                        unsafe { ManuallyDrop::drop(ring) }
                    }
                    poller.release_udp();
                },
            },
        })
    }
    /// The interface this poller waits on.
    pub fn reactor(&self) -> Reactor {
        match self.backend {
            #[cfg(target_os = "linux")]
            Backend::Epoll { .. } => Reactor::Epoll,
            #[cfg(target_os = "linux")]
            Backend::Uring(_) => Reactor::IoUring,
            #[cfg(target_vendor = "apple")]
            Backend::Kqueue { .. } => Reactor::Kqueue,
        }
    }
    /// Watch `fd` for every direction under `tag`. epoll's interest takes
    /// effect at once from any thread; an io_uring poll is posted to the
    /// mailbox and armed at the owner's next enter, so an `owner` caller
    /// leaves it there and anyone else wakes the owner for it.
    fn add(&self, fd: &Arc<OwnedFd>, tag: u64, owner: bool) -> io::Result<()> {
        (self.operations.add)(self, fd, tag, owner)
    }
    fn release_udp(&mut self) {
        // SAFETY: the poller's Drop releases these once, after its backend.
        unsafe {
            ManuallyDrop::drop(&mut self.udp_groups);
            ManuallyDrop::drop(&mut self.udp_deferred);
        }
    }
    /// Stop watching `fd`. `closing` names a listener whose only holder is
    /// about to close it: an io_uring poll holds its own file reference until
    /// the kernel retires it, so the listener is shut down first and its
    /// address is free for rebinding on return, as after an epoll close. The
    /// removal enters at once from an `owner` with the turn free, and
    /// otherwise wakes the owner, so the file closes (and a socket's FIN
    /// goes out) without waiting for the owner's next turn.
    fn remove(&self, fd: i32, tag: u64, closing: bool, owner: bool) -> io::Result<()> {
        (self.operations.remove)(self, fd, tag, closing, owner)
    }
    /// io_uring: submit the mailbox now when the caller owns this poller and
    /// its turn is free; otherwise wake the owner to submit it.
    #[cfg(target_os = "linux")]
    fn submit_or_wake(&self, owner: bool) {
        let Backend::Uring(ring) = &self.backend else {
            return;
        };
        if owner && let Some(_turn) = self.try_turn() {
            ring.enter(Some(0));
        } else {
            self.wake();
        }
    }
    fn try_turn(&self) -> Option<Turn<'_>> {
        match self.events.try_lock() {
            Ok(events) => Some(events),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(events)) => Some(events.into_inner()),
        }
    }

    /// Try the driver token. A busy token returns immediately while another
    /// thread polls or dispatches. A zero timeout is a nonblocking turn.
    pub fn poll(&self, timeout_ms: i32) -> io::Result<Option<PollEvents<'_>>> {
        self.wait(timeout_ms, || false)
    }

    /// Poll with `woken` checked once the turn is held. A waker that sets its
    /// flag before `wake` is seen here even when another thread's turn has
    /// already taken the wake: that turn ended before this one began.
    pub fn wait(
        &self,
        timeout_ms: i32,
        woken: impl FnOnce() -> bool,
    ) -> io::Result<Option<PollEvents<'_>>> {
        let Some(events) = self.try_turn() else {
            return Ok(None);
        };
        let timeout_ms = if woken() || self.udp_due() {
            0
        } else {
            timeout_ms
        };
        (self.operations.poll)(self, events, timeout_ns(timeout_ms))
    }

    /// Wake this poller's owner from any thread: an eventfd edge on epoll, a
    /// MSG_RING completion on io_uring. Either is reported as a `WAKE` event.
    pub fn wake(&self) {
        (self.operations.wake)(self);
    }
    /// The readiness set's handle, for a pool slot that waits on it
    /// directly (a descriptor-waited poller; an io_uring ring's is its
    /// ring descriptor).
    pub fn handle(&self) -> Handle {
        match &self.backend {
            #[cfg(target_os = "linux")]
            Backend::Epoll { epoll, .. } => Handle(epoll.as_raw_fd()),
            #[cfg(target_os = "linux")]
            Backend::Uring(ring) => Handle(ring.ring.as_raw_fd()),
            #[cfg(target_vendor = "apple")]
            Backend::Kqueue { kq } => Handle(kq.as_raw_fd()),
        }
    }
    /// A descriptor-waited poller's wake, reported as a `WAKE` event; None
    /// for an io_uring ring, which [`Poller::wake`] wakes by MSG_RING.
    pub fn waker(&self) -> Option<Waker> {
        match &self.backend {
            #[cfg(target_os = "linux")]
            Backend::Epoll { .. } => Some(Waker(self.wake_fd())),
            #[cfg(target_os = "linux")]
            Backend::Uring(_) => None,
            #[cfg(target_vendor = "apple")]
            Backend::Kqueue { .. } => Some(Waker(self.waker_id())),
        }
    }
    #[cfg(target_os = "linux")]
    fn wake_ring(&self) {
        let _ = msg_ring_wake(self.handle().0);
    }
}

fn tag(index: usize, generation: u32) -> u64 {
    index as u64 | (u64::from(generation & 0xffff) << SOCKET_SLOT_BITS)
}

const SOCKET_SLOT_BITS: u32 = 24;
const SOCKET_SLOT_LIMIT: usize = 1 << SOCKET_SLOT_BITS;

/// Where the calling thread is in a unit pool: its unit and the worker slot
/// it runs on, whose poller it owns.
#[derive(Clone, Copy, Debug)]
pub struct Here {
    pub unit: u32,
    pub slot: usize,
}

/// mc-units-light: one poller per worker slot of a unit pool. A unit's
/// registry adds each descriptor to the poller of the slot it registers on
/// (its home), tagged with the owning unit, and never polls it: the slot
/// polls and hands each edge to its unit, which dispatches it as one of its
/// own events wherever it runs. A shared tag is the unit in the top 24 bits,
/// the low 16 bits of the slot generation, then the slot index.
struct SlotPollers {
    pollers: Vec<Arc<Poller>>,
    here: fn() -> Option<Here>,
}
/// The file ring's completion-descriptor tag; poller-owned tags (UDP groups)
/// stay below it.
const COMPLETION_READY: u64 = u64::MAX - 2;
const FILE_READY: u64 = u64::MAX - 3;
static SHARED: Mutex<Option<Arc<SlotPollers>>> = Mutex::new(None);
/// Bits of a shared tag below the unit.
pub const SHARED_UNIT_SHIFT: u32 = 40;
/// Unit field reserved for poller-owned events.
pub const RESERVED_UNIT: u32 = (1 << (64 - SHARED_UNIT_SHIFT)) - 1;
fn share(pollers: Vec<Arc<Poller>>, here: fn() -> Option<Here>) -> io::Result<Vec<Arc<Poller>>> {
    *SHARED.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(SlotPollers {
        pollers: pollers.clone(),
        here,
    }));
    Ok(pollers)
}
fn shared_tag(unit: u32, index: usize, generation: u32) -> u64 {
    assert!(unit < RESERVED_UNIT, "unit {unit} is reserved");
    (u64::from(unit) << SHARED_UNIT_SHIFT) | tag(index, generation)
}

struct Record {
    fd: Arc<OwnedFd>,
    pipe: bool,
    owners: u8,
    reset: bool,
    ended: bool,
    waiters: [Option<u64>; 2],
    registered: bool,
    read_drained: bool,
    read_terminal: bool,
    /// A listener this process created, and so the only holder of its socket.
    own_listener: bool,
    /// Its last send was abandoned, so it closes with a reset.
    abandoned: bool,
    /// Whether sends to its peer go zero-copy, once a send has asked.
    #[cfg(target_os = "linux")]
    zero_copy: Option<bool>,
    /// The pool slot whose poller holds its registration (0 when private).
    home: usize,
}
struct Slot {
    generation: u32,
    record: Option<Record>,
}
/// A carrier outside either registry. Kernel receive bytes stay on the socket.
/// A fresh registration sees current readiness, including edges queued during transit.
pub struct SocketTransfer(Record);

/// O(1) host storage per live descriptor. No table is sized from the fd limit.
#[derive(Default)]
pub struct Sockets {
    slots: Vec<Slot>,
    free: Vec<u32>,
    poller: Option<Arc<Poller>>,
    live: usize,
    waiting: usize,
    /// mc-units-light: registered in the pool's slot pollers as this unit.
    shared: Option<Shared>,
}
struct Shared {
    unit: u32,
    slots: Arc<SlotPollers>,
}
impl Sockets {
    /// Lazily created once per run, at its first real socket operation.
    pub fn poller(&mut self) -> io::Result<Arc<Poller>> {
        if self.poller.is_none() {
            let slots = SHARED.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(slots) = slots
                && let Some(here) = (slots.here)()
            {
                self.poller = Some(slots.pollers[here.slot].clone());
                self.shared = Some(Shared {
                    unit: here.unit,
                    slots,
                });
            } else {
                self.poller = Some(Poller::new()?);
            }
        }
        Ok(self.poller.as_ref().unwrap().clone())
    }
    pub fn active_poller(&self) -> Option<Arc<Poller>> {
        self.poller.clone()
    }

    /// The current slot is the permanent home for new UDP intakes.
    pub fn udp_poller(&mut self) -> io::Result<Arc<Poller>> {
        self.poller()?;
        let home = self
            .shared
            .as_ref()
            .and_then(|shared| (shared.slots.here)())
            .map_or(0, |here| here.slot);
        Ok(self.home(home).0.clone())
    }

    /// The poller holding registrations homed at `home`, and whether the
    /// calling thread owns it now. A private poller's holder always does.
    fn home(&self, home: usize) -> (&Arc<Poller>, bool) {
        match &self.shared {
            Some(shared) => (
                &shared.slots.pollers[home],
                (shared.slots.here)().is_some_and(|here| here.slot == home),
            ),
            None => (self.poller.as_ref().unwrap(), true),
        }
    }
    /// Unregister a removed record from its home poller.
    fn unregister(&self, record: &Record, tag: u64, closing: bool) -> io::Result<()> {
        let (poller, owner) = self.home(record.home);
        poller.remove(record.fd.as_raw_fd(), tag, closing, owner)
    }
    fn shared_unit(&self) -> Option<u32> {
        self.shared.as_ref().map(|shared| shared.unit)
    }
    /// Transfer a uniquely owned descriptor; harness descriptors need no poller until parked.
    pub fn insert(&mut self, fd: OwnedFd) -> Option<u64> {
        self.insert_shared(Arc::new(fd))
    }

    pub fn insert_shared(&mut self, fd: Arc<OwnedFd>) -> Option<u64> {
        self.insert_fd(fd, false, 0)
    }

    /// Reserve descriptor table slots before a provider creates its resources.
    pub fn reserve(&mut self, count: usize) -> io::Result<()> {
        let new = count.saturating_sub(self.free.len());
        if self.slots.len().saturating_add(new) > SOCKET_SLOT_LIMIT {
            return Err(io::Error::from_raw_os_error(libc::EMFILE));
        }
        self.slots
            .try_reserve(new)
            .map_err(|_| io::Error::from_raw_os_error(libc::ENOMEM))
    }

    /// A pipe has one directional owner and closes its descriptor on release.
    pub fn insert_pipe(&mut self, fd: OwnedFd, write: bool) -> Option<u64> {
        #[cfg(target_vendor = "apple")]
        if write {
            // EMB-3: suppress SIGPIPE per pipe write descriptor on Darwin.
            const F_SETNOSIGPIPE: libc::c_int = 73;
            // SAFETY: `fd` is an open pipe descriptor owned by this call.
            unsafe {
                libc::fcntl(fd.as_raw_fd(), F_SETNOSIGPIPE, 1);
            }
        }
        self.insert_fd(Arc::new(fd), true, if write { 2 } else { 1 })
    }

    fn insert_fd(&mut self, fd: Arc<OwnedFd>, pipe: bool, direction: u64) -> Option<u64> {
        let key = self.insert_record(Record {
            fd,
            pipe,
            owners: 1 << direction,
            reset: false,
            ended: false,
            waiters: [None; 2],
            registered: false,
            read_drained: false,
            read_terminal: false,
            own_listener: false,
            abandoned: false,
            #[cfg(target_os = "linux")]
            zero_copy: None,
            home: 0,
        })?;
        Some(key | direction)
    }

    fn insert_record(&mut self, record: Record) -> Option<u64> {
        let index = if let Some(index) = self.free.pop() {
            index
        } else {
            let index = self.slots.len();
            if index >= SOCKET_SLOT_LIMIT {
                return None;
            }
            self.slots.push(Slot {
                generation: 1,
                record: None,
            });
            index as u32
        };
        let slot = &mut self.slots[index as usize];
        slot.record = Some(record);
        self.live += 1;
        Some((u64::from(slot.generation) << 34) | (u64::from(index) << 2))
    }

    fn remove_record(&mut self, index: usize) -> Record {
        let slot = &mut self.slots[index];
        let record = slot.record.take().unwrap();
        self.live -= 1;
        self.waiting -= record.waiters.iter().flatten().count();
        // The shared poller sends only 16 generation bits.
        if slot.generation < u32::from(u16::MAX) {
            slot.generation += 1;
            self.free.push(index as u32);
        }
        record
    }

    /// Detach a whole socket or listener before publishing it.
    pub fn detach(&mut self, key: u64) -> io::Result<SocketTransfer> {
        assert_eq!(key & 3, 0);
        let index = ((key >> 2) as u32) as usize;
        let record = self.record(key);
        assert_eq!(record.owners, 1);
        assert_eq!(record.waiters, [None; 2]);
        if record.registered {
            let generation = self.slots[index].generation;
            let tag = Self::registration_tag(self.shared_unit(), index, generation);
            self.unregister(record, tag, false)?;
        }
        let mut record = self.remove_record(index);
        record.registered = false;
        record.read_drained = false;
        Ok(SocketTransfer(record))
    }

    /// Give a carrier a fresh identity and register it for this unit.
    pub fn attach(&mut self, carrier: SocketTransfer) -> io::Result<u64> {
        let key = self
            .insert_record(carrier.0)
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EMFILE))?;
        if let Err(error) = self.register(key) {
            self.release(key);
            return Err(error);
        }
        Ok(key)
    }

    fn record(&self, key: u64) -> &Record {
        self.slots[((key >> 2) as u32) as usize]
            .record
            .as_ref()
            .unwrap()
    }
    fn record_mut(&mut self, key: u64) -> &mut Record {
        self.slots[((key >> 2) as u32) as usize]
            .record
            .as_mut()
            .unwrap()
    }
    pub fn fd(&self, key: u64) -> i32 {
        self.record(key).fd.as_raw_fd()
    }

    pub fn pipe(&self, key: u64) -> bool {
        self.record(key).pipe
    }
    pub fn reset(&self, key: u64) -> bool {
        self.record(key).reset
    }
    pub fn mark_reset(&mut self, key: u64) {
        let r = self.record_mut(key);
        r.reset = true;
        r.read_drained = false;
    }
    pub fn ended(&self, key: u64) -> bool {
        self.record(key).ended
    }
    pub fn mark_ended(&mut self, key: u64) {
        let r = self.record_mut(key);
        r.ended = true;
        r.read_drained = false;
    }
    /// Mark a listener this process created itself. An inherited one may
    /// still be listening for its launcher and is never shut down here.
    pub fn mark_own_listener(&mut self, key: u64) {
        self.record_mut(key).own_listener = true;
    }
    pub fn split(&mut self, key: u64) -> (u64, u64) {
        self.record_mut(key).owners = 6;
        (key | 1, key | 2)
    }
    /// Restore whole ownership of a TCP socket without touching its fd.
    pub fn rejoin(&mut self, key: u64) {
        self.record_mut(key).owners = 1;
    }
    pub fn read_drained(&self, key: u64) -> bool {
        self.record(key).read_drained
    }
    /// Both interests are persistent (an epoll edge-triggered interest, an
    /// io_uring multishot poll), so a registered reader that drained its
    /// socket learns of the next byte without trying its syscall again.
    pub fn mark_read_drained(&mut self, key: u64) {
        let r = self.record_mut(key);
        if r.registered && !r.read_terminal && !r.reset {
            r.read_drained = true;
        }
    }
    fn registration_tag(shared: Option<u32>, index: usize, generation: u32) -> u64 {
        match shared {
            Some(unit) => shared_tag(unit, index, generation),
            None => tag(index, generation),
        }
    }

    fn register(&mut self, key: u64) -> io::Result<()> {
        let index = ((key >> 2) as u32) as usize;
        if self.slots[index].record.as_ref().unwrap().registered {
            return Ok(());
        }
        self.poller()?;
        // A pool registry registers on the calling thread's slot.
        let (home, owner) = match &self.shared {
            Some(shared) => (shared.slots.here)().map_or((0, false), |h| (h.slot, true)),
            None => (0, true),
        };
        let tag = Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
        let (poller, _) = self.home(home);
        let poller = poller.clone();
        let record = self.slots[index].record.as_mut().unwrap();
        poller.add(&record.fd, tag, owner)?;
        record.home = home;
        record.registered = true;
        Ok(())
    }

    /// The ring and tag that zero-copy sends on `key` use: Some only for a
    /// socket of an io_uring poller that sends zero-copy, and only on the
    /// thread that owns its home poller, the one that may submit there (a
    /// send's completions are task work on its submitter). Registers the
    /// socket, so a send's answer readies its writer.
    pub fn send_target(&mut self, key: u64) -> io::Result<Option<(Arc<Poller>, u64)>> {
        self.register(key)?;
        let (poller, owner) = self.home(self.record(key).home);
        let poller = poller.clone();
        #[cfg(target_os = "linux")]
        if let Backend::Uring(ring) = &poller.backend
            && ring.zc
            && owner
        {
            let r = self.record_mut(key);
            let fd = r.fd.as_raw_fd();
            if !*r.zero_copy.get_or_insert_with(|| zero_copy_peer(fd)) {
                return Ok(None);
            }
            let index = ((key >> 2) as u32) as usize;
            let tag =
                Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
            return Ok(Some((poller, tag)));
        }
        let _ = (poller, owner);
        Ok(None)
    }

    /// A send on `key` was abandoned (cancelled or past its deadline): until
    /// the next send starts, closing the socket resets it (`SO_LINGER{1,0}`),
    /// so bytes still queued for a peer that stopped reading are dropped at
    /// once instead of being retried after the close. The caller cancels its
    /// own zero-copy send, if any: one left in the kernel holds the socket
    /// open past its close.
    pub fn abandon_send(&mut self, key: u64) {
        self.record_mut(key).abandoned = true;
        Self::linger(self.fd(key), true);
    }

    /// A send on `key` starts: a close after it delivers what it queued.
    pub fn resume_send(&mut self, key: u64) {
        let r = self.record_mut(key);
        if std::mem::take(&mut r.abandoned) {
            Self::linger(r.fd.as_raw_fd(), false);
        }
    }

    fn linger(fd: i32, reset: bool) {
        let linger = libc::linger {
            l_onoff: i32::from(reset),
            l_linger: 0,
        };
        // SAFETY: a live socket; an initialized option value.
        unsafe {
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_LINGER,
                (&raw const linger).cast(),
                size_of::<libc::linger>() as u32,
            )
        };
    }
}

mod dispatch;

impl Sockets {
    pub fn release(&mut self, key: u64) -> bool {
        let r = self.record_mut(key);
        let direction = key & 3;
        if direction == 2 && !r.pipe {
            // SAFETY: the record owns the connected descriptor through final release.
            unsafe { libc::shutdown(r.fd.as_raw_fd(), libc::SHUT_WR) };
        }
        r.owners &= !(1 << direction);
        if r.owners != 0 {
            return false;
        }
        let index = ((key >> 2) as u32) as usize;
        let tag = Self::registration_tag(self.shared_unit(), index, self.slots[index].generation);
        let record = self.remove_record(index);
        if record.registered {
            // Unregister before dropping the sole descriptor owner.
            let _ = self.unregister(&record, tag, record.own_listener);
        }
        true
    }
    pub fn len(&self) -> usize {
        self.live
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
impl Drop for Sockets {
    fn drop(&mut self) {
        for index in 0..self.slots.len() {
            let slot = &mut self.slots[index];
            let generation = slot.generation;
            if let Some(r) = slot.record.take() {
                if r.registered {
                    let tag = Self::registration_tag(self.shared_unit(), index, generation);
                    let _ = self.unregister(&r, tag, r.own_listener);
                }
                drop(r);
            }
        }
    }
}

#[cfg(test)]
mod tests;
