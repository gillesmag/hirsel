//! Host and I/O thread rendezvous. Each direction has a single data slot.
use super::{
    abi::*,
    account::PipeLease,
    dial::{Transport, TransportCmd},
    ws,
};
use std::{
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

#[derive(Clone)]
pub(super) struct End {
    pub cause: u32,
    pub code: u32,
    pub reason: Option<Arc<[u8]>>,
}

impl End {
    pub fn new(cause: u32, code: u32) -> Self {
        Self {
            cause,
            code,
            reason: None,
        }
    }

    pub fn copy(&self, into: &mut Output<'_>) -> HirselStatus {
        into.write(
            &[
                &self.cause.to_le_bytes(),
                &self.code.to_le_bytes(),
                self.reason.as_deref().unwrap_or_default(),
            ],
            HIRSEL_ENDED,
        )
    }
}

struct State {
    seq: u64,
    sending: bool,
    write_closed: bool,
    connected: bool,
    head: Option<Vec<u8>>,
    end: Option<End>,
}

impl State {
    fn ready(&self) -> u32 {
        let mut bits = if self.connected { HIRSEL_READY_OPEN } else { 0 };
        if self.head.is_some() {
            bits |= HIRSEL_READY_RECV;
        }
        if self.end.is_some() {
            bits |= HIRSEL_READY_END;
        } else if !self.sending && !self.write_closed {
            bits |= HIRSEL_READY_SEND;
        }
        bits
    }
}

pub(super) struct Pipe {
    pub max: usize,
    state: Mutex<State>,
    cv: Condvar,
    _charge: PipeLease,
    #[cfg(feature = "embed-gate")]
    pub gate: super::gate::PipeGate,
}

impl Pipe {
    pub fn new(max: usize, charge: PipeLease) -> Self {
        Self {
            max,
            state: Mutex::new(State {
                seq: 1,
                sending: false,
                write_closed: false,
                connected: false,
                head: None,
                end: None,
            }),
            cv: Condvar::new(),
            _charge: charge,
            #[cfg(feature = "embed-gate")]
            gate: Default::default(),
        }
    }

    pub fn send(&self, sid: u64, transport: &Transport, input: &[u8]) -> HirselStatus {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.end.is_some() || state.write_closed {
            return HIRSEL_ENDED;
        }
        if input.len() > self.max {
            return HIRSEL_TOO_LARGE;
        }
        if state.sending {
            return HIRSEL_AGAIN;
        }
        let Ok(bytes) = ws::encode(ws::OP_BINARY, input) else {
            return HIRSEL_HOST_MEMORY;
        };
        if !transport.send_cmd(TransportCmd::SendBytes {
            session: sid,
            bytes,
        }) {
            return HIRSEL_STOPPED;
        }
        state.sending = true;
        HIRSEL_OK
    }

    pub fn connected(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.connected = true;
        state.seq += 1;
        self.cv.notify_all();
    }

    pub fn sent(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.sending = false;
        state.seq += 1;
        self.cv.notify_all();
    }

    pub fn close_writer(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.write_closed = true;
        state.seq += 1;
        self.cv.notify_all();
    }

    pub fn stage(&self, bytes: Vec<u8>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.end.is_none() {
            debug_assert!(state.head.is_none());
            state.head = Some(bytes);
            state.seq += 1;
            self.cv.notify_all();
        }
    }

    pub fn end(&self, end: End, discard: bool) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if discard {
            state.head = None;
        }
        if state.end.is_none() {
            state.end = Some(end);
            state.seq += 1;
            self.cv.notify_all();
        }
    }

    pub fn recv(&self, sid: u64, transport: &Transport, out: &mut Output<'_>) -> HirselStatus {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(head) = &state.head {
            let status = out.write(&[head], HIRSEL_OK);
            if status == HIRSEL_OK {
                state.head = None;
                transport.send_cmd(TransportCmd::ResumeRead { session: sid });
            }
            return status;
        }
        let status = state.end.as_ref().map_or(HIRSEL_AGAIN, |end| end.copy(out));
        #[cfg(feature = "embed-gate")]
        if status == HIRSEL_AGAIN && self.gate.take_pause() {
            let seq = state.seq;
            drop(
                self.cv
                    .wait_while(state, |s| s.seq == seq)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
        status
    }

    /// Whether the gate holds this session's reads from the Place.
    pub fn reads_closed(&self) -> bool {
        #[cfg(feature = "embed-gate")]
        return self.gate.reads_closed();
        #[cfg(not(feature = "embed-gate"))]
        false
    }

    #[cfg(feature = "embed-gate")]
    pub fn staged_capacity(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .head
            .as_ref()
            .map_or(0, |h| h.capacity() as u64)
    }

    pub fn wait(&self, after: u64, interests: u32, ms: u32) -> (HirselStatus, u64, u32) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (state, timeout) = self
            .cv
            .wait_timeout_while(state, Duration::from_millis(ms.into()), |s| {
                s.seq == after
                    && !(s.write_closed && interests & HIRSEL_READY_SEND != 0)
                    && s.ready() & (interests | HIRSEL_READY_END) == 0
            })
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let status =
            if state.end.is_some() || (state.write_closed && interests & HIRSEL_READY_SEND != 0) {
                HIRSEL_ENDED
            } else if timeout.timed_out() {
                HIRSEL_TIMEOUT
            } else {
                HIRSEL_OK
            };
        (status, state.seq, state.ready())
    }
}
