//! Generation handles and admission for brief host operations.
use super::{
    abi::*,
    account::PipeAccount,
    dial::{Transport, TransportCmd},
    launch::LaunchedPlace,
    pipe::{End, Pipe},
};
use std::{
    collections::HashMap,
    sync::{Arc, Condvar, Mutex, OnceLock},
};

/// The registry lock admits short host operations while the slot is Running.
/// Stop first removes the slot, then waits for the admitted operations to finish.
#[derive(Default)]
pub(super) struct AdmissionBarrier {
    active: Mutex<usize>,
    drained: Condvar,
}

impl AdmissionBarrier {
    fn enter(self: &Arc<Self>) -> AdmissionGuard {
        *self
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        AdmissionGuard(self.clone())
    }

    pub(super) fn drain(&self) {
        drop(
            self.drained
                .wait_while(
                    self.active
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                    |count| *count != 0,
                )
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }
}

pub(super) struct AdmissionGuard(Arc<AdmissionBarrier>);

impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        let mut active = self
            .0
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *active -= 1;
        if *active == 0 {
            self.0.drained.notify_all();
        }
    }
}

#[derive(Default)]
pub(super) struct Sessions {
    next: u64,
    pipes: HashMap<u64, Arc<Pipe>>,
    end: Option<End>,
}

pub(super) struct Generation {
    pub id: u64,
    pub barrier: Arc<AdmissionBarrier>,
    pub account: Arc<PipeAccount>,
    pub max: usize,
    pub transport: Arc<Transport>,
    pub place: LaunchedPlace,
    pub sessions: Mutex<Sessions>,
}

impl Generation {
    pub fn dial(&self, credential: Vec<u8>) -> Result<u64, HirselStatus> {
        let mut table = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.end.is_some() {
            return Err(HIRSEL_ENDED);
        }
        let lease = self.account.reserve().ok_or(HIRSEL_FULL)?;
        let pipe = Arc::new(Pipe::new(self.max, lease));
        let sid = table.next.checked_add(1).ok_or(HIRSEL_FULL)?;
        table.pipes.try_reserve(1).map_err(|_| HIRSEL_HOST_MEMORY)?;
        if !self.transport.send_cmd(TransportCmd::Dial {
            session: sid,
            pipe: pipe.clone(),
            credential,
        }) {
            return Err(HIRSEL_STOPPED);
        }
        table.next = sid;
        table.pipes.insert(sid, pipe);
        Ok(sid)
    }

    pub fn pipe(&self, id: u64) -> Option<Arc<Pipe>> {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pipes
            .get(&id)
            .cloned()
    }

    pub fn hangup(&self, sid: u64) -> HirselStatus {
        let mut table = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(pipe) = table.pipes.remove(&sid) else {
            return HIRSEL_STOPPED;
        };
        pipe.end(End::new(HIRSEL_END_HANGUP, 1000), true);
        self.transport
            .send_cmd(TransportCmd::CloseSession { session: sid });
        HIRSEL_OK
    }

    pub fn ended(&self, end: End) {
        let mut table = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.end.is_none() {
            for pipe in table.pipes.values() {
                pipe.end(end.clone(), true);
            }
            table.end = Some(end);
        }
    }
}

#[derive(Default)]
enum Slot {
    #[default]
    Stopped,
    Starting,
    Running(Arc<Generation>),
    Stopping,
}

#[derive(Default)]
struct Registry {
    sequence: u64,
    slot: Slot,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

pub(super) fn reserve_start() -> Option<u64> {
    let mut r = registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !matches!(r.slot, Slot::Stopped) {
        return None;
    }
    r.sequence = r.sequence.checked_add(1)?;
    r.slot = Slot::Starting;
    Some(r.sequence)
}

pub(super) fn stopped() {
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .slot = Slot::Stopped;
}
pub(super) fn publish(g: Arc<Generation>) {
    registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .slot = Slot::Running(g);
}

pub(super) fn admit(id: u64) -> Option<(Arc<Generation>, AdmissionGuard)> {
    let r = registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Slot::Running(g) = &r.slot else {
        return None;
    };
    if g.id != id {
        return None;
    }
    Some((g.clone(), g.barrier.enter()))
}

pub(super) fn stop(id: u64, out: &mut Output<'_>) -> HirselStatus {
    let g = {
        let mut r = registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Slot::Running(g) = &r.slot else {
            return HIRSEL_STOPPED;
        };
        if g.id != id {
            return HIRSEL_STOPPED;
        }
        let mut table = g
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let end = table
            .end
            .clone()
            .unwrap_or_else(|| End::new(HIRSEL_END_STOPPED, 1000));
        let status = end.copy(out);
        if status != HIRSEL_ENDED {
            return status;
        }
        table.end = Some(end.clone());
        for pipe in table.pipes.values() {
            pipe.end(end.clone(), true);
        }
        drop(table);
        let owned = g.clone();
        r.slot = Slot::Stopping;
        owned
    };
    g.barrier.drain();
    g.transport.shutdown_and_join();
    g.place.stop_gracefully_and_join();
    drop(g);
    stopped();
    HIRSEL_OK
}
