//! Native UDP transport and poller turn accounting.

use std::io;

pub(crate) use hirsel_core_net::udp::{
    FULL_SLOT_BYTES, HEADER_BYTES, MAX_UDP_BATCH, Options, Steer, TxPacket, UdpRules,
};

pub(crate) mod measure;
mod members;
mod receive;
mod send;
mod socket;
pub use members::{MemberProducer, MemberReader, WriterList, member_queue};
pub use receive::{Captured, ReceivePool};
pub use send::Window;
pub use socket::Socket;

/// Work remaining for all UDP sources on one poller turn.
pub struct TurnBudget {
    datagrams: usize,
    bytes: usize,
}

impl Default for TurnBudget {
    fn default() -> Self {
        crate::reactor::default_udp_budget()
    }
}

impl TurnBudget {
    pub(crate) fn new(datagrams: u32, bytes: u32) -> Self {
        Self {
            datagrams: datagrams as usize,
            bytes: bytes as usize,
        }
    }

    pub(crate) fn paused() -> Self {
        Self {
            datagrams: 0,
            bytes: 0,
        }
    }

    /// Datagrams one receive may capture: each could fill a slot's payload room. Capture
    /// charges nothing; a datagram's bytes are charged once, when [`Self::dispatch`] hands
    /// it on, whether it was captured this turn or carried over from an earlier one.
    pub fn read_limit(&self, free: usize, options: Options) -> usize {
        free.min(self.datagrams)
            .min(self.bytes / options.payload_room())
    }

    pub fn dispatch(&mut self, copied_bytes: usize) -> bool {
        if self.datagrams == 0 || copied_bytes > self.bytes {
            return false;
        }
        self.datagrams -= 1;
        self.bytes -= copied_bytes;
        true
    }

    pub(crate) fn has_datagrams(&self) -> bool {
        self.datagrams != 0
    }
}

/// Receive storage of `words` elements, every page resident before the socket's first read.
/// A first receive into untouched storage takes one fault per page inside the kernel copy;
/// at 1M datagrams/s that held the reader on its CPU for ~250 µs, past what the socket's
/// default queue holds, and dropped a GSO train. The volatile writes keep the allocation
/// from staying a lazily mapped zero region.
fn resident<T>(words: usize, fill: impl FnMut() -> T) -> io::Result<Box<[T]>> {
    const PAGE: usize = 4096;
    let mut storage = Vec::new();
    storage
        .try_reserve_exact(words)
        .map_err(|_| socket_error(libc::ENOMEM))?;
    storage.resize_with(words, fill);
    let mut storage = storage.into_boxed_slice();
    let base = storage.as_mut_ptr().cast::<u8>();
    for offset in (0..words * size_of::<T>()).step_by(PAGE) {
        // SAFETY: the offset is inside this exclusively owned allocation, and every
        // element type stored here accepts any byte value.
        unsafe { base.add(offset).write_volatile(0) };
    }
    Ok(storage)
}

fn socket_error(code: i32) -> io::Error {
    io::Error::from_raw_os_error(code)
}
