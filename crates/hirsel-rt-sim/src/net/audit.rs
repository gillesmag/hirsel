//! An independent per-byte FIFO, indexed by the sending endpoint. Unlike
//! landed_stamps it does not coalesce segments or split chunks on short reads.
use super::*;

pub(super) struct StreamAudit {
    bytes: VecDeque<u8>,
    arrival: VecDeque<u64>,
}

impl StreamAudit {
    pub(super) fn from_pipe(pipe: &SimTcpStream) -> Self {
        Self {
            bytes: pipe.outgoing.clone(),
            arrival: stamps(pipe).collect(),
        }
    }

    pub(super) fn sent(&mut self, prefix: &[u8], tail: &[u8], count: usize) {
        self.bytes.extend(prefix.iter().chain(tail).take(count));
    }

    pub(super) fn landed(&mut self, count: usize, at: u64) {
        self.arrival.extend(std::iter::repeat_n(at, count));
    }

    pub(super) fn read(&mut self, bytes: &[u8], at: u64) {
        assert!(self.bytes.drain(..bytes.len()).eq(bytes.iter().copied()));
        assert_eq!(self.arrival.drain(..bytes.len()).next_back(), Some(at));
    }
}

fn stamps(pipe: &SimTcpStream) -> impl Iterator<Item = u64> + '_ {
    pipe.landed_stamps
        .iter()
        .flat_map(|&(n, t)| std::iter::repeat_n(t, n))
}

impl WorldSimNet {
    pub(crate) fn check_streams(&self) {
        for (id, audit) in &self.audit {
            let SimTcpEndpoint::Stream(s) = &self.sockets[id] else {
                panic!("handover stream became listener")
            };
            assert_eq!(s.outgoing, audit.bytes, "out-of-order TCP stream {id:?}");
            assert!(
                stamps(s).eq(audit.arrival.iter().copied()),
                "RX timestamp changed on {id:?}"
            );
        }
    }
}
