use super::{Commit, Outcome};

/// Where a stream's zero-copy sends go: the socket's io_uring poller and
/// the registration tag its send completions ready.
pub(crate) type ZeroCopy = Option<(std::sync::Arc<hirsel_rt_reactor::Poller>, u64)>;

/// Only a ready TLS session enters the socket registry.
pub trait SecureStream: Send + Commit {
    /// Negotiated metadata is available on an authenticated OS TLS session.
    fn peer_evidence(&self) -> Option<&hirsel_tls::PeerEvidence> {
        None
    }
    fn receive(&mut self, fd: i32, plaintext: &mut [u8]) -> Option<Outcome>;
    /// RECV_READY: Some once the next receive has plaintext, end of stream
    /// or an error to report, None while it would wait.
    fn ready(&mut self, fd: i32) -> Option<Outcome>;
    /// `zc` is the ring and writer tag for zero-copy sends on `fd`, when its
    /// poller sends zero-copy; a stream that can uses it while it has nothing
    /// queued, and keeps its choice until then.
    fn send(&mut self, fd: i32, zc: ZeroCopy, prefix: &[u8], tail: &[u8]) -> Option<Outcome>;
    /// The send waiting on this stream was abandoned: hand back any send
    /// the kernel still holds, keeping its bytes for the next send.
    fn cancel_send(&mut self) {}
    fn shutdown(&mut self, fd: i32);
}
