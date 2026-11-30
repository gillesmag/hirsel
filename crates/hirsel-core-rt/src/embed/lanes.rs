//! Leased-stream lane records (`sdk/client/lanes.ts`).
use super::codec::{KeyedDone, Outcome, Refusal, StreamId};
use hirsel_core_ids::embed::EntryKind;
// ---------------------------------------------------------------------------
// Leased-stream lane records (`sdk/client/lanes.ts`)
// ---------------------------------------------------------------------------

/// One pending call on a leased stream lane.
#[derive(Clone, Debug)]
pub struct PendingLaneCall {
    pub p: u64,
    pub want: u32,
    pub deadline_ms: u32,
    pub args: Vec<u8>,
    pub inflight: bool,
    /// Host call id currently observing this lane, or `None` if abandoned.
    pub host_call: Option<u64>,
    /// Reserved host-client byte charge for this call (refunded on settle).
    pub charge: u64,
}

/// One leased store stream (`sdk/client/lanes.ts::Lane`).
#[derive(Clone, Debug)]
pub struct StreamLane {
    pub id: u32,
    pub stream: StreamId,
    pub next: u64,
    pub retired: bool,
    pub pending: Option<PendingLaneCall>,
}

impl StreamLane {
    pub fn new(id: u32, stream: StreamId) -> Self {
        Self {
            id,
            stream,
            next: 0,
            retired: false,
            pending: None,
        }
    }

    pub fn matches_done(&self, done: &KeyedDone) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.inflight && self.stream == done.stream && p.p == done.p)
    }

    /// Advance only when the runner stored a transact reply at this position.
    pub fn settle(&mut self, kind: EntryKind, outcome: &Outcome) -> Option<PendingLaneCall> {
        let pending = self.pending.take()?;
        let retire = matches!(outcome, Outcome::Refused(Refusal::HistoryUnavailable));
        let advance = kind == EntryKind::Transact
            && matches!(outcome, Outcome::Returned(_) | Outcome::Failed(_));
        if advance && pending.p != u64::MAX {
            self.next = pending.p + 1;
        }
        if retire || (advance && pending.p == u64::MAX) {
            self.retired = true;
        }
        Some(pending)
    }
}
