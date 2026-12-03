//! The launcher's private descriptor transfer to the supervised ingress Execution
//! (docs/spec/launch.md "Ingress rights") and to the Telemetry Unit ("The Telemetry
//! Unit"), which starts with the same challenge: the records both ends agree on and the
//! launcher's half. A fresh challenge is addressed to the process returned by the
//! ingress spawn. Only that child inherits the peer endpoint through its explicit
//! descriptor table.
pub mod rights;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    io,
    net::TcpListener,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
    os::unix::net::{UnixDatagram, UnixStream},
};

pub const VERSION: u8 = 1;
const ATTACH: u8 = 1;
const ATTACH_LEN: usize = 26;

/// The record of one transfer: the receiver incarnation it is addressed to and its
/// single-use number. The supervisor's control frame names the child under the same number.
pub fn attach_record(receiver: [u8; 16], transfer: u64) -> [u8; ATTACH_LEN] {
    let mut record = [0; ATTACH_LEN];
    record[..2].copy_from_slice(&[VERSION, ATTACH]);
    record[2..18].copy_from_slice(&receiver);
    record[18..].copy_from_slice(&transfer.to_le_bytes());
    record
}

/// Send the group's listener, when it has one, and the Front end of the Place stream. A
/// group with no listener (a class child) is reached only by its Place route. WouldBlock
/// leaves every right with the launcher.
pub fn send_attachment(
    socket: &UnixDatagram,
    receiver: [u8; 16],
    transfer: u64,
    listener: Option<&TcpListener>,
    stream: &UnixStream,
) -> io::Result<()> {
    let record = attach_record(receiver, transfer);
    match listener {
        Some(listener) => rights::send(socket, &record, &[listener.as_fd(), stream.as_fd()]),
        None => rights::send(socket, &record, &[stream.as_fd()]),
    }
}

/// `PPID:RIGHTS_FD:CONTROL_FD`, followed by `:EDGE_HTTPS_FD:EDGE_HTTP_FD:EDGE_QUIC_FD` when
/// the host has both public listeners or `:EDGE_HTTP_FD` when it has only 80, set only for
/// the ingress child the launcher spawned.
pub const INGRESS_ENV: &str = "HIRSEL_INGRESS";
/// `PPID:RIGHTS_FD:CONTROL_FD`, set only for the Telemetry Unit the launcher spawned.
pub const TELEMETRY_ENV: &str = "HIRSEL_TELEMETRY";
/// The link helper inherits its already-bound UDP socket at this slot.
pub const FLEET_UDP_ENV: &str = "HIRSEL_FLEET_UDP";
pub const FLEET_UDP_FD: i32 = 3;
/// `PPID:RIGHTS_FD:JOURNAL_CONTROL_FD`, set only for the Fleet journal helper the launcher spawned.
pub const JOURNAL_ENV: &str = "HIRSEL_JOURNAL";
pub const JOURNAL_CONTROL_FD: i32 = 6;
pub const RIGHTS_FD: i32 = 3;
pub const CONTROL_FD: i32 = 4;
/// The shared 443 (TCP), 80 (TCP) and 443 (UDP) edge descriptors (launch.md "The Front terminates public TLS").
pub const EDGE_HTTPS_FD: i32 = 5;
pub const EDGE_HTTP_FD: i32 = 6;
pub const EDGE_QUIC_FD: i32 = 7;
/// Reserved for ingress secret rights.
pub const INGRESS_SECRET_RIGHTS_FD: i32 = 8;

/// The value of `INGRESS_ENV` for an ingress started by `parent`. `edge` is whether the
/// host has public listeners, and then whether 443 (TCP and UDP) is among them.
pub fn ingress_designation(parent: i32, edge: Option<bool>) -> String {
    match edge {
        Some(true) => format!(
            "{parent}:{RIGHTS_FD}:{CONTROL_FD}:{EDGE_HTTPS_FD}:{EDGE_HTTP_FD}:{EDGE_QUIC_FD}"
        ),
        Some(false) => format!("{parent}:{RIGHTS_FD}:{CONTROL_FD}:{EDGE_HTTP_FD}"),
        None => format!("{parent}:{RIGHTS_FD}:{CONTROL_FD}"),
    }
}

/// The value of `JOURNAL_ENV` for a Fleet journal helper started by `parent`.
pub fn journal_designation(parent: i32) -> String {
    format!("{parent}:{RIGHTS_FD}:{JOURNAL_CONTROL_FD}")
}

pub const CHALLENGE: u8 = 2;
pub const CONFIRM: u8 = 3;
pub const CHALLENGE_LEN: usize = 22;

enum Phase {
    Fresh,
    Challenged(u32),
    Connected,
}

pub struct IngressStart {
    phase: Phase,
    socket: UnixDatagram,
    nonce: [u8; 16],
}

impl IngressStart {
    /// Transfer the second endpoint through the ingress child's exec table only.
    pub fn pair() -> io::Result<(Self, OwnedFd)> {
        let (socket, receiver) = UnixDatagram::pair()?;
        socket.set_nonblocking(true)?;
        let mut nonce = [0; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| io::Error::other("Front challenge entropy unavailable"))?;
        Ok((
            Self {
                socket,
                nonce,
                phase: Phase::Fresh,
            },
            receiver.into(),
        ))
    }

    pub fn challenge(&mut self, ingress_pid: u32) -> io::Result<()> {
        if !matches!(self.phase, Phase::Fresh) {
            return Err(refusal());
        }
        rights::send(
            &self.socket,
            &challenge(CHALLENGE, ingress_pid, self.nonce),
            &[],
        )?;
        self.phase = Phase::Challenged(ingress_pid);
        Ok(())
    }

    /// WouldBlock keeps the start pending in the supervisor's readiness loop.
    pub fn confirm(&mut self) -> io::Result<()> {
        let Phase::Challenged(ingress_pid) = self.phase else {
            return Err(refusal());
        };
        let rights = rights::expect(&self.socket, &challenge(CONFIRM, ingress_pid, self.nonce))?;
        if !rights.is_empty() {
            return Err(refusal());
        }
        self.phase = Phase::Connected;
        Ok(())
    }

    /// Send one transfer's rights. The caller never reuses a transfer number.
    pub fn attach(
        &self,
        transfer: u64,
        listener: Option<&TcpListener>,
        stream: &UnixStream,
    ) -> io::Result<()> {
        if !matches!(self.phase, Phase::Connected) {
            return Err(refusal());
        }
        send_attachment(&self.socket, self.nonce, transfer, listener, stream)
    }

    /// Send one transfer: its record and `rights` in one datagram, after the challenge
    /// was answered. The caller never reuses a transfer number.
    pub fn transfer(&self, transfer: u64, rights: &[BorrowedFd<'_>]) -> io::Result<()> {
        if !matches!(self.phase, Phase::Connected) {
            return Err(refusal());
        }
        rights::send(&self.socket, &attach_record(self.nonce, transfer), rights)
    }
}

impl AsRawFd for IngressStart {
    /// Readable when the ingress has answered its challenge.
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.socket.as_raw_fd()
    }
}

pub fn challenge(kind: u8, pid: u32, nonce: [u8; 16]) -> [u8; CHALLENGE_LEN] {
    let mut record = [0; CHALLENGE_LEN];
    record[..2].copy_from_slice(&[VERSION, kind]);
    record[2..6].copy_from_slice(&pid.to_le_bytes());
    record[6..].copy_from_slice(&nonce);
    record
}

pub fn refusal() -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, "invalid Front bootstrap")
}
