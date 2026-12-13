use super::Sockets;
use crate::TcpSocketState;
use hirsel_core_net::tcp_options::{RxStamp, TcpOptions, TimestampDomain};
use std::{
    io,
    os::fd::{AsRawFd, OwnedFd},
    sync::Arc,
};

pub(crate) mod stamps;

impl Sockets {
    pub fn set_tcp_state(&mut self, key: u64, state: TcpSocketState) {
        self.record_mut(key).tcp = Some(state);
    }

    pub fn tcp_options(&self, key: u64) -> Option<TcpOptions> {
        self.record(key).tcp.as_ref().map(|state| state.options)
    }

    pub fn tcp_options_mut(&mut self, key: u64) -> Option<&mut TcpOptions> {
        self.record_mut(key)
            .tcp
            .as_mut()
            .map(|state| &mut state.options)
    }

    pub fn has_tcp_stamps(&self, key: u64) -> bool {
        self.record(key)
            .tcp
            .as_ref()
            .is_some_and(|state| state.options.stamps.is_some())
    }

    pub fn mark_tx_opt_id_armed(&mut self, key: u64) {
        if let Some(state) = self.record_mut(key).tcp.as_mut() {
            state.tx_opt_id_armed = true;
        }
    }

    pub fn advance_tx_cursor(&mut self, key: u64, committed: usize) -> u32 {
        let Some(state) = self.record_mut(key).tcp.as_mut() else {
            return 0;
        };
        if committed == 0 {
            return state.tx_byte_cursor;
        }
        let next = state.tx_byte_cursor.wrapping_add(committed as u32);
        state.tx_byte_cursor = next;
        next.wrapping_sub(1)
    }

    pub fn take_pending_error(&mut self, key: u64) -> Option<i32> {
        self.record_mut(key)
            .tcp
            .as_mut()
            .and_then(|state| state.pending_error.take())
    }

    pub fn recv_stamped(
        &mut self,
        key: u64,
        out: &mut [u8],
        domain: TimestampDomain,
    ) -> Result<(usize, Option<RxStamp>), i32> {
        let fd = self.record(key).fd.as_raw_fd();
        loop {
            match stamps::recv_stamped_fd(fd, out, domain, 0) {
                Err(libc::EINTR) => continue,
                Ok((0, None)) => {
                    if let Some(errno) = self.take_pending_error(key) {
                        return Err(errno);
                    }
                    return Ok((0, None));
                }
                Err(libc::EAGAIN) => {
                    if let Some(errno) = self.take_pending_error(key) {
                        return Err(errno);
                    }
                    return Err(libc::EAGAIN);
                }
                other => return other,
            }
        }
    }

    pub fn tcp_charge_bytes(&self, key: u64) -> Option<u64> {
        self.record(key)
            .tcp
            .as_ref()
            .and_then(|state| state.charge.as_ref())
            .map(crate::TcpKernelCharge::bytes)
    }
}

impl Sockets {
    /// A staged endpoint remains in its linear batch. Suspending it removes
    /// poll interest while keeping its slot and charge reserved for rollback.
    /// The next arm or shared receive registers it again on demand.
    pub fn handover(
        &mut self,
        key: u64,
        suspend: bool,
    ) -> io::Result<(Arc<OwnedFd>, hirsel_core_net::tcp_options::TcpOptions, bool)> {
        let invalid = || io::Error::from_raw_os_error(libc::EINVAL);
        let index = ((key >> 2) as u32) as usize;
        let slot = self.slots.get(index).ok_or_else(invalid)?;
        let record = slot.record.as_ref().ok_or_else(invalid)?;
        let state = record.tcp.as_ref().ok_or_else(invalid)?;
        if key & 3 != 0
            || record.owners != 1
            || record.waiters != [None; 2]
            || record.shared.is_some()
            || record.lent.is_some()
            || record.reset
            || state.inherited
            || state.pending_error.is_some()
            || state.tx_opt_id_armed
            || state.options.stamps.is_some_and(|s| s.mask.any_tx())
        {
            return Err(invalid());
        }
        let info = (record.fd.clone(), state.options, record.abandoned);
        if suspend && record.registered {
            let tag = Self::registration_tag(self.shared_unit(), index, slot.generation);
            self.unregister(record, tag, false)?;
            let record = self.record_mut(key);
            record.registered = false;
            record.read_drained = false;
        }
        Ok(info)
    }
}

#[cfg(test)]
#[test]
fn handover_refuses_inherited_and_tx_stamped_descriptors_intact() {
    use crate::TcpSocketState;
    use hirsel_core_net::tcp_options::*;
    let mut sockets = Sockets::default();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let _peer = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    let key = sockets.insert(stream.into()).unwrap();
    let fd = sockets.fd(key);
    let mut state = TcpSocketState::new(TcpOptions::default(), None);
    state.inherited = true;
    sockets.set_tcp_state(key, state);
    assert!(sockets.handover(key, true).is_err());
    let stamps = TimestampConfig {
        domain: TimestampDomain::Software,
        mask: TimestampMask {
            tx_ack: true,
            ..Default::default()
        },
    };
    sockets.set_tcp_state(
        key,
        TcpSocketState::new(
            TcpOptions {
                stamps: Some(stamps),
                ..Default::default()
            },
            None,
        ),
    );
    assert!(sockets.handover(key, true).is_err());
    assert_eq!(sockets.fd(key), fd);
    sockets.set_tcp_state(key, TcpSocketState::new(TcpOptions::default(), None));
    assert!(sockets.handover(key, true).is_ok());
    sockets.release(key);
}
