//! Frame Pipe controls for the Apple qualification gate (`embed-gate` builds only).
//!
//! Shipped archives are built without the feature and contain none of these symbols.
//! Each control acts on one admitted session and returns STOPPED for a stale handle. The
//! controls take the session's two handle fields as plain arguments, so the gate's bridging
//! header declares them without the shipped header's types.
use super::{
    abi::*,
    dial::TransportCmd,
    pipe::Pipe,
    registry::{self, Generation},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Bytes one session holds outside the caller's buffers, by allocation capacity.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct HirselGateBytes {
    /// The per-pipe charge the dial reserved from `client_bytes`.
    pub charge: u64,
    /// Bytes held at the last I/O step: chunk, decoder, outbound queue and staged head.
    pub held: u64,
    /// Highest `held` since dial or the last reset.
    pub peak: u64,
}

#[derive(Default)]
pub(super) struct PipeGate {
    pause_empty_recv: AtomicBool,
    reads_closed: AtomicBool,
    bytes: Mutex<(u64, u64)>,
}

impl PipeGate {
    /// Consumes an armed pause. The caller then parks until the sequence moves.
    pub fn take_pause(&self) -> bool {
        self.pause_empty_recv.swap(false, Ordering::AcqRel)
    }

    pub fn reads_closed(&self) -> bool {
        self.reads_closed.load(Ordering::Acquire)
    }

    /// Records the I/O thread's holdings for one session after a step.
    pub fn observe(&self, held: u64) {
        let mut bytes = self
            .bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *bytes = (held, bytes.1.max(held));
    }
}

fn with_pipe(
    generation: u64,
    session: u64,
    f: impl FnOnce(&Generation, &Arc<Pipe>) -> HirselStatus,
) -> HirselStatus {
    let Some((g, _guard)) = registry::admit(generation) else {
        return HIRSEL_STOPPED;
    };
    let Some(pipe) = g.pipe(session) else {
        return HIRSEL_STOPPED;
    };
    f(&g, &pipe)
}

/// Arms one pause: the next `recv` that finds the pipe empty decides AGAIN, then parks
/// until the sequence advances before it returns. A frame staged in that gap lands between
/// the host's empty receive and its `wait`, so the wait/register edge is taken every time.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_embed_gate_pause_empty_recv(
    generation: u64,
    session: u64,
) -> HirselStatus {
    with_pipe(generation, session, |_, pipe| {
        pipe.gate.pause_empty_recv.store(true, Ordering::Release);
        HIRSEL_OK
    })
}

/// Closes (`open == 0`) or opens the session's reads from the Place. While closed, the I/O
/// thread leaves Place bytes in the dial inbox, so the Place meets a slow reader.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_embed_gate_reads(
    generation: u64,
    session: u64,
    open: u32,
) -> HirselStatus {
    with_pipe(generation, session, |g, pipe| {
        pipe.gate.reads_closed.store(open == 0, Ordering::Release);
        if open == 0 || g.transport.send_cmd(TransportCmd::Drive { session }) {
            HIRSEL_OK
        } else {
            HIRSEL_STOPPED
        }
    })
}

/// Copies the session's byte accounting. `reset != 0` restarts the peak at the current level.
///
/// # Safety
/// `out` must point to writable storage for one `HirselGateBytes`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_gate_bytes(
    generation: u64,
    session: u64,
    reset: u32,
    out: *mut HirselGateBytes,
) -> HirselStatus {
    let Some(out) = (unsafe { out.as_mut() }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    with_pipe(generation, session, |g, pipe| {
        let mut bytes = pipe
            .gate
            .bytes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if reset != 0 {
            bytes.1 = bytes.0;
        }
        *out = HirselGateBytes {
            charge: g.account.charge(),
            held: bytes.0,
            peak: bytes.1,
        };
        HIRSEL_OK
    })
}

/// Feeds `bytes` to the session's decoder as if the Place had sent them, after any input
/// already read. Malformed framing ends the session with the decoder's protocol record.
///
/// # Safety
/// `ptr` must be readable for `len` bytes for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_embed_gate_inject(
    generation: u64,
    session: u64,
    ptr: *const u8,
    len: usize,
) -> HirselStatus {
    let Ok(bytes) = (unsafe { HirselBytes { ptr, len }.as_slice() }) else {
        return HIRSEL_ABI_MISMATCH;
    };
    with_pipe(generation, session, |g, _| {
        let cmd = TransportCmd::Inject {
            session,
            bytes: bytes.to_vec(),
        };
        if g.transport.send_cmd(cmd) {
            HIRSEL_OK
        } else {
            HIRSEL_STOPPED
        }
    })
}
