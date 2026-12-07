//! Socket custody carried by an item or by its waiting sender.
pub type CrossingSockets = std::sync::Arc<dyn SocketTransfer>;

pub trait SocketTransfer: Send + Sync {
    /// # Safety
    /// The destination unit owns the host registry whose socket prefix is supplied.
    unsafe fn take(&self, registry: *mut hirsel_rt_reactor::Sockets);
    /// # Safety
    /// The caller owns both the destination registry and the item receiving these keys.
    unsafe fn keys(&self, registry: *mut hirsel_rt_reactor::Sockets) -> Vec<u64>;
    fn discard(&self) -> Vec<u64>;
    #[cfg(feature = "record")]
    fn visit_snapshot(&self, key: u64, visit: &mut VisitSnapshot<'_>);
}

/// A recorder can bind a captured socket to its receiving cell, generation and ordinal.
#[cfg(feature = "record")]
pub type VisitSnapshot<'a> = dyn FnMut(u64, Snapshot) -> Option<(usize, u32, usize)> + 'a;

/// A TCP socket's (tag 2) or listener's (tag 3) snapshot, as its own stream
/// proves it.
#[derive(Clone, Copy)]
#[cfg(feature = "record")]
pub enum Snapshot {
    /// A socket: whether an ACCEPT delivered it (else a CONNECT made it),
    /// the peer address that operation named, the local port of the
    /// listener that accepted it (0 for a connected socket), and the state
    /// its own receives showed. Bit 0: a receive with room delivered no
    /// bytes. Bit 1: an operation on it failed with a reset.
    Stream {
        accepted: bool,
        address: [u8; 19],
        local: u16,
        state: u8,
    },
    /// A listener: the address its LISTEN bound.
    Listener { address: [u8; 19] },
}
