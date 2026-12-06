//! Compiler-described homes and the operation that currently pins them.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]
use super::{Operation, transfer::ZeroBlock, zero_block};
use crate::Context;
use crate::units_lang::SendRec;
use std::{marker::PhantomData, mem::MaybeUninit, ptr};

/// The represented guest area stays at one address across calls and parks.
/// A waiting send or socket operation owns a separate allocation only until
/// settlement. Each allocation retains its original payer on worker migration.
pub struct FrameRecord {
    pub wait: Option<Held>,
    pub homes: FrameHomes,
}

pub struct FrameHomes {
    pub block: ZeroBlock,
    #[cfg(debug_assertions)]
    size: usize,
}

struct Pinned<T> {
    block: ZeroBlock,
    value: PhantomData<T>,
}

impl<T> Pinned<T> {
    fn new(context: &Context, value: T) -> Self {
        const { assert!(align_of::<T>() <= 8) };
        let base = zero_block(context, size_of::<T>());
        // SAFETY: this fresh task-owned allocation has the size and alignment of T.
        unsafe { base.cast::<T>().as_ptr().write(value) };
        Self {
            block: ZeroBlock { base },
            value: PhantomData,
        }
    }

    fn pointer(&self) -> *mut T {
        self.block.base.cast::<T>().as_ptr()
    }
}

impl<T> Drop for Pinned<T> {
    fn drop(&mut self) {
        // SAFETY: this sole owner initialized T before publishing the address.
        unsafe { ptr::drop_in_place(self.pointer()) };
    }
}

/// The home of a parked network request. Its owner builds the request here
/// and proves, where it defines the request, that it fits exactly and needs
/// no drop.
#[repr(C)]
pub struct NetHome([u64; 39]);

struct NetWait {
    request: MaybeUninit<NetHome>,
    operation: MaybeUninit<Operation>,
}

// The network provider owns the request between initialization and delivery.
// Both its internal pointers and the scheduling operation borrow this allocation.
const _: () = assert!(!std::mem::needs_drop::<Operation>());

pub enum Held {
    Send(Pinned<SendRec>),
    Net(Pinned<NetWait>),
}

impl FrameRecord {
    pub(super) fn into_idle_homes(self) -> Result<FrameHomes, Self> {
        if self.wait.is_none() {
            Ok(self.homes)
        } else {
            Err(self)
        }
    }

    pub(super) fn from_idle_homes(homes: FrameHomes) -> Self {
        Self { wait: None, homes }
    }

    fn new(context: &Context, size: usize) -> Self {
        let bytes = size.max(8);
        let base = zero_block(context, bytes);
        // SAFETY: the first aligned word is the root's initial program counter.
        unsafe {
            #[cfg(any(feature = "unit-check", debug_assertions, feature = "testing"))]
            ptr::write_bytes(base.as_ptr(), 0xA5, bytes);
            base.cast::<u64>().as_ptr().write(0);
        }
        Self {
            wait: None,
            homes: FrameHomes {
                block: ZeroBlock { base },
                #[cfg(debug_assertions)]
                size,
            },
        }
    }

    /// # Safety
    /// The task returned from every represented call and holds no operation.
    pub(super) unsafe fn release(self, context: &Context) {
        debug_assert!(self.wait.is_none());
        unsafe { self.homes.block.release(context) }
    }

    #[expect(clippy::unreachable, reason = "called only in that wait")]
    pub(super) fn operation(&self) -> *mut Operation {
        let Some(Held::Net(net)) = &self.wait else {
            unreachable!("active network wait")
        };
        // SAFETY: net keeps this storage pinned through the final delivery.
        unsafe { (&raw mut (*net.pointer()).operation).cast() }
    }

    #[expect(clippy::expect_used, reason = "a running task has a frame")]
    pub unsafe fn current() -> *mut Self {
        let task = super::current_task();
        // SAFETY: called only inside a represented root's running turn.
        unsafe { (*task).frame.as_mut().expect("represented task frame") }
    }
}

/// # Safety
/// The active task runs the represented root. Each entry supplies its area's
/// compiler-described size and each caller initializes its child's entry word.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_frame_record(context: *mut Context, size: u64) -> *mut u8 {
    let task = super::current_task();
    if task.is_null() {
        crate::run_stop::stop_static(b"FrameRecord");
    }
    let size =
        usize::try_from(size).unwrap_or_else(|_| crate::run_stop::stop_static(b"FrameRecord"));
    // SAFETY: the task owns the represented homes until completion or transfer.
    unsafe {
        let frame = (*task)
            .frame
            .get_or_insert_with(|| FrameRecord::new(&*context, size));
        #[cfg(debug_assertions)]
        debug_assert_eq!(frame.homes.size, size);
        frame.homes.block.base.as_ptr()
    }
}

/// # Safety
/// The running task owns this send and has no other unsettled operation.
pub unsafe fn hold_send(context: &Context, send: SendRec) -> *mut SendRec {
    unsafe {
        let frame = FrameRecord::current();
        debug_assert!((*frame).wait.is_none());
        (*frame).wait = Some(Held::Send(Pinned::new(context, send)));
        held_send()
    }
}

/// # Safety
/// The returning call resumes the same send it previously registered.
#[expect(clippy::unreachable, reason = "called only in that wait")]
pub unsafe fn held_send() -> *mut SendRec {
    unsafe {
        let Some(Held::Send(send)) = &(*FrameRecord::current()).wait else {
            unreachable!("active send")
        };
        send.pointer()
    }
}

/// # Safety
/// A resumed network call owns its existing state. A fresh call has no held wait.
#[expect(clippy::unreachable, reason = "called only in that wait")]
pub unsafe fn held_network(context: &Context, fresh: bool) -> *mut NetHome {
    unsafe {
        let frame = FrameRecord::current();
        if fresh {
            debug_assert!((*frame).wait.is_none());
            (*frame).wait = Some(Held::Net(Pinned::new(
                context,
                NetWait {
                    request: MaybeUninit::uninit(),
                    operation: MaybeUninit::uninit(),
                },
            )));
        }
        let Some(Held::Net(net)) = &(*frame).wait else {
            unreachable!("active network wait")
        };
        (&raw mut (*net.pointer()).request).cast()
    }
}

/// # Safety
/// All provider or settlement borrows ended before releasing this pinned state.
pub unsafe fn finish_wait() {
    unsafe { (*FrameRecord::current()).wait = None };
}
