use super::packet_cipher::PacketCipher;
use super::*;
use hirsel_core_net::{secret_aead::AeadAlg, tls::CONTROL_HEADROOM};
use hirsel_rt_reactor::{TxSlot, TxState};
#[cfg(all(feature = "unit-check", target_arch = "x86_64"))]
use ring::aead::{self, Aad, LessSafeKey, UnboundKey};
use rustls::{
    AlertDescription, ConnectionTrafficSecrets, ExtractedSecrets,
    client::ClientConnectionData,
    crypto::cipher::{Iv, Nonce},
    kernel::KernelConnection,
    server::ServerConnectionData,
};
use std::mem::MaybeUninit;
use std::ops::Range;

const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const APPLICATION: u8 = 23;
const NEW_SESSION_TICKET: u8 = 4;
const KEY_UPDATE: u8 = 24;
const TAG: usize = 16;
const MAX_CIPHERTEXT: usize = RECORD + 256;
const CONTROL_LIMIT: u8 = 32;
const CONTROL_OVERHEAD: usize = HEADER + 1 + TAG;
const KEY_UPDATE_WIRE: usize = CONTROL_OVERHEAD + 5;
const ALERT_WIRE: usize = CONTROL_OVERHEAD + 2;
const HANDSHAKE_HEADER: usize = 4;
const MAX_HANDSHAKE: usize = 0xffff;
/// Plaintext of a record whose wire form fits one 1,400 B TCP segment.
const SEGMENT: usize = 1400 - HEADER - 1 - TAG;

#[cfg(feature = "unit-check")]
thread_local! {
    pub static TX_TEST_LIMIT: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(feature = "unit-check", target_arch = "x86_64"))]
#[expect(
    clippy::unwrap_used,
    reason = "unit check: a failed step fails the check"
)]
pub fn check_fallback_seal() {
    let key = [0x42; 32];
    let iv = [0x5a; 12];
    let plain = b"fallback";
    let header = [23, 3, 3, 0, 25];
    for (algorithm, secret) in [
        (
            &aead::AES_256_GCM,
            ConnectionTrafficSecrets::Aes256Gcm {
                key: key.into(),
                iv: iv.into(),
            },
        ),
        (
            &aead::CHACHA20_POLY1305,
            ConnectionTrafficSecrets::Chacha20Poly1305 {
                key: key.into(),
                iv: iv.into(),
            },
        ),
    ] {
        let mut sending = TrafficKey::new((255, secret)).unwrap();
        assert!(!sending.key.writes_into());
        let opening = LessSafeKey::new(UnboundKey::new(algorithm, &key).unwrap());
        let mut slot = Slot::new(HEADER + usize::from(header[4]));
        for seq in 255u64..=257 {
            sending.seal(&mut slot, APPLICATION, plain).unwrap();
            assert_eq!(slot.end, slot.bytes.len());
            assert_eq!(slot.bytes[..HEADER], header);
            let mut nonce = iv;
            for (byte, seq_byte) in nonce[4..].iter_mut().zip(seq.to_be_bytes()) {
                *byte ^= seq_byte;
            }
            let opened = opening
                .open_in_place(
                    aead::Nonce::assume_unique_for_key(nonce),
                    Aad::from(header),
                    &mut slot.bytes[HEADER..slot.end],
                )
                .unwrap();
            assert_eq!(opened, b"fallback\x17");
            slot.consume(slot.end);
        }
    }
}

struct TrafficKey {
    key: PacketCipher,
    iv: Iv,
    seq: u64,
}

impl TrafficKey {
    /// A key that seals and opens AES-GCM out of place where the CPU allows.
    fn new((seq, secret): (u64, ConnectionTrafficSecrets)) -> Result<Self, Outcome> {
        let (algorithm, key, iv) = match secret {
            ConnectionTrafficSecrets::Aes128Gcm { key, iv } => (AeadAlg::Aes128Gcm, key, iv),
            ConnectionTrafficSecrets::Aes256Gcm { key, iv } => (AeadAlg::Aes256Gcm, key, iv),
            ConnectionTrafficSecrets::Chacha20Poly1305 { key, iv } => {
                (AeadAlg::ChaCha20Poly1305, key, iv)
            }
            _ => return Err(tls_failure(4, 0)),
        };
        let key = PacketCipher::new(algorithm, key.as_ref()).map_err(|_| tls_failure(4, 0))?;
        Ok(Self { key, iv, seq })
    }

    fn nonce(&mut self) -> [u8; 12] {
        let nonce = Nonce::new(&self.iv, self.seq);
        // Callers stop or rekey at the suite limit, before a sequence can wrap.
        self.seq += 1;
        nonce.0
    }

    fn seal(&mut self, slot: &mut Slot, kind: u8, input: &[u8]) -> Result<(), Outcome> {
        slot.acquire();
        let end = slot.end + HEADER + input.len() + 1 + TAG;
        self.seal_into(&mut slot.bytes[slot.end..end], kind, input)?;
        slot.end = end;
        Ok(())
    }

    /// Seals `input` as one record filling `record`, which holds exactly its
    /// header, payload, content type and tag.
    fn seal_into(&mut self, record: &mut [u8], kind: u8, input: &[u8]) -> Result<(), Outcome> {
        let (header, body) = record.split_at_mut(HEADER);
        let [hi, lo] = (body.len() as u16).to_be_bytes();
        header.copy_from_slice(&[APPLICATION, 3, 3, hi, lo]);
        let nonce = self.nonce();
        self.key
            .seal_record(nonce, header, input, kind, body)
            .map_err(|_| tls_failure(4, 0))
    }

    /// Opens a whole record in place, header first. Returns its content type
    /// and the length of its payload, which starts after the header.
    fn open(&mut self, record: &mut [u8], limit: u64) -> Result<(u8, usize), AlertDescription> {
        if self.seq >= limit {
            return Err(AlertDescription::UnexpectedMessage);
        }
        let (header, body) = record.split_at_mut(HEADER);
        let nonce = self.nonce();
        let plaintext = self
            .key
            .open(nonce, header, body)
            .map_err(|_| AlertDescription::BadRecordMac)?;
        if plaintext.len() > RECORD + 1 {
            return Err(AlertDescription::RecordOverflow);
        }
        let content = plaintext
            .iter()
            .rposition(|&byte| byte != 0)
            .ok_or(AlertDescription::UnexpectedMessage)?;
        Ok((plaintext[content], content))
    }

    /// Whether `open_into` can open a record of `body` ciphertext bytes, tag
    /// included, into `out`.
    fn opens_into(&self, body: usize, out: &[u8]) -> bool {
        self.key.writes_into() && body >= TAG && out.len() >= body - TAG
    }

    /// Opens a whole record, header first, into `out`, which takes its whole
    /// decrypted body (payload, content type and padding) and must hold it,
    /// as `opens_into` checks. Returns the content type and the payload
    /// length. A record that fails to open leaves `out` zeroed.
    fn open_into(
        &mut self,
        record: &[u8],
        out: &mut [u8],
        limit: u64,
    ) -> Result<(u8, usize), AlertDescription> {
        if self.seq >= limit {
            return Err(AlertDescription::UnexpectedMessage);
        }
        let (header, body) = record.split_at(HEADER);
        let plaintext = &mut out[..body.len() - TAG];
        let nonce = self.nonce();
        // SAFETY: MaybeUninit<u8> has the same layout. With an exact-size
        // destination and a complete record, all paths write the body.
        let destination = unsafe {
            std::slice::from_raw_parts_mut(
                plaintext.as_mut_ptr().cast::<MaybeUninit<u8>>(),
                plaintext.len(),
            )
        };
        self.key
            .open_into(nonce, header, body, destination)
            .map_err(|_| AlertDescription::BadRecordMac)?;
        if plaintext.len() > RECORD + 1 {
            return Err(AlertDescription::RecordOverflow);
        }
        let content = plaintext
            .iter()
            .rposition(|&byte| byte != 0)
            .ok_or(AlertDescription::UnexpectedMessage)?;
        Ok((plaintext[content], content))
    }
}

/// The length of the whole record at the front of `input`, once it is all
/// there.
fn whole_record(input: &[u8]) -> Result<Option<usize>, AlertDescription> {
    if input.len() < HEADER {
        return Ok(None);
    }
    let len = payload_len(input);
    if len > MAX_CIPHERTEXT {
        return Err(AlertDescription::RecordOverflow);
    }
    if input[0] != APPLICATION {
        return Err(AlertDescription::UnexpectedMessage);
    }
    Ok((input.len() >= HEADER + len).then_some(HEADER + len))
}

/// What an opened record held.
pub(crate) enum Opened {
    /// Application data, at this range of the record's buffer.
    Data(Range<usize>),
    /// A ticket, a key update or an empty record.
    Control,
    /// The peer's close_notify.
    Closed,
}

/// TLS 1.3 records sealed and opened in buffers the caller owns, so opened
/// plaintext stays where it was received and the caller zeroes it (TLS-7's
/// credential exchange). The handshake is rustls'; it holds no key bytes.
pub(crate) struct OwnedRecords {
    handshake: PostHandshake<ClientConnectionData>,
    tx_key: TrafficKey,
    rx_key: TrafficKey,
    limit: u64,
}

impl OwnedRecords {
    pub(crate) fn new(connection: UnbufferedClientConnection) -> Result<Self, Outcome> {
        let (secrets, kernel) = connection
            .dangerous_into_kernel_connection()
            .map_err(protocol_error)?;
        let limit = kernel
            .negotiated_cipher_suite()
            .tls13()
            .ok_or(tls_failure(4, 0))?
            .common
            .confidentiality_limit;
        Ok(Self {
            handshake: PostHandshake {
                kernel,
                fragment: Vec::new(),
            },
            tx_key: TrafficKey::new(secrets.tx)?,
            rx_key: TrafficKey::new(secrets.rx)?,
            limit,
        })
    }

    /// Appends `input` to `out` sealed as application records.
    pub(crate) fn seal(&mut self, out: &mut Vec<u8>, input: &[u8]) -> Result<(), Outcome> {
        for chunk in input.chunks(RECORD) {
            if self.tx_key.seq >= self.limit {
                return Err(tls_failure(4, 0));
            }
            let start = out.len();
            out.resize(start + HEADER + chunk.len() + 1 + TAG, 0);
            self.tx_key
                .seal_into(&mut out[start..], APPLICATION, chunk)?;
        }
        Ok(())
    }

    /// Opens the record at the front of `wire` in place. None while it is
    /// incomplete; else the record's length and what it held. A local
    /// failure is `Protocol(0)` and a peer's alert `Protocol(code)`.
    pub(crate) fn open(&mut self, wire: &mut [u8]) -> Result<Option<(usize, Opened)>, Outcome> {
        let local = |_: AlertDescription| tls_failure(4, 0);
        let Some(len) = whole_record(wire).map_err(local)? else {
            return Ok(None);
        };
        let (kind, content) = self
            .rx_key
            .open(&mut wire[..len], self.limit)
            .map_err(local)?;
        let payload = &wire[HEADER..HEADER + content];
        if kind != HANDSHAKE && !self.handshake.fragment.is_empty() {
            return Err(tls_failure(4, 0));
        }
        let opened = match kind {
            APPLICATION if payload.is_empty() => Opened::Control,
            APPLICATION => Opened::Data(HEADER..HEADER + content),
            HANDSHAKE if !payload.is_empty() => {
                // A requested update is owed only before our next record,
                // and the exchange sends none after its request.
                if self.handshake.consume(payload).map_err(local)?.is_some() {
                    self.rx_key = self
                        .handshake
                        .kernel
                        .update_rx_secret()
                        .map_err(protocol_error)
                        .and_then(TrafficKey::new)?;
                }
                Opened::Control
            }
            ALERT => match payload {
                [1, 0] => Opened::Closed,
                [1 | 2, code] => return Err(tls_failure(4, *code)),
                _ => return Err(tls_failure(4, 0)),
            },
            _ => return Err(tls_failure(4, 0)),
        };
        Ok(Some((len, opened)))
    }
}

/// One transmit slot. A zero-copy slot keeps its sent prefix until the ring
/// releases it. Only its unused suffix may be sealed while the kernel reads.
struct Tx {
    capacity: usize,
    plain: Slot,
    zc: Option<ZcTx>,
}

struct ZcTx {
    poller: Arc<hirsel_rt_reactor::Poller>,
    tag: u64,
    slot: Option<TxSlot>,
    sent: usize,
    submitted: usize,
    end: usize,
}

impl Tx {
    fn choose(&mut self, target: ZeroCopy) {
        if self.plain.start != self.plain.end
            || self.zc.as_ref().is_some_and(|zc| zc.slot.is_some())
        {
            return;
        }
        self.plain.release();
        self.zc = target.map(|(poller, tag)| ZcTx {
            poller,
            tag,
            slot: None,
            sent: 0,
            submitted: 0,
            end: 0,
        });
    }

    fn end(&self) -> usize {
        self.zc.as_ref().map_or(self.plain.end, |zc| zc.end)
    }

    fn fits(&self, wire: usize) -> bool {
        self.end() + wire <= self.capacity - CONTROL_HEADROOM
    }

    fn fits_update(&self) -> bool {
        self.end() + KEY_UPDATE_WIRE + ALERT_WIRE <= self.capacity
    }

    fn seal(&mut self, key: &mut TrafficKey, kind: u8, input: &[u8]) -> Result<(), Outcome> {
        let wire = HEADER + input.len() + 1 + TAG;
        let Some(zc) = &mut self.zc else {
            return key.seal(&mut self.plain, kind, input);
        };
        if zc.slot.is_none() {
            zc.slot = Some(
                zc.poller
                    .tx_slot(self.capacity)
                    .ok_or_else(|| transport(io::Error::from_raw_os_error(libc::ENOBUFS)))?,
            );
        }
        #[expect(clippy::unwrap_used, reason = "the slot was filled above")]
        let bytes = zc.slot.as_mut().unwrap().unsubmitted(zc.end);
        key.seal_into(&mut bytes[..wire], kind, input)?;
        zc.end += wire;
        Ok(())
    }

    /// True once all sealed bytes have reached the socket. A returned zero-copy
    /// flight still occupies its slot until the last notification.
    fn flush(&mut self, socket: &mut SocketIo) -> io::Result<bool> {
        let Some(zc) = &mut self.zc else {
            return self.plain.flush(socket);
        };
        let Some(slot) = &mut zc.slot else {
            return Ok(true);
        };
        let mut retried = false;
        loop {
            if zc.sent < zc.submitted {
                match slot.state() {
                    TxState::Sending | TxState::Filling => return Ok(false),
                    TxState::Sent(error)
                        if [-libc::ECANCELED, -libc::EINTR, -libc::EAGAIN].contains(&error) =>
                    {
                        // Cancel leaves the unsent suffix for the next send.
                        // A synchronous retry that blocks needs a fresh edge.
                        if retried {
                            return Ok(false);
                        }
                        retried = true;
                    }
                    TxState::Sent(error) if error < 0 => {
                        return Err(io::Error::from_raw_os_error(-error));
                    }
                    TxState::Sent(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                    TxState::Sent(n) => zc.sent += n as usize,
                }
            }
            if zc.sent == zc.end {
                break;
            }
            slot.send(zc.tag, zc.sent..zc.end)?;
            zc.submitted = zc.end;
        }
        if slot.released() {
            zc.slot = None;
            zc.sent = 0;
            zc.submitted = 0;
            zc.end = 0;
        }
        Ok(true)
    }

    fn release(&mut self) {
        self.plain.release();
    }

    fn cancel(&self) {
        if let Some(slot) = self.zc.as_ref().and_then(|zc| zc.slot.as_ref()) {
            slot.cancel();
        }
    }

    fn alert(&mut self, socket: &mut SocketIo, key: &mut TrafficKey, input: &[u8]) {
        if !matches!(self.flush(socket), Ok(true)) {
            return;
        }
        if let Some(zc) = &mut self.zc
            && let Some(slot) = &mut zc.slot
        {
            // Drop cannot wait for another ring completion. The socket has
            // accepted the preceding bytes. Write the alert from the reserved
            // tail of the same slot even if the kernel still reads its prefix.
            let output = &mut slot.unsubmitted(zc.end)[..ALERT_WIRE];
            if key.seal_into(output, ALERT, input).is_ok() {
                let _ = socket.write(output);
            }
        } else if key.seal(&mut self.plain, ALERT, input).is_ok() {
            let _ = self.plain.flush(socket);
        }
    }
}

impl Drop for ZcTx {
    fn drop(&mut self) {
        if let Some(slot) = &self.slot {
            slot.cancel();
        }
    }
}

pub(super) struct Records<D: Side> {
    evidence: hirsel_tls::PeerEvidence,
    handshake: PostHandshake<D>,
    tx_key: TrafficKey,
    rx_key: TrafficKey,
    tx_limit: u64,
    rx_limit: u64,
    tx: Tx,
    rx: Slot,
    /// Decrypted payload of the last record, before the unread ciphertext.
    plaintext: Range<usize>,
    read_end: Option<Outcome>,
    write_end: Option<Outcome>,
    reply_update: bool,
    consecutive_updates: u8,
    consecutive_empty: u8,
    /// Application bytes still to send in segment-sized records.
    paced: usize,
}

impl<D: Side> Records<D> {
    pub(super) fn new(
        secrets: ExtractedSecrets,
        kernel: KernelConnection<D>,
        rx: Slot,
        capacity: usize,
        evidence: hirsel_tls::PeerEvidence,
    ) -> Result<Self, Outcome> {
        #[expect(
            clippy::unwrap_used,
            reason = "the client and server configs offer only TLS 1.3"
        )]
        let limit = kernel
            .negotiated_cipher_suite()
            .tls13()
            .unwrap()
            .common
            .confidentiality_limit;
        let tx_limit = limit;
        #[cfg(feature = "unit-check")]
        let tx_limit = TX_TEST_LIMIT.take().unwrap_or(tx_limit);
        Ok(Self {
            evidence,
            handshake: PostHandshake {
                kernel,
                fragment: Vec::new(),
            },
            tx_key: TrafficKey::new(secrets.tx)?,
            rx_key: TrafficKey::new(secrets.rx)?,
            tx_limit,
            rx_limit: limit,
            tx: Tx {
                capacity,
                plain: Slot::lazy(capacity),
                zc: None,
            },
            rx,
            plaintext: 0..0,
            read_end: None,
            write_end: None,
            reply_update: false,
            consecutive_updates: 0,
            consecutive_empty: 0,
            paced: D::PACED,
        })
    }

    fn update_tx(&mut self) -> Result<(), Outcome> {
        self.tx
            .seal(&mut self.tx_key, HANDSHAKE, &[KEY_UPDATE, 0, 0, 1, 0])?;
        self.tx_key = TrafficKey::new(
            self.handshake
                .kernel
                .update_tx_secret()
                .map_err(protocol_error)?,
        )?;
        self.reply_update = false;
        Ok(())
    }

    fn flush(&mut self, socket: &mut SocketIo) -> Result<bool, Outcome> {
        if let Some(error) = self.write_end {
            return Err(error);
        }
        if !self.tx.flush(socket).map_err(transport)? {
            return Ok(false);
        }
        if self.reply_update {
            if !self.tx.fits_update() {
                return Ok(false);
            }
            self.update_tx()?;
            if !self.tx.flush(socket).map_err(transport)? {
                return Ok(false);
            }
        }
        self.tx.release();
        Ok(true)
    }

    /// Returns the receive slot once no record bytes or plaintext remain in it.
    fn release_rx(&mut self) {
        if self.plaintext.is_empty() {
            self.rx.release();
        }
    }

    /// Opens the next record. None while it would wait; else how many
    /// payload bytes it delivered straight into `direct`. Application data
    /// opens there when its whole decrypted body fits, and otherwise in the
    /// receive slot, as `plaintext`. Past the delivered bytes, `direct` holds
    /// nothing a record carried: anything else opened there is zeroed.
    fn read_record(
        &mut self,
        socket: &mut SocketIo,
        allow_read: bool,
        direct: &mut [u8],
    ) -> Result<Option<usize>, ReadEnd> {
        let (start, end) = loop {
            let input = &self.rx.bytes[self.rx.start..self.rx.end];
            if let Some(len) = whole_record(input).map_err(ReadEnd::Local)? {
                break (self.rx.start, self.rx.start + len);
            }
            if !allow_read {
                return Ok(None);
            }
            match self.rx.read(socket) {
                Ok(0) => return Err(ReadEnd::Transport(tls_failure(6, 0))),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
                Err(error) => return Err(ReadEnd::Transport(transport(error))),
            }
        };

        let into = self.rx_key.opens_into(end - start - HEADER, direct);
        let delivered = self.dispatch(start..end, into.then_some(&mut *direct));
        if into {
            // The content type, padding and any control payload.
            let opened = end - start - HEADER - TAG;
            direct[*delivered.as_ref().unwrap_or(&0)..opened].fill(0);
        }
        let delivered = delivered?;
        self.rx.consume(end - start);
        Ok(Some(delivered))
    }

    /// Opens the whole record at `record` in the receive slot, or into
    /// `direct`, and acts on it. Returns the payload bytes left in `direct`.
    fn dispatch(
        &mut self,
        record: Range<usize>,
        direct: Option<&mut [u8]>,
    ) -> Result<usize, ReadEnd> {
        let start = record.start;
        let into = direct.is_some();
        let (kind, content, payload): (u8, usize, &[u8]) = match direct {
            Some(out) => {
                let (kind, content) = self
                    .rx_key
                    .open_into(&self.rx.bytes[record], out, self.rx_limit)
                    .map_err(ReadEnd::Local)?;
                (kind, content, &out[..content])
            }
            None => {
                let (kind, content) = self
                    .rx_key
                    .open(&mut self.rx.bytes[record], self.rx_limit)
                    .map_err(ReadEnd::Local)?;
                let payload = &self.rx.bytes[start + HEADER..start + HEADER + content];
                (kind, content, payload)
            }
        };
        let mut delivered = 0;
        if kind != HANDSHAKE && !self.handshake.fragment.is_empty() {
            return Err(ReadEnd::Local(AlertDescription::UnexpectedMessage));
        }
        match kind {
            APPLICATION => {
                self.consecutive_updates = 0;
                if payload.is_empty() {
                    self.consecutive_empty += 1;
                    if self.consecutive_empty > CONTROL_LIMIT {
                        return Err(ReadEnd::Local(AlertDescription::UnexpectedMessage));
                    }
                } else {
                    self.consecutive_empty = 0;
                    if into {
                        delivered = content;
                    } else {
                        self.plaintext = start + HEADER..start + HEADER + content;
                    }
                }
            }
            HANDSHAKE if !payload.is_empty() => {
                self.consecutive_empty = 0;
                if let Some(reply) = self.handshake.consume(payload).map_err(ReadEnd::Local)? {
                    self.consecutive_updates += 1;
                    if self.consecutive_updates > CONTROL_LIMIT {
                        return Err(ReadEnd::Local(AlertDescription::UnexpectedMessage));
                    }
                    self.rx_key = self
                        .handshake
                        .kernel
                        .update_rx_secret()
                        .map_err(protocol_error)
                        .and_then(TrafficKey::new)
                        .map_err(ReadEnd::Transport)?;
                    self.reply_update |= reply;
                }
            }
            ALERT => match payload {
                [1 | 2, code] => return Err(ReadEnd::Peer(*code)),
                _ => return Err(ReadEnd::Local(AlertDescription::DecodeError)),
            },
            _ => return Err(ReadEnd::Local(AlertDescription::UnexpectedMessage)),
        }
        Ok(delivered)
    }

    fn stop_read(&mut self, socket: &mut SocketIo, end: ReadEnd) {
        let error = match end {
            ReadEnd::Local(alert) => {
                self.send_alert(socket, 2, alert.into());
                tls_failure(4, 0)
            }
            ReadEnd::Peer(0) => {
                self.send_alert(socket, 1, 0);
                count(0)
            }
            ReadEnd::Peer(code) => tls_failure(4, code),
            ReadEnd::Transport(error) => error,
        };
        // SAFETY: the provider owns this live socket for the callback.
        unsafe { libc::shutdown(socket.0, libc::SHUT_RDWR) };
        self.read_end = Some(error);
        self.write_end = Some(if error.error == IoError::OK {
            os_net::signal(5)
        } else {
            error
        });
    }

    fn send_alert(&mut self, socket: &mut SocketIo, level: u8, alert: u8) {
        if self.write_end.is_none() && self.tx_key.seq < self.tx_limit {
            self.tx.alert(socket, &mut self.tx_key, &[level, alert]);
        }
    }

    /// Opens records until plaintext waits in the slot, the read ends or
    /// payload lands in `direct`. None while it would wait; else how many
    /// bytes landed in `direct`.
    fn read_ready(
        &mut self,
        socket: &mut SocketIo,
        allow_read: bool,
        direct: &mut [u8],
    ) -> Option<usize> {
        while self.plaintext.is_empty() && self.read_end.is_none() {
            match self.read_record(socket, allow_read, direct) {
                Ok(Some(delivered)) => {
                    if self.reply_update
                        && let Err(error) = self.flush(socket)
                    {
                        self.write_end = Some(error);
                    }
                    if delivered != 0 {
                        return Some(delivered);
                    }
                }
                Ok(None) => return None,
                Err(end) => self.stop_read(socket, end),
            }
        }
        Some(0)
    }
}

enum ReadEnd {
    Local(AlertDescription),
    Peer(u8),
    Transport(Outcome),
}

impl<D: Side> crate::net::Commit for Records<D> {
    fn commit(&mut self, fd: i32, prefix: &[u8], tail: &[u8]) -> Option<Outcome> {
        let mut socket = SocketIo(fd);
        let records = || {
            [prefix, tail]
                .into_iter()
                .flat_map(|part| part.chunks(RECORD))
        };
        // The slot's cost of the whole input, with each key update it meets.
        let mut seq = self.tx_key.seq;
        let mut needed = 0;
        for record in records() {
            if seq >= self.tx_limit - 1 {
                needed += KEY_UPDATE_WIRE;
                seq = 0;
            }
            needed += CONTROL_OVERHEAD + record.len();
            seq += 1;
        }
        let room = self.tx.capacity - CONTROL_HEADROOM;
        if needed > room {
            let room = room - KEY_UPDATE_WIRE;
            let max = room - (room / RECORD + 2) * CONTROL_OVERHEAD;
            return Some(os_net::oversize(max as u32));
        }
        let mut committed = 0;
        let result = (|| {
            // Committed ciphertext drains first, and an empty slot holds
            // every input that passed the bound above.
            if !self.flush(&mut socket)? {
                return Ok(false);
            }
            self.tx.choose(None);
            for record in records() {
                if self.tx_key.seq >= self.tx_limit - 1 {
                    self.update_tx()?;
                }
                self.tx.seal(&mut self.tx_key, APPLICATION, record)?;
            }
            committed = prefix.len() + tail.len();
            self.flush(&mut socket)?;
            Ok(true)
        })();
        match result {
            Ok(false) => None,
            Ok(true) => Some(count(committed)),
            Err(error) => {
                // Records sealed before a failure never leave the slot.
                self.write_end = Some(error);
                Some(if committed == 0 {
                    error
                } else {
                    count(committed)
                })
            }
        }
    }
}

impl<D: Side> SecureStream for Records<D> {
    fn peer_evidence(&self) -> Option<&hirsel_tls::PeerEvidence> {
        Some(&self.evidence)
    }

    fn receive(&mut self, fd: i32, destination: &mut [u8]) -> Option<Outcome> {
        if destination.is_empty() {
            return Some(self.read_end.unwrap_or_else(|| count(0)));
        }
        let mut socket = SocketIo(fd);
        let mut copied = 0;
        while copied < destination.len() {
            let Some(delivered) =
                self.read_ready(&mut socket, copied == 0, &mut destination[copied..])
            else {
                break;
            };
            copied += delivered;
            if delivered != 0 {
                continue;
            }
            if let Some(end) = self.read_end {
                return Some(if copied == 0 { end } else { count(copied) });
            }
            let n = (destination.len() - copied).min(self.plaintext.len());
            let end = self.plaintext.start + n;
            destination[copied..copied + n]
                .copy_from_slice(&self.rx.bytes[self.plaintext.start..end]);
            self.plaintext.start = end;
            copied += n;
        }
        self.release_rx();
        (copied != 0).then(|| count(copied))
    }

    fn ready(&mut self, fd: i32) -> Option<Outcome> {
        let ready = self.read_ready(&mut SocketIo(fd), true, &mut []);
        self.release_rx();
        ready.map(|_| count(0))
    }

    fn send(&mut self, fd: i32, zc: ZeroCopy, prefix: &[u8], tail: &[u8]) -> Option<Outcome> {
        let mut socket = SocketIo(fd);
        let mut committed = 0;
        let result = (|| {
            if !self.flush(&mut socket)? {
                return Ok(false);
            }
            self.tx.choose(zc);
            for mut part in [prefix, tail] {
                while !part.is_empty() {
                    let size = if self.paced > 0 { SEGMENT } else { RECORD };
                    let (record, rest) = part.split_at(size.min(part.len()));
                    part = rest;
                    let wire = HEADER + record.len() + 1 + TAG;
                    let update = self.tx_key.seq >= self.tx_limit - 1;
                    let needed = wire + if update { KEY_UPDATE_WIRE } else { 0 };
                    if !self.tx.fits(needed)
                        && (!self.tx.flush(&mut socket).map_err(transport)?
                            || !self.tx.fits(needed))
                    {
                        return Ok(false);
                    }
                    if update {
                        self.update_tx()?;
                    }
                    self.tx.seal(&mut self.tx_key, APPLICATION, record)?;
                    self.paced = self.paced.saturating_sub(record.len());
                    committed += record.len();
                }
            }
            self.flush(&mut socket)
        })();
        if let Err(error) = result {
            self.write_end = Some(error);
            if committed == 0 {
                return Some(error);
            }
        }
        (committed != 0 || matches!(result, Ok(true))).then(|| count(committed))
    }

    fn cancel_send(&mut self) {
        self.tx.cancel();
    }

    fn shutdown(&mut self, fd: i32) {
        self.send_alert(&mut SocketIo(fd), 1, 0);
        self.write_end = Some(os_net::signal(5));
    }
}

/// Only tickets can require significant reassembly. Keep the common case in
/// the receive slot and allocate scratch on the first spanning message.
/// What differs between the two ends after the handshake: a client takes
/// the server's tickets, and a server takes none (RFC 8446 §4.6.1).
pub(super) trait Side: Send + Sized + 'static {
    /// Application bytes sent in segment-sized records while TCP is in slow
    /// start, so the peer opens each record as its first segment arrives
    /// instead of waiting for eleven (H2O's 64 KiB rule). Only a server
    /// sends bulk replies into a fresh connection.
    const PACED: usize;
    fn ticket(kernel: &mut KernelConnection<Self>, payload: &[u8]) -> Result<(), AlertDescription>;
}

impl Side for ClientConnectionData {
    const PACED: usize = 0;
    fn ticket(kernel: &mut KernelConnection<Self>, payload: &[u8]) -> Result<(), AlertDescription> {
        kernel
            .handle_new_session_ticket(payload)
            .map_err(|_| AlertDescription::DecodeError)
    }
}

impl Side for ServerConnectionData {
    const PACED: usize = 64 * 1024;
    fn ticket(_: &mut KernelConnection<Self>, _: &[u8]) -> Result<(), AlertDescription> {
        Err(AlertDescription::UnexpectedMessage)
    }
}

struct PostHandshake<D> {
    kernel: KernelConnection<D>,
    fragment: Vec<u8>,
}

impl<D: Side> PostHandshake<D> {
    fn consume(&mut self, mut input: &[u8]) -> Result<Option<bool>, AlertDescription> {
        let Self { kernel, fragment } = self;
        while !input.is_empty() {
            let message = if fragment.is_empty() && input.len() >= HANDSHAKE_HEADER {
                let size = Self::message_size(input)?;
                if let Some((message, rest)) = input.split_at_checked(size) {
                    input = rest;
                    message
                } else {
                    fragment.extend_from_slice(input);
                    return Ok(None);
                }
            } else {
                let n = HANDSHAKE_HEADER
                    .saturating_sub(fragment.len())
                    .min(input.len());
                fragment.extend_from_slice(&input[..n]);
                input = &input[n..];
                if fragment.len() < HANDSHAKE_HEADER {
                    return Ok(None);
                }
                let n = (Self::message_size(fragment)? - fragment.len()).min(input.len());
                fragment.extend_from_slice(&input[..n]);
                input = &input[n..];
                if fragment.len() < Self::message_size(fragment)? {
                    return Ok(None);
                }
                &fragment[..]
            };
            let payload = &message[HANDSHAKE_HEADER..];
            match message[0] {
                NEW_SESSION_TICKET => D::ticket(kernel, payload)?,
                KEY_UPDATE => {
                    // A change of keys must align with a record boundary.
                    if !input.is_empty() {
                        return Err(AlertDescription::UnexpectedMessage);
                    }
                    let [request @ (0 | 1)] = payload else {
                        return Err(AlertDescription::IllegalParameter);
                    };
                    let reply = *request == 1;
                    fragment.clear();
                    return Ok(Some(reply));
                }
                _ => return Err(AlertDescription::UnexpectedMessage),
            }
            fragment.clear();
        }
        Ok(None)
    }

    fn message_size(header: &[u8]) -> Result<usize, AlertDescription> {
        let len = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
        if len > MAX_HANDSHAKE {
            return Err(AlertDescription::DecodeError);
        }
        Ok(HANDSHAKE_HEADER + len)
    }
}
