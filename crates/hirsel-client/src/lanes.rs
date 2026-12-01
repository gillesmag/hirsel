//! A leased stream: the position its next call takes, and when the stream is given up.
use crate::protocol::{Outcome, Refusal, StreamId};

#[derive(Clone, Debug)]
pub(crate) struct Lane {
    pub id: u64,
    pub stream: StreamId,
    pub position: u64,
    pub occupied: bool,
    /// The host named the stream, so its age never retires the lane.
    pub named: bool,
}

impl Lane {
    pub fn new(id: u64, stream: StreamId) -> Self {
        Self {
            id,
            stream,
            position: 0,
            occupied: false,
            named: false,
        }
    }

    /// Frees the lane after the reply at position `p` and reports whether the stream stays in
    /// use. `recorded` says the entry stores its replies, so only then does the position advance:
    /// compute and granted calls use it as a reply label only.
    pub fn settle(&mut self, p: u64, recorded: bool, outcome: &Outcome) -> bool {
        self.occupied = false;
        match outcome {
            Outcome::Refused(Refusal::RequestMismatch | Refusal::HistoryUnavailable) => false,
            Outcome::Refused(_) => true,
            _ if !recorded => true,
            _ if p == u64::MAX => false,
            _ => {
                self.position = p + 1;
                true
            }
        }
    }
}
