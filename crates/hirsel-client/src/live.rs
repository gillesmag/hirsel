//! RFC 6455 framing over a TCP connection, with optional TLS supplied by the caller.
use crate::protocol::SUBPROTOCOL;
use std::io::{self, ErrorKind, Read as _, Write as _};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const UPGRADE_HEAD_LIMIT: usize = 8192;
/// Offered after `SUBPROTOCOL`. A server on another wire revision selects it and then sends
/// Close 4405 `WireRevision`, so this client learns the revision changed (RUNNER-SPEC §3).
pub const NEUTRAL_SUBPROTOCOL: &str = "hirsel";
const CHUNK: usize = 65536;
/// The longest frame header: two bytes, an eight-byte length and a mask.
const HEADER: usize = 14;

/// The end of a complete HTTP upgrade head within the receive limit.
pub fn upgrade_head_end(input: &[u8]) -> Option<usize> {
    input[..input.len().min(UPGRADE_HEAD_LIMIT)]
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .map(|start| start + 4)
}

pub fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// What a transport has for its driver.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Read {
    /// Nothing complete has arrived.
    Idle,
    /// One binary message, in `Transport::message` until the next `read`.
    Message,
    /// The connection ended with this close code. False when this end decided it.
    Closed(u32, bool),
}

/// A message connection a driver polls. Only `wait` may block.
pub trait Transport: Send {
    /// The next message of at most `limit` bytes, without blocking.
    fn read(&mut self, limit: usize) -> Read;
    fn message(&self) -> &[u8];
    /// Queues one binary message and writes what the connection takes now.
    fn send(&mut self, payload: &[u8]);
    /// Blocks until `read` may have something new, for at most `limit`.
    fn wait(&mut self, limit: Duration);
    fn close(&mut self);
}

/// Why a dial failed: the close code the session sees, and the reason for a person.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DialError {
    pub code: u32,
    pub reason: String,
}

impl DialError {
    fn new(reason: impl Into<String>) -> Self {
        Self {
            code: 1006,
            reason: reason.into(),
        }
    }
}

impl From<std::io::Error> for DialError {
    fn from(error: std::io::Error) -> Self {
        Self::new(error.to_string())
    }
}

/// Where a `ws://` Place listens.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Address {
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Address {
    /// Parses `ws://HOST[:PORT][/PATH]`.
    pub fn parse(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("ws://")?;
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.ends_with(']') || authority.starts_with('[') => {
                (host, port.parse().ok()?)
            }
            _ => (authority, 80),
        };
        let plain = !text
            .bytes()
            .any(|b| b.is_ascii_control() || b == b' ' || b == b'#');
        (plain && !host.is_empty()).then(|| Self {
            host: host.to_owned(),
            port,
            path: if path.is_empty() { "/" } else { path }.to_owned(),
        })
    }
}

/// A TCP stream that shares one absolute deadline across all blocking I/O.
pub struct TcpSocket {
    stream: TcpStream,
    deadline: Option<Instant>,
}

impl TcpSocket {
    fn set_deadline(&mut self, deadline: Option<Instant>) -> io::Result<()> {
        self.stream.set_nonblocking(deadline.is_none())?;
        self.deadline = deadline;
        Ok(())
    }

    fn remaining(&self) -> io::Result<Option<Duration>> {
        self.deadline
            .map(|deadline| {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    Err(ErrorKind::TimedOut.into())
                } else {
                    Ok(left)
                }
            })
            .transpose()
    }
}

impl io::Read for TcpSocket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(timeout) = self.remaining()? {
            self.stream.set_read_timeout(Some(timeout))?;
        }
        self.stream.read(buf)
    }
}

impl io::Write for TcpSocket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(timeout) = self.remaining()? {
            self.stream.set_write_timeout(Some(timeout))?;
        }
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// The byte stream WebSocket framing runs over. TLS implementations expose
/// the TCP socket they use for readiness, deadlines and cancellation.
pub trait Socket: io::Read + io::Write + Send {
    fn tcp(&self) -> &TcpSocket;
    fn tcp_mut(&mut self) -> &mut TcpSocket;
}

impl Socket for TcpSocket {
    fn tcp(&self) -> &TcpSocket {
        self
    }

    fn tcp_mut(&mut self) -> &mut TcpSocket {
        self
    }
}

pub struct WebSocket<S = TcpSocket> {
    stream: S,
    input: Vec<u8>,
    /// Where the unread bytes of `input` begin.
    at: usize,
    message: Vec<u8>,
    fragmented: bool,
    output: Vec<u8>,
    written: usize,
    mask: u64,
    closed: Option<(u32, bool)>,
}

impl WebSocket {
    /// Dials and upgrades a plaintext WebSocket by the deadline.
    pub fn connect(
        address: &Address,
        credential: Option<&[u8]>,
        deadline: Instant,
        capacity: usize,
    ) -> Result<Self, DialError> {
        Self::connect_with(address, credential, deadline, capacity, Ok)
    }
}

impl<S: Socket> WebSocket<S> {
    /// The connection, for a host that shuts it down from another thread.
    pub fn stream(&self) -> &TcpStream {
        &self.stream.tcp().stream
    }

    /// Dials, wraps the TCP stream, then upgrades by the deadline.
    /// An optional credential must be a nonempty HTTP field value.
    pub fn connect_with(
        address: &Address,
        credential: Option<&[u8]>,
        deadline: Instant,
        capacity: usize,
        wrap: impl FnOnce(TcpSocket) -> Result<S, DialError>,
    ) -> Result<Self, DialError> {
        let Address { host, port, path } = address;
        let mut bearer = Vec::new();
        if let Some(token) = credential {
            let field = |b: &u8| *b == b'\t' || (0x20..0x7f).contains(b) || *b >= 0x80;
            let edge = |b: &u8| *b != b' ' && *b != b'\t';
            if !token.iter().all(field)
                || !token.first().is_some_and(edge)
                || !token.last().is_some_and(edge)
            {
                return Err(DialError::new(
                    "the credential is not an HTTP field value, so no upgrade can carry it",
                ));
            }
            bearer.extend_from_slice(b"Authorization: Bearer ");
            bearer.extend_from_slice(token);
            bearer.extend_from_slice(b"\r\n");
        }
        let targets =
            (host.trim_start_matches('[').trim_end_matches(']'), *port).to_socket_addrs()?;
        let mut last = None;
        let mut connected = None;
        for target in targets {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(DialError::new("timed out connecting to the server"));
            }
            match TcpStream::connect_timeout(&target, left) {
                Ok(stream) => {
                    connected = Some(stream);
                    break;
                }
                Err(error) => last = Some(error),
            }
        }
        let tcp = connected.ok_or_else(|| match last {
            Some(error) => DialError::new(format!("connect {host}:{port}: {error}")),
            None => DialError::new("host has no address"),
        })?;
        tcp.set_nodelay(true)?;
        let mut stream = wrap(TcpSocket {
            stream: tcp,
            deadline: Some(deadline),
        })?;
        let nonce = random::<24>()?;
        let key = base64(&nonce[..16]);
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Protocol: {SUBPROTOCOL}, {NEUTRAL_SUBPROTOCOL}\r\n"
        );
        let mut request = request.into_bytes();
        request.extend_from_slice(&bearer);
        request.extend_from_slice(b"\r\n");
        stream.write_all(&request)?;
        stream.flush()?;
        let mut input = Vec::with_capacity(capacity.max(CHUNK) + CHUNK + HEADER);
        let end = loop {
            if let Some(end) = upgrade_head_end(&input) {
                break end;
            }
            if input.len() >= UPGRADE_HEAD_LIMIT {
                return Err(DialError::new(
                    "WebSocket upgrade response head is too large",
                ));
            }
            if deadline <= Instant::now() {
                return Err(DialError::new("timed out waiting for the server"));
            }
            let old = input.len();
            input.resize(old + CHUNK, 0);
            let read = stream.read(&mut input[old..]);
            input.truncate(old + *read.as_ref().unwrap_or(&0));
            match read {
                Ok(0) => return Err(DialError::new("server closed the connection")),
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(DialError::new("timed out waiting for the server"));
                }
                Err(e) => return Err(e.into()),
            }
        };
        let head = String::from_utf8_lossy(&input[..end]).into_owned();
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or_default();
        if !status.starts_with("HTTP/1.1 101 ") {
            return Err(DialError::new(format!(
                "server refused the WebSocket upgrade: {status}"
            )));
        }
        let header = |name: &str| {
            lines.clone().find_map(|line| {
                let (n, v) = line.split_once(':')?;
                n.trim().eq_ignore_ascii_case(name).then(|| v.trim())
            })
        };
        let accept = base64(&sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        if header("Sec-WebSocket-Accept") != Some(accept.as_str()) {
            return Err(DialError::new(
                "server's Sec-WebSocket-Accept does not answer our key",
            ));
        }
        // The neutral entry is followed by Close 4405, which the first read reports.
        if !matches!(
            header("Sec-WebSocket-Protocol"),
            Some(SUBPROTOCOL | NEUTRAL_SUBPROTOCOL)
        ) {
            return Err(DialError {
                code: 1007,
                reason: format!("server did not select the {SUBPROTOCOL} subprotocol"),
            });
        }
        stream.tcp_mut().set_deadline(None)?;
        Ok(Self {
            stream,
            input,
            at: end,
            message: Vec::with_capacity(capacity),
            fragmented: false,
            output: Vec::with_capacity(capacity + HEADER),
            written: 0,
            mask: u64::from_le_bytes(nonce[16..].try_into().unwrap()) | 1,
            closed: None,
        })
    }

    fn frame(&mut self, opcode: u8, payload: &[u8]) {
        self.output.push(0x80 | opcode);
        match payload.len() {
            n if n < 126 => self.output.push(0x80 | n as u8),
            n if n < 65536 => {
                self.output.push(0x80 | 126);
                self.output.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                self.output.push(0x80 | 127);
                self.output.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        // RFC 6455 masks against proxies that cache, not for secrecy: xorshift is enough.
        self.mask ^= self.mask << 13;
        self.mask ^= self.mask >> 7;
        self.mask ^= self.mask << 17;
        let mask = (self.mask as u32).to_le_bytes();
        self.output.extend_from_slice(&mask);
        let masked = payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]);
        self.output.extend(masked);
    }

    fn flush(&mut self) -> bool {
        while self.closed.is_none() && self.written < self.output.len() {
            match self.stream.write(&self.output[self.written..]) {
                Ok(0) => self.closed = Some((1006, true)),
                Ok(n) => self.written += n,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return false;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => self.closed = Some((1006, true)),
            }
        }
        self.output.clear();
        self.written = 0;
        if self.closed.is_some() {
            return false;
        }
        match self.stream.flush() {
            Ok(()) => true,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                false
            }
            Err(_) => {
                self.closed = Some((1006, true));
                false
            }
        }
    }

    /// Reads what the socket has. False when it has no more for now.
    fn fill(&mut self) -> bool {
        if self.at == self.input.len() {
            self.input.clear();
            self.at = 0;
        } else if self.at > 0 && self.input.capacity() - self.input.len() < CHUNK {
            self.input.drain(..self.at);
            self.at = 0;
        }
        let old = self.input.len();
        self.input.resize(old + CHUNK, 0);
        let read = self.stream.read(&mut self.input[old..]);
        self.input.truncate(old + *read.as_ref().unwrap_or(&0));
        match read {
            Ok(0) => self.closed = Some((1006, true)),
            Ok(_) => return true,
            Err(e) if e.kind() == ErrorKind::Interrupted => return true,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => self.closed = Some((1006, true)),
        }
        false
    }
}

impl<S: Socket> Transport for WebSocket<S> {
    fn read(&mut self, limit: usize) -> Read {
        self.flush();
        if !self.fragmented {
            self.message.clear();
        }
        loop {
            if let Some((code, from_peer)) = self.closed {
                return Read::Closed(code, from_peer);
            }
            let unread = &self.input[self.at..];
            let Some((header, length)) = frame_bounds(unread) else {
                if !self.fill() && self.closed.is_none() {
                    return Read::Idle;
                }
                continue;
            };
            let (first, second) = (unread[0], unread[1]);
            if first & 0x70 != 0 || second & 0x80 != 0 {
                self.closed = Some((1002, false));
                continue;
            }
            if length > limit.saturating_sub(self.message.len()) {
                self.closed = Some((1009, false));
                continue;
            }
            if unread.len() - header < length {
                if !self.fill() && self.closed.is_none() {
                    return Read::Idle;
                }
                continue;
            }
            let start = self.at + header;
            self.at = start + length;
            let fin = first & 0x80 != 0;
            match first & 0x0f {
                opcode @ (0x8 | 0x9) => {
                    let mut control = [0u8; 125];
                    let Some(payload) = control.get_mut(..length) else {
                        self.closed = Some((1002, false));
                        continue;
                    };
                    payload.copy_from_slice(&self.input[start..start + length]);
                    if opcode == 0x9 {
                        self.frame(0xA, payload);
                        self.flush();
                        continue;
                    }
                    let code = payload.get(..2).map(|c| u16::from_be_bytes([c[0], c[1]]));
                    self.frame(0x8, payload.get(..2).unwrap_or_default());
                    self.flush();
                    self.closed = Some((code.map_or(1005, u32::from), true));
                }
                0xA => {}
                0x2 if !self.fragmented => {
                    self.message
                        .extend_from_slice(&self.input[start..start + length]);
                    self.fragmented = !fin;
                    if fin {
                        return Read::Message;
                    }
                }
                0x0 if self.fragmented => {
                    self.message
                        .extend_from_slice(&self.input[start..start + length]);
                    self.fragmented = !fin;
                    if fin {
                        return Read::Message;
                    }
                }
                0x1 => self.closed = Some((1003, false)),
                _ => self.closed = Some((1002, false)),
            }
        }
    }

    fn message(&self) -> &[u8] {
        &self.message
    }

    fn send(&mut self, payload: &[u8]) {
        self.frame(0x2, payload);
        self.flush();
    }

    fn wait(&mut self, limit: Duration) {
        if self.closed.is_some() || limit.is_zero() {
            return;
        }
        // A whole frame already buffered is news for `read`; a partial one waits for more.
        let unread = &self.input[self.at..];
        if frame_bounds(unread).is_some_and(|(header, length)| unread.len() - header >= length) {
            return;
        }
        // Flush the remaining frame and any buffered TLS ciphertext, then
        // read more bytes under the same deadline. A partial write keeps its
        // accepted byte count for the next round.
        let blocking = (|| {
            let deadline = Instant::now() + limit;
            self.stream.tcp_mut().set_deadline(Some(deadline))?;
            if self.flush() {
                self.fill();
            }
            self.stream.tcp_mut().set_deadline(None)
        })();
        if blocking.is_err() {
            self.closed = Some((1006, true));
        }
    }

    fn close(&mut self) {
        if self.closed.is_none() {
            self.frame(0x8, &1000u16.to_be_bytes());
            self.flush();
        }
        let _ = self.stream().shutdown(Shutdown::Both);
        self.closed.get_or_insert((1000, false));
    }
}

/// The header length and payload length of the frame `unread` starts with, once its header
/// is complete. A 64-bit length past `usize` saturates, so the message limit refuses it.
fn frame_bounds(unread: &[u8]) -> Option<(usize, usize)> {
    let header = match unread.get(1)? & 0x7f {
        126 => 4,
        127 => 10,
        _ => 2,
    };
    let length = match header {
        2 => usize::from(unread[1] & 0x7f),
        4 => usize::from(u16::from_be_bytes(unread.get(2..4)?.try_into().unwrap())),
        _ => usize::try_from(u64::from_be_bytes(unread.get(2..10)?.try_into().unwrap()))
            .unwrap_or(usize::MAX),
    };
    Some((header, length))
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk.iter().enumerate().fold(0u32, |word, (i, byte)| {
            word | u32::from(*byte) << (16 - 8 * i)
        });
        for i in 0..4 {
            if i <= chunk.len() {
                text.push(ALPHABET[(word >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// RFC 3174 SHA-1, for the RFC 6455 accept check only.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut padded = data.to_vec();
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in padded.chunks(64) {
        let mut w = [0u32; 80];
        for (word, bytes) in w.iter_mut().zip(block.chunks(4)) {
            *word = u32::from_be_bytes(bytes.try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
