//! Native readiness and poller-owned socket and datagram transport.

#[cfg(test)]
use hirsel_test_platform::loopback;
#[cfg(test)]
hirsel_guard::install!();

mod host;
mod reactor;
pub mod ready;
pub mod udp;

pub use reactor::{
    Choice, Fallback, FileEntry, FileRequest, Here, LibraryInputSocket, Poller, RESERVED_UNIT,
    Reactor, ReactorPlan, SEND_ZC_ENV, SHARED_UNIT_SHIFT, SharedSent, SharedTaken, SlotPollers,
    SocketSend, SocketTransfer, Sockets, TerminalMaster, TlsSettingFailure, TlsSettings,
    TlsSettingsError, TxSlot, TxState, UdpBackend, UdpMember, UdpSettings, file_ring, imds_ttl_s,
    reactor, slot_pollers, slot_readiness_pollers, udp_backend, udp_settings,
};

static XSTATS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub fn set_embedded_diagnostics() {
    let _ = XSTATS.set(false);
}

/// Whether the process opted into collecting reactor and scheduler diagnostics.
#[inline]
pub fn xstats_enabled() -> bool {
    *XSTATS.get_or_init(|| std::env::var_os("HIRSEL_XSTATS").is_some())
}

/// Kernel waits made by run reactors with `HIRSEL_XSTATS` set.
pub static EPOLL_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[inline]
fn note_poll_wait() {
    if xstats_enabled() {
        EPOLL_WAITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}
