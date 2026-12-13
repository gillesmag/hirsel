use crate::handover_wire::{
    Channel, Frame, HANDOVER_WIRE_V1, HandoverSocketMeta, MAX_HANDOVER_FRAME, MAX_SOCKETS, Origin,
    TCP_OPTION_LAYOUT_V1, fd_headroom,
};
use ring::{
    aead, digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

mod socket;
pub use socket::Facts;

pub type Digest = [u8; 32];
pub type Transfer = [u8; 16];

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn require(ok: bool) -> io::Result<()> {
    if ok { Ok(()) } else { Err(invalid()) }
}

pub fn hash(data: &[u8]) -> Digest {
    digest::digest(&digest::SHA256, data)
        .as_ref()
        .try_into()
        .unwrap()
}

pub fn nonce<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::ErrorKind::Other)?;
    Ok(bytes)
}

/// The two principals use independent keys and domain-separated associated data.
pub fn seal(key: &Digest, context: &[u8], mut bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let key = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).map_err(|_| invalid())?;
    let iv = nonce()?;
    aead::LessSafeKey::new(key)
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(iv),
            aead::Aad::from(context),
            &mut bytes,
        )
        .map_err(|_| invalid())?;
    bytes.extend(iv);
    Ok(bytes)
}

pub fn open<'a>(key: &Digest, context: &[u8], bytes: &'a mut [u8]) -> io::Result<&'a mut [u8]> {
    let (cipher, iv) = bytes.split_at_mut(bytes.len().checked_sub(12).ok_or_else(invalid)?);
    let key = aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key).map_err(|_| invalid())?;
    aead::LessSafeKey::new(key)
        .open_in_place(
            aead::Nonce::assume_unique_for_key(iv.try_into().unwrap()),
            aead::Aad::from(context),
            cipher,
        )
        .map_err(|_| invalid())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Profile {
    TcpExport = 2,
    TcpRestore = 3,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Identity {
    pub profile: Profile,
    pub binding: Digest,
    pub attempt: Transfer,
    pub generation: u64,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Peer {
    pub uid: u32,
    pub pid: i32,
}

impl Peer {
    pub fn check(self, stream: &UnixStream) -> io::Result<()> {
        let mut cred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the live stream and the output buffer have the declared sizes.
        if unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        if len as usize != size_of::<libc::ucred>()
            || self.pid <= 0
            || cred.pid != self.pid
            || cred.uid != self.uid
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub transfer: Transfer,
    pub manifest_id: Digest,
    pub id: u64,
    pub count: u32,
    pub checkpoint_bytes: u64,
}

impl Plan {
    fn begin(self, ms: u32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(1u16.to_le_bytes());
        out.extend(ms.to_le_bytes());
        out.extend(self.count.to_le_bytes());
        out.extend(self.checkpoint_bytes.to_le_bytes());
        out.extend(self.transfer);
        out.extend(self.manifest_id);
        out.extend(HANDOVER_WIRE_V1.to_le_bytes());
        out.extend(TCP_OPTION_LAYOUT_V1.to_le_bytes());
        out
    }

    /// Keep V1's canonical Deliver bodies. The external descriptor slot always
    /// uses the same empty padding row. Provenance and state never leave the launcher.
    fn item(self, seq: u32) -> Frame {
        Frame::DeliverItem {
            id: self.id,
            seq,
            meta: HandoverSocketMeta {
                origin: Origin::Accepted(0),
                options: Default::default(),
                abandoned: false,
            },
            state: vec![],
        }
    }

    fn batch(self) -> Frame {
        Frame::DeliverBegin {
            id: self.id,
            count: self.count,
            total_state_bytes: 0,
        }
    }
    fn end(self) -> Frame {
        Frame::DeliverEnd { id: self.id }
    }
}

struct Wire {
    channel: Channel,
    identity: Identity,
    plan: Plan,
    end: Instant,
}

impl Wire {
    fn new(
        stream: UnixStream,
        peer: Peer,
        identity: Identity,
        plan: Plan,
        end: Instant,
    ) -> io::Result<Self> {
        peer.check(&stream)?;
        require(
            identity.generation != 0
                && identity.attempt != [0; 16]
                && plan.transfer != [0; 16]
                && plan.id != 0
                && (1..=MAX_SOCKETS).contains(&plan.count)
                && plan.count <= fd_headroom(16)
                && plan.checkpoint_bytes > 0,
        )?;
        Ok(Self {
            channel: Channel::new(stream)?,
            identity,
            plan,
            end,
        })
    }

    fn header(identity: Identity, tag: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        out.extend(*b"HBC1");
        out.extend(1u16.to_le_bytes());
        out.extend([identity.profile as u8, tag]);
        out.extend(identity.binding);
        out.extend(identity.attempt);
        out.extend(identity.generation.to_le_bytes());
        out
    }

    fn send(&self, tag: u8, fields: &[u8], fd: Option<BorrowedFd<'_>>) -> io::Result<()> {
        require((tag == 17) == fd.is_some() && fields.len() <= MAX_HANDOVER_FRAME - 64)?;
        let mut out = ((64 + fields.len()) as u32).to_le_bytes().to_vec();
        out.extend(Self::header(self.identity, tag));
        out.extend(fields);
        self.channel
            .send_bytes(&out, fd, Channel::deadline(self.end))
    }

    fn read(&mut self, tag: u8) -> io::Result<(Vec<u8>, Option<OwnedFd>)> {
        let (body, right) = self.channel.external_body(self.end)?;
        if body[..64] == Self::header(self.identity, 3) {
            require(right.is_none() && body.len() == 66)?;
            let code = u16::from_le_bytes(body[64..].try_into().unwrap());
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("attachment refused ({code})"),
            ));
        }
        require(body[..64] == Self::header(self.identity, tag) && (tag == 17) == right.is_some())?;
        Ok((body[64..].to_vec(), right))
    }
    fn expect(&mut self, tag: u8, fields: &[u8]) -> io::Result<Option<OwnedFd>> {
        let (actual, right) = self.read(tag)?;
        require(actual == fields)?;
        Ok(right)
    }
    fn send_batch(&self, fds: &[OwnedFd]) -> io::Result<()> {
        require(fds.len() == self.plan.count as usize)?;
        self.send(16, &self.plan.batch().encode()?[7..], None)?;
        for (i, fd) in fds.iter().enumerate() {
            self.send(
                17,
                &self.plan.item(i as u32).encode()?[7..],
                Some(fd.as_fd()),
            )?;
        }
        self.send(18, &self.plan.end().encode()?[7..], None)
    }
    fn receive_batch(&mut self) -> io::Result<Vec<OwnedFd>> {
        self.expect(16, &self.plan.batch().encode()?[7..])?;
        let mut received = Vec::with_capacity(self.plan.count as usize);
        for i in 0..self.plan.count {
            received.push(
                self.expect(17, &self.plan.item(i).encode()?[7..])?
                    .ok_or_else(invalid)?,
            );
        }
        self.expect(18, &self.plan.end().encode()?[7..])?;
        Ok(received)
    }
}

pub struct Client(Wire);
pub struct Pending(Wire);
pub struct Service(Wire);
pub struct Receipt(Wire);
pub struct Release(Wire);

impl Client {
    pub fn begin(
        stream: UnixStream,
        peer: Peer,
        identity: Identity,
        plan: Plan,
        end: Instant,
    ) -> io::Result<Self> {
        let mut wire = Wire::new(stream, peer, identity, plan, end)?;
        let ms = end
            .saturating_duration_since(Instant::now())
            .as_millis()
            .try_into()
            .map_err(|_| invalid())?;
        require(ms > 0)?;
        wire.send(1, &plan.begin(ms), None)?;
        wire.expect(2, &[])?;
        Ok(Self(wire))
    }
    pub fn export(mut self, fds: Vec<OwnedFd>) -> io::Result<Digest> {
        let w = &mut self.0;
        require(w.identity.profile == Profile::TcpExport)?;
        w.send_batch(&fds)?;
        drop(fds);
        w.channel.finish_write()?;
        let (digest, _) = w.read(19)?;
        w.channel.expect_eof(w.end)?;
        digest.try_into().map_err(|_| invalid())
    }
    pub fn restore(mut self) -> io::Result<(Vec<OwnedFd>, Pending)> {
        require(self.0.identity.profile == Profile::TcpRestore)?;
        let fds = self.0.receive_batch()?;
        Ok((fds, Pending(self.0)))
    }
}
impl Pending {
    pub fn release(self) -> io::Result<()> {
        let mut w = self.0;
        w.send(21, &w.plan.transfer, None)?;
        w.channel.finish_write()?;
        let transfer = w.plan.transfer;
        w.expect(20, &transfer)?;
        w.channel.expect_eof(w.end)
    }
}

impl Service {
    pub fn accept(
        stream: UnixStream,
        peer: Peer,
        identity: Identity,
        plan: Plan,
        end: Instant,
        admit: impl FnOnce() -> io::Result<()>,
    ) -> io::Result<Self> {
        let mut w = Wire::new(stream, peer, identity, plan, end)?;
        let (bytes, _) = w.read(1)?;
        let mut budget = [0; 4];
        bytes
            .get(2..6)
            .ok_or_else(invalid)?
            .read_exact(&mut budget)?;
        let ms = u32::from_le_bytes(budget);
        require(ms > 0 && bytes == plan.begin(ms))?;
        w.end = w.end.min(Instant::now() + Duration::from_millis(ms.into()));
        if let Err(e) = admit() {
            w.send(3, &1u16.to_le_bytes(), None)?;
            return Err(e);
        }
        w.send(2, &[], None)?;
        Ok(Self(w))
    }
    pub fn export(mut self) -> io::Result<(Vec<OwnedFd>, Receipt)> {
        require(self.0.identity.profile == Profile::TcpExport)?;
        let batch = self.0.receive_batch()?;
        self.0.channel.expect_eof(self.0.end)?;
        Ok((batch, Receipt(self.0)))
    }
    pub fn restore(self, fds: Vec<OwnedFd>) -> io::Result<Release> {
        let mut w = self.0;
        require(w.identity.profile == Profile::TcpRestore)?;
        w.send_batch(&fds)?;
        drop(fds);
        let transfer = w.plan.transfer;
        w.expect(21, &transfer)?;
        w.channel.expect_eof(w.end)?;
        Ok(Release(w))
    }
}
impl Receipt {
    pub fn held(self, digest: Digest) -> io::Result<()> {
        self.0.send(19, &digest, None)?;
        self.0.channel.finish_write()
    }
}
impl Release {
    pub fn released(self) -> io::Result<()> {
        self.0.send(20, &self.0.plan.transfer, None)?;
        self.0.channel.finish_write()
    }
}

#[cfg(test)]
mod tests;

/// Private supervisor provisioning on a separate endpoint. A receipt is
/// mandatory on restore. Session ciphertexts use transfer, manifest and index
/// as associated data. No session key is provisioned to the custodian.
#[derive(Clone, Serialize, Deserialize)]
pub struct Assignment {
    pub identity: Identity,
    pub plan: Plan,
    pub held: Option<Digest>,
    pub sessions: Vec<Option<Vec<u8>>>,
}

impl Plan {
    pub fn session_context(self, index: u32) -> Vec<u8> {
        let mut bytes = b"HBC1/session".to_vec();
        bytes.extend(self.transfer);
        bytes.extend(self.manifest_id);
        bytes.extend(index.to_le_bytes());
        bytes
    }
}
