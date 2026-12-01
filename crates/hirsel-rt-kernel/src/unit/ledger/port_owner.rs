//! A public port pin outlives its Unit. The dispatch owner alone can access
//! the record allocated after the inbox, including after worker migration.
use super::{Port, SchedulerWake};
use std::{
    marker::PhantomData,
    ops::Deref,
    ptr::NonNull,
    sync::atomic::{AtomicPtr, Ordering, fence},
};

/// The record kinds whose allocation begins with a port. The wake holds the
/// kind, so a stale pin selects its destructor without a word of its own.
pub trait PortHeader: Send + Sync + 'static {
    const KIND: usize;
    /// Frees what the header keeps through its port's wake, before the port
    /// itself drops.
    fn release(_wake: &mut SchedulerWake) {}
}

impl PortHeader for () {
    const KIND: usize = 0;
}

type Release = unsafe fn(NonNull<Port>);
/// The destructor of each kind past the plain port, set by its allocations.
static RELEASES: [AtomicPtr<()>; 7] = [const { AtomicPtr::new(std::ptr::null_mut()) }; 7];

fn releases(kind: usize, release: Release) {
    RELEASES[kind - 1].store(release as *mut (), Ordering::Relaxed);
}

/// # Safety
/// The caller held the final pin of this port's allocation.
#[cold]
#[inline(never)]
unsafe fn release_last(port: NonNull<Port>) {
    // SAFETY: the allocation is live until its destructor returns.
    unsafe {
        match port.as_ref().wake().kind() {
            0 => release_boxed::<()>(port),
            kind => {
                let release = RELEASES[kind - 1].load(Ordering::Relaxed);
                std::mem::transmute::<*mut (), Release>(release)(port)
            }
        }
    }
}

unsafe fn release_boxed<H: PortHeader>(port: NonNull<Port>) {
    // SAFETY: the constructor named this kind for its header.
    let mut header = unsafe { Box::from_raw(port.cast::<Header<H>>().as_ptr()) };
    H::release(&mut header.port.wake);
    drop(header);
}

#[repr(C)]
struct Header<H> {
    port: Port,
    record: H,
}

#[repr(C)]
pub struct PortAllocation<H, T> {
    header: Header<H>,
    tail: T,
}

impl<H, T> PortAllocation<H, T> {
    /// The record ahead of a tail in its allocation.
    /// # Safety
    /// `tail` addresses the tail of a live allocation of these types.
    pub unsafe fn record_of(tail: *const T) -> *const H {
        // SAFETY: the tail and record share one allocation.
        unsafe {
            let slot = tail
                .byte_sub(std::mem::offset_of!(Self, tail))
                .cast::<Self>();
            &raw const (*slot).header.record
        }
    }
}

/// A pin on the published inbox. The generation that created it can finish
/// and the directory can reuse its Unit key while publishers retain this pin.
#[repr(transparent)]
pub struct PortRef(NonNull<Port>);

// SAFETY: constructors require a Send + Sync record. The public pin exposes
// only the atomic inbox. Its last owner destroys the original allocation.
unsafe impl Send for PortRef {}
unsafe impl Sync for PortRef {}

impl Deref for PortRef {
    type Target = Port;
    fn deref(&self) -> &Port {
        // SAFETY: this counted handle owns a live pin.
        unsafe { self.0.as_ref() }
    }
}

impl Clone for PortRef {
    fn clone(&self) -> Self {
        if self.pins.fetch_add(1, Ordering::Relaxed) > isize::MAX as usize {
            std::process::abort();
        }
        Self(self.0)
    }
}

impl Drop for PortRef {
    fn drop(&mut self) {
        if self.pins.fetch_sub(1, Ordering::Release) == 1 {
            fence(Ordering::Acquire);
            // SAFETY: this is the final pin on the allocation whose constructor
            // named its kind. The allocation begins with Port.
            unsafe { release_last(self.0) };
        }
    }
}

impl PortRef {
    pub fn into_raw(self) -> *const Port {
        std::mem::ManuallyDrop::new(self).0.as_ptr()
    }

    /// # Safety
    /// The caller transfers one pin obtained from into_raw on this port.
    pub unsafe fn from_raw(port: *const Port) -> Self {
        Self(unsafe { NonNull::new_unchecked(port.cast_mut()) })
    }
}

/// The typed owner of a port's dispatch record.
pub struct PortOwner<T> {
    port: PortRef,
    record: PhantomData<T>,
}

impl<H> Clone for PortOwner<H> {
    fn clone(&self) -> Self {
        Self {
            port: self.port.clone(),
            record: PhantomData,
        }
    }
}

impl<H: PortHeader> PortOwner<H> {
    /// A pool job that has no language inbox.
    pub fn dormant(record: H) -> Self {
        Self::allocate(record, SchedulerWake::unbound())
    }

    pub(super) fn allocate(record: H, wake: SchedulerWake) -> Self {
        if H::KIND != 0 {
            releases(H::KIND, release_boxed::<H>);
        }
        let header = Box::new(Header {
            port: Port::header(wake.of_kind(H::KIND)),
            record,
        });
        Self {
            port: PortRef(NonNull::from(Box::leak(header)).cast()),
            record: PhantomData,
        }
    }
}

impl<H> PortOwner<H> {
    pub fn port(&self) -> PortRef {
        self.port.clone()
    }

    /// # Safety
    /// `record` is the header record of a live allocation of this type.
    pub unsafe fn port_of(record: &H) -> &Port {
        // SAFETY: the port is the offset-zero prefix of the record's header.
        unsafe {
            &*std::ptr::from_ref(record)
                .byte_sub(std::mem::offset_of!(Header<H>, record))
                .cast::<Port>()
        }
    }
    pub(super) fn into_port(self) -> PortRef {
        self.port
    }
}

impl<H> Deref for PortOwner<H> {
    type Target = H;
    fn deref(&self) -> &H {
        // SAFETY: every clone pins the allocation whose constructor fixed H.
        unsafe { &self.port.0.cast::<Header<H>>().as_ref().record }
    }
}

/// The language owner can access the tail. Directory pins see only the header.
pub struct PortRecord<H, T> {
    header: PortOwner<H>,
    tail: PhantomData<T>,
}

/// All live records of this shape use the same page pool. Publishers pin the
/// complete slot until the last release, independently of directory ID reuse.
pub trait PooledPort<H: 'static>: Send + Sync + Sized + 'static {
    const POOL: &'static crate::slot_pool::SlotPool<PortAllocation<H, Self>>;
    const KIND: usize;

    fn allocated(_address: *const u8, _bytes: usize) {}
    fn released(_address: *const u8, _bytes: usize) {}
}

impl<H: PortHeader, T: PooledPort<H>> PortRecord<H, T> {
    pub fn new(record: H, tail: T) -> Self {
        unsafe fn release<H: PortHeader, T: PooledPort<H>>(port: NonNull<Port>) {
            let slot = port.cast::<PortAllocation<H, T>>();
            // SAFETY: the last pin owns the slot. Port is its offset-zero
            // prefix, and the same associated pool allocated every such slot.
            unsafe {
                H::release(&mut (*slot.as_ptr()).header.port.wake);
                T::released(slot.as_ptr().cast(), size_of::<PortAllocation<H, T>>());
                std::ptr::drop_in_place(slot.as_ptr());
                T::POOL.release(slot.cast());
            }
        }
        Port::install_inbox_drop();
        let slot = T::POOL.reserve().cast::<PortAllocation<H, T>>();
        releases(T::KIND, release::<H, T>);
        let port = Port::header(SchedulerWake::unbound().of_kind(T::KIND));
        // SAFETY: the pool transferred this vacant slot; no pin exists yet.
        unsafe {
            slot.as_ptr().write(PortAllocation {
                header: Header { port, record },
                tail,
            })
        };
        T::allocated(slot.as_ptr().cast(), size_of::<PortAllocation<H, T>>());
        Self {
            header: PortOwner {
                port: PortRef(slot.cast()),
                record: PhantomData,
            },
            tail: PhantomData,
        }
    }
    pub fn header(&self) -> &PortOwner<H> {
        &self.header
    }
    /// The typed owner as its pin.
    pub fn into_raw(self) -> *const Port {
        self.header.port.into_raw()
    }
    /// # Safety
    /// The pin came from into_raw on a record of these types.
    pub unsafe fn from_raw(port: *const Port) -> Self {
        Self {
            header: PortOwner {
                port: unsafe { PortRef::from_raw(port) },
                record: PhantomData,
            },
            tail: PhantomData,
        }
    }
    pub fn port(&self) -> PortRef {
        self.header.port()
    }
    /// The port this record begins with, uncounted.
    pub fn port_address(&self) -> *const Port {
        self.header.port.0.as_ptr()
    }
}

impl<H, T> Deref for PortRecord<H, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the constructor fixes both types and this handle retains a pin.
        unsafe {
            &self
                .header
                .port
                .0
                .cast::<PortAllocation<H, T>>()
                .as_ref()
                .tail
        }
    }
}
