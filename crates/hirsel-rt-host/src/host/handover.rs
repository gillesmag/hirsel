//! NET-21. The private control stream and request are process-wide. The
//! language owns the staged list, including its charged state buffers, until
//! the decision. At Commit it drops that list before acknowledging the fence.
use hirsel_core_net::handover_wire::{Frame::*, *};
use hirsel_core_net::{GrantRule, tcp_options::SocketCeiling};
use hirsel_rt_reactor::TcpSocketState;
use std::{
    io,
    net::SocketAddr,
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub mod abi;
mod verify;
mod wait;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Error {
    RecordingUnsupported = 1,
    Unsupported,
    AlreadyClaimed,
    UnsupportedSocket,
    LimitExceeded,
    StaleRequest,
    Denied,
    Exhausted,
    OptionUnsupported,
    VersionMismatch,
    BrokerLost,
    TimedOut,
    Aborted,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut => Self::TimedOut,
            io::ErrorKind::Interrupted => Self::Aborted,
            _ => Self::BrokerLost,
        }
    }
}

static LAUNCH_RECORDING: AtomicBool = AtomicBool::new(false);
static CLIENT: Mutex<Client> = Mutex::new(Client::cold());

pub fn launch_recording() {
    LAUNCH_RECORDING.store(true, Ordering::Release);
}

pub(crate) fn bootstrap(stream: UnixStream, claim: bool) -> io::Result<()> {
    if LAUNCH_RECORDING.load(Ordering::Acquire) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    *CLIENT.lock().map_err(|_| io::ErrorKind::BrokenPipe)? = Client::connect(stream, claim)?;
    Ok(())
}

pub struct Pending {
    pub fd: OwnedFd,
    pub tcp: TcpSocketState,
    pub meta: HandoverSocketMeta,
    pub local: SocketAddr,
    pub peer: Option<SocketAddr>,
    pub state: Vec<u8>,
}

pub struct Staged {
    pub fd: Arc<OwnedFd>,
    pub meta: HandoverSocketMeta,
    pub state: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Request {
    pub id: u64,
    pub deadline_ms: u64,
    pub max_sockets: u32,
    pub max_socket_state_bytes: u32,
    pub max_total_state_bytes: u64,
}

pub enum Decision {
    Committed,
    Rollback(u8, String),
}

#[derive(Default)]
struct HandoverEscrow {
    outgoing: Vec<Staged>,
    incoming: Vec<Option<Pending>>,
    pending_id: Option<u64>,
}

pub struct Client {
    wire: Option<Channel>,
    incoming: bool,
    // ChildHello consents to one role: this claim, or exporting while serving.
    // Activation ends the claim role, so a later export needs a fresh hello.
    hello: bool,
    claimed: bool,
    active: Option<Request>,
    begun: bool,
    escrow: Option<Box<HandoverEscrow>>,
}

impl Client {
    pub const fn cold() -> Self {
        Self {
            wire: None,
            incoming: false,
            hello: false,
            claimed: false,
            active: None,
            begun: false,
            escrow: None,
        }
    }

    pub fn connect(stream: UnixStream, incoming: bool) -> io::Result<Self> {
        Ok(Self {
            wire: Some(Channel::new(stream)?),
            incoming,
            ..Self::cold()
        })
    }

    fn broker(&mut self) -> Result<&mut Channel, Error> {
        if LAUNCH_RECORDING.load(Ordering::Acquire) {
            return Err(Error::RecordingUnsupported);
        }
        self.wire.as_mut().ok_or(Error::Unsupported)
    }

    fn participate(&mut self) -> Result<(), Error> {
        if !std::mem::replace(&mut self.hello, true) {
            self.broker()?.send(
                &ChildHello {
                    wire_version: HANDOVER_WIRE_V1,
                    tcp_option_layout_version: TCP_OPTION_LAYOUT_V1,
                    fd_headroom: fd_headroom(64),
                },
                None,
                Channel::deadline(Instant::now() + Duration::from_secs(2)),
            )?;
        }
        Ok(())
    }

    pub fn wait_request(
        &mut self,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> Result<Request, Error> {
        if self.active.is_some() || self.incoming {
            return Err(Error::StaleRequest);
        }
        if LAUNCH_RECORDING.load(Ordering::Acquire) || self.wire.is_none() {
            loop {
                check()?;
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.participate()?;
        let (frame, _) = self.broker()?.receive(check)?;
        self.accept_request(frame)
    }

    fn accept_request(&mut self, frame: Frame) -> Result<Request, Error> {
        let HandoverRequest {
            id,
            deadline_ms,
            max_sockets,
            max_socket_state_bytes,
            max_total_state_bytes,
        } = frame
        else {
            return Err(Error::BrokerLost);
        };
        if id == 0
            || max_sockets > MAX_SOCKETS
            || max_socket_state_bytes > MAX_SOCKET_STATE
            || max_total_state_bytes > MAX_TOTAL_STATE
        {
            return Err(Error::LimitExceeded);
        }
        let request = Request {
            id,
            deadline_ms,
            max_sockets,
            max_socket_state_bytes,
            max_total_state_bytes,
        };
        self.active = Some(request);
        Ok(request)
    }

    pub fn begin(&mut self, id: u64) -> Result<Request, Error> {
        self.broker()?;
        let req = self
            .active
            .filter(|r| r.id == id && !self.begun)
            .ok_or(Error::StaleRequest)?;
        self.begun = true;
        self.escrow = Some(Box::default());
        Ok(req)
    }

    pub fn decline(&mut self, id: u64, reason: String) -> Result<(), Error> {
        self.broker()?;
        self.active
            .filter(|r| r.id == id)
            .ok_or(Error::StaleRequest)?;
        self.active = None;
        self.escrow = None;
        self.begun = false;
        self.broker()?.send(
            &OfferDecline { id, reason },
            None,
            Channel::deadline(Instant::now() + Duration::from_secs(2)),
        )?;
        Ok(())
    }

    pub fn commit(
        &mut self,
        id: u64,
        items: Vec<Staged>,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> Result<Decision, Error> {
        self.broker()?;
        let request = self
            .active
            .filter(|r| r.id == id && self.begun)
            .ok_or(Error::StaleRequest)?;
        let total = items.iter().map(|i| i.state.len() as u64).sum::<u64>();
        if items.len() > request.max_sockets as usize
            || total > request.max_total_state_bytes
            || items
                .iter()
                .any(|i| i.state.len() > request.max_socket_state_bytes as usize)
        {
            return Err(Error::LimitExceeded);
        }
        self.active = None;
        self.begun = false;
        let wire = self.broker()?;
        let offer = || -> io::Result<Decision> {
            wire.send(
                &OfferBegin {
                    id,
                    count: items.len() as u32,
                    total_state_bytes: total,
                },
                None,
                &mut check,
            )?;
            match wire.receive(&mut check)?.0 {
                OfferGo { id: i } if i == id => {}
                HandoverAbort {
                    id: i,
                    reason_tag,
                    detail,
                } if i == id => return Ok(Decision::Rollback(reason_tag, detail)),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
            for (seq, Staged { fd, meta, state }) in items.into_iter().enumerate() {
                wire.send(
                    &OfferItem {
                        id,
                        seq: seq as u32,
                        meta,
                        state,
                    },
                    Some(fd.as_fd()),
                    &mut check,
                )?;
            }
            wire.send(&OfferEnd { id }, None, &mut check)?;
            // The broker alone can resolve a completed offer.
            match wire.receive(|| Ok(()))?.0 {
                HandoverCommit { id: i } if i == id => Ok(Decision::Committed),
                HandoverAbort {
                    id: i,
                    reason_tag,
                    detail,
                } if i == id => Ok(Decision::Rollback(reason_tag, detail)),
                _ => Err(io::ErrorKind::InvalidData.into()),
            }
        };
        Ok(offer().unwrap_or_else(|_| {
            wire.close();
            Decision::Rollback(4, String::new())
        }))
    }

    /// The caller has dropped all of OLD's originals and kernel charges.
    pub fn fenced(&mut self, id: u64) -> Result<(), Error> {
        self.broker()?.send(
            &HandoverFenced { id },
            None,
            Channel::deadline(Instant::now() + Duration::from_secs(1)),
        )?;
        Ok(())
    }

    pub fn claim(
        &mut self,
        rules: &[GrantRule],
        ceiling: Option<SocketCeiling>,
        clock: bool,
        mut check: impl FnMut() -> io::Result<()>,
    ) -> Result<Option<(u64, Vec<Pending>)>, Error> {
        if std::mem::replace(&mut self.claimed, true) {
            return Err(Error::AlreadyClaimed);
        }
        if LAUNCH_RECORDING.load(Ordering::Acquire) || !self.incoming {
            return Ok(None);
        }
        let headroom = fd_headroom(64);
        self.participate()?;
        let wire = self.broker()?;
        wire.send(
            &ClaimStart {
                fd_headroom: headroom,
            },
            None,
            &mut check,
        )?;
        let (id, count, total) = match wire.receive(&mut check)?.0 {
            DeliverEmpty {} => return Ok(None),
            DeliverBegin {
                id,
                count,
                total_state_bytes,
            } if id != 0 => (id, count, total_state_bytes),
            _ => return Err(Error::BrokerLost),
        };
        let mut read = || -> Result<Vec<Pending>, Error> {
            if count > MAX_SOCKETS || total > MAX_TOTAL_STATE {
                return Err(Error::LimitExceeded);
            }
            if count > headroom {
                return Err(Error::Exhausted);
            }
            let mut items = Vec::new();
            items
                .try_reserve_exact(count as usize)
                .map_err(|_| Error::Exhausted)?;
            let mut left = total;
            for expected in 0..count {
                let (
                    DeliverItem {
                        id: i,
                        seq,
                        meta,
                        state,
                    },
                    Some(fd),
                ) = wire.receive(&mut check)?
                else {
                    return Err(Error::BrokerLost);
                };
                if id != i || seq != expected || state.len() > MAX_SOCKET_STATE as usize {
                    return Err(Error::LimitExceeded);
                }
                left = left
                    .checked_sub(state.len() as u64)
                    .ok_or(Error::LimitExceeded)?;
                let (tcp, local, peer) = verify::verify(fd.as_fd(), &meta, rules, ceiling, clock)?;
                items.push(Pending {
                    fd,
                    tcp,
                    meta,
                    local,
                    peer,
                    state,
                });
            }
            if left != 0 || wire.receive(&mut check)?.0 != (DeliverEnd { id }) {
                return Err(Error::BrokerLost);
            }
            Ok(items)
        };
        match read() {
            Ok(items) => Ok(Some((id, items))),
            Err(error) => {
                self.reject(id, error);
                Err(error)
            }
        }
    }

    pub fn reject(&mut self, id: u64, error: Error) {
        self.escrow = None;
        if let Ok(wire) = self.broker() {
            let _ = wire.send(
                &HandoverReject {
                    id,
                    code: error as u8,
                    detail: format!("{error:?}"),
                },
                None,
                Channel::deadline(Instant::now() + Duration::from_millis(100)),
            );
            wire.close();
        }
    }

    /// Called only after every list slot and state buffer is admitted.
    pub fn prepared(
        &mut self,
        id: u64,
        check: impl FnMut() -> io::Result<()>,
    ) -> Result<(), Error> {
        let wire = self.broker()?;
        if let Err(e) = wire.send(&HandoverPrepared { id }, None, check) {
            wire.close();
            return Err(e.into());
        }
        if wire.receive(|| Ok(()))?.0 != (HandoverActivate { id }) {
            return Err(Error::BrokerLost);
        }
        self.incoming = false;
        self.hello = false;
        Ok(())
    }
}

#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub(crate) fn receive_handover(
    connected_stream: impl FnOnce(i32) -> io::Result<OwnedFd>,
) -> io::Result<()> {
    use hirsel_core_ids::launch::{HANDOVER_ENV, HANDOVER_FD};
    let Some(value) = std::env::var_os(HANDOVER_ENV) else {
        return Ok(());
    };
    // SAFETY: dedicated launch is single-threaded before grants and workers.
    unsafe {
        std::env::remove_var(HANDOVER_ENV);
    }
    let invalid = || io::Error::from_raw_os_error(libc::EINVAL);
    let mut fields = value.to_str().ok_or_else(invalid)?.split(':');
    // SAFETY: getppid has no pointer arguments.
    if fields.next().and_then(|p| p.parse().ok()) != Some(unsafe { libc::getppid() })
        || fields.next().and_then(|fd| fd.parse().ok()) != Some(HANDOVER_FD)
    {
        return Err(invalid());
    }
    let claim = match fields.next() {
        Some("cold") => false,
        Some("claim") => true,
        _ => return Err(invalid()),
    };
    if fields.next().is_some() {
        return Err(invalid());
    }
    bootstrap(connected_stream(HANDOVER_FD)?.into(), claim)
}
