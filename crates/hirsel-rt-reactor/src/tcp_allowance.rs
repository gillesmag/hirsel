//! Process-wide TCP kernel buffer allowance (`host.tcp.kernel_bytes`) and per-socket state.
use hirsel_core_net::tcp_options::TcpOptions;
use std::{
    io,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub struct TcpKernelAllowance {
    limit: u64,
    left: AtomicU64,
    defaults: (u64, u64),
}

enum AllowanceRef {
    Static(&'static TcpKernelAllowance),
    Owned(Arc<TcpKernelAllowance>),
}

/// RAII reservation against a [`TcpKernelAllowance`]; refunds atomically on drop.
pub struct TcpKernelCharge {
    allowance: AllowanceRef,
    bytes: u64,
}

/// Per-socket TCP option metadata and kernel buffer charge stored on a reactor `Record`
/// and transferred atomically inside `SocketTransfer` across Units.
pub struct TcpSocketState {
    pub options: TcpOptions,
    pub inherited: bool,
    pub charge: Option<TcpKernelCharge>,
    /// Wrapping mod `2^32` committed TX byte cursor for Linux `SOF_TIMESTAMPING_OPT_ID`
    /// correlation (`seq = old_cursor.wrapping_add(committed as u32).wrapping_sub(1)`).
    pub tx_byte_cursor: u32,
    /// True once `SOF_TIMESTAMPING_OPT_ID` has been armed on a connected/accepted TX-stamped
    /// TCP socket, so `EPOLLERR` drains `MSG_ERRQUEUE` and checks `SO_ERROR`.
    pub tx_opt_id_armed: bool,
    /// Real socket error observed via `SO_ERROR` after draining `MSG_ERRQUEUE`.
    pub pending_error: Option<i32>,
}

impl TcpSocketState {
    pub const fn new(options: TcpOptions, charge: Option<TcpKernelCharge>) -> Self {
        Self {
            inherited: false,
            options,
            charge,
            tx_byte_cursor: 0,
            tx_opt_id_armed: false,
            pending_error: None,
        }
    }

    pub const fn new_accepted(options: TcpOptions, charge: Option<TcpKernelCharge>) -> Self {
        let tx_opt_id_armed = match options.stamps {
            Some(st) => st.mask.any_tx(),
            None => false,
        };
        Self {
            inherited: false,
            options,
            charge,
            tx_byte_cursor: 0,
            tx_opt_id_armed,
            pending_error: None,
        }
    }
}

impl TcpKernelAllowance {
    pub fn new(bytes: u64, default_recv: u64, default_send: u64) -> Self {
        Self {
            limit: bytes,
            left: AtomicU64::new(bytes),
            defaults: (default_recv, default_send),
        }
    }

    /// Process-wide allowance bound at the first successful native TCP open.
    /// Does not cache transient probe errors (such as `EMFILE`) so descriptor
    /// exhaustion cannot poison later opens.
    pub fn configured() -> io::Result<&'static Self> {
        static ALLOWANCE: OnceLock<TcpKernelAllowance> = OnceLock::new();
        if let Some(allowance) = ALLOWANCE.get() {
            return Ok(allowance);
        }
        let bytes = crate::tcp_settings()?.kernel_bytes;
        if bytes == 0 {
            return Ok(ALLOWANCE.get_or_init(|| Self::new(0, 1, 0)));
        }
        let (recv, send) = crate::host::tcp_queue_bytes()?;
        if recv.saturating_add(send) == 0 {
            return Err(io::Error::from_raw_os_error(libc::ENOBUFS));
        }
        Ok(ALLOWANCE.get_or_init(|| Self::new(bytes, recv, send)))
    }

    fn try_reserve(&self, recv_bytes: u32, send_bytes: u32) -> Option<u64> {
        let recv = if recv_bytes == 0 {
            self.defaults.0
        } else {
            u64::from(recv_bytes)
        };
        let send = if send_bytes == 0 {
            self.defaults.1
        } else {
            u64::from(send_bytes)
        };
        if recv > self.limit || send > self.limit {
            return None;
        }
        let needed = recv.checked_add(send)?;
        self.left
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(needed)
            })
            .ok()?;
        Some(needed)
    }

    pub fn reserve(&'static self, recv_bytes: u32, send_bytes: u32) -> Option<TcpKernelCharge> {
        let bytes = self.try_reserve(recv_bytes, send_bytes)?;
        Some(TcpKernelCharge {
            allowance: AllowanceRef::Static(self),
            bytes,
        })
    }

    pub fn reserve_arc(
        this: &Arc<Self>,
        recv_bytes: u32,
        send_bytes: u32,
    ) -> Option<TcpKernelCharge> {
        let bytes = this.try_reserve(recv_bytes, send_bytes)?;
        Some(TcpKernelCharge {
            allowance: AllowanceRef::Owned(Arc::clone(this)),
            bytes,
        })
    }

    pub fn available(&self) -> u64 {
        self.left.load(Ordering::Relaxed)
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }

    pub fn defaults(&self) -> (u64, u64) {
        self.defaults
    }
}

impl TcpKernelCharge {
    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for TcpKernelCharge {
    fn drop(&mut self) {
        let allowance = match &self.allowance {
            AllowanceRef::Static(a) => *a,
            AllowanceRef::Owned(a) => a.as_ref(),
        };
        allowance.left.fetch_add(self.bytes, Ordering::Relaxed);
    }
}
