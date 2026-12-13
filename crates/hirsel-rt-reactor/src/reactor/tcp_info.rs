use super::*;
use crate::host::tcp_info::{TcpInfoError, tcp_info_fd};
use hirsel_core_net::tcp_options::TcpInfo;

impl Sockets {
    /// Query normalized `TcpInfo` for a live TCP socket (whole or split half) in this registry.
    ///
    /// Returns `Err(TcpInfoError::Unsupported)` for pipes, terminals, library receivers,
    /// Unix stream sockets, or keys that do not name a live socket slot.
    pub fn tcp_info(&self, key: u64) -> Result<TcpInfo, TcpInfoError> {
        let index = ((key >> 2) as u32) as usize;
        let generation = (key >> 34) as u32;
        let Some(slot) = self.slots.get(index) else {
            return Err(TcpInfoError::Unsupported);
        };
        if slot.generation != generation {
            return Err(TcpInfoError::Unsupported);
        }
        let Some(record) = slot.record.as_ref() else {
            return Err(TcpInfoError::Unsupported);
        };
        if !matches!(record.kind, DescriptorKind::Socket) {
            return Err(TcpInfoError::Unsupported);
        }
        tcp_info_fd(record.fd.as_raw_fd())
    }
}
