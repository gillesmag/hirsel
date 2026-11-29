//! Driver WebSocket client and shared receive bounds.

use super::Error;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub(crate) const UPGRADE_HEAD_LIMIT: usize = 8192;
pub(crate) const MESSAGE_LIMIT_MIB: usize = 64;
pub(crate) const MESSAGE_LIMIT: usize = MESSAGE_LIMIT_MIB << 20;

/// The end of a complete HTTP upgrade head within the receive limit.
pub(crate) fn upgrade_head_end(input: &[u8]) -> Option<usize> {
    input[..input.len().min(UPGRADE_HEAD_LIMIT)]
        .windows(4)
        .position(|bytes| bytes == b"\r\n\r\n")
        .map(|start| start + 4)
}

// ---------------------------------------------------------------------------
// One RFC 6455 client session speaking hirsel.5

pub(super) struct Url {
    host: String,
    port: u16,
    path: String,
}
impl Url {
    pub(super) fn manifest(&self) -> String {
        let (path, _) = self.path.split_once('?').unwrap_or((&self.path, ""));
        format!(
            "http://{}:{}{}/manifest.json",
            self.host,
            self.port,
            path.trim_end_matches('/')
        )
    }

    pub(super) fn parse(text: &str) -> Result<Self, Error> {
        if text
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
            || text.contains('#')
        {
            return Err("invalid Place URL".into());
        }
        if text.starts_with("wss://") {
            return Err(
                "wss:// is not supported by hirsel call yet; use ws:// (unsupported)".into(),
            );
        }
        let rest = text
            .strip_prefix("ws://")
            .ok_or_else(|| format!("--url expects ws://HOST:PORT/PATH, got `{text}`"))?;
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !host.ends_with(']') || authority.starts_with('[') => (
                host,
                port.parse()
                    .map_err(|_| format!("--url has a bad port `{port}`"))?,
            ),
            _ => (authority, 80),
        };
        if host.is_empty() {
            return Err(format!("--url has no host: `{text}`").into());
        }
        Ok(Self {
            host: host.to_owned(),
            port,
            path: if path.is_empty() {
                "/".into()
            } else {
                path.into()
            },
        })
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N], Error> {
    let mut bytes = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

pub(super) struct Session {
    pub(super) stream: TcpStream,
    pub(super) input: Vec<u8>,
    pub(super) deadline: Option<Instant>,
}
impl Session {
    pub(super) fn open(url: &Url, deadline: Instant) -> Result<Self, Error> {
        let address = (
            url.host.trim_start_matches('[').trim_end_matches(']'),
            url.port,
        )
            .to_socket_addrs()?
            .next()
            .ok_or("--url host has no address")?;
        let left = deadline.saturating_duration_since(Instant::now());
        let stream = TcpStream::connect_timeout(&address, left.max(Duration::from_millis(1)))
            .map_err(|e| format!("connect {}:{}: {e}", url.host, url.port))?;
        hirsel_host_tools::socket_option(stream.set_nodelay(true))?;
        let mut session = Self {
            stream,
            input: Vec::new(),
            deadline: Some(deadline),
        };
        let key = base64(&random::<16>()?);
        let request = format!(
            "GET {} HTTP/1.1\r\nHost: {}:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Protocol: hirsel.5\r\n\r\n",
            url.path, url.host, url.port
        );
        session.stream.write_all(request.as_bytes())?;
        let end = loop {
            if let Some(end) = upgrade_head_end(&session.input) {
                break end;
            }
            if session.input.len() >= UPGRADE_HEAD_LIMIT {
                return Err("WebSocket upgrade response head is too large".into());
            }
            session.fill()?;
        };
        let head = String::from_utf8_lossy(&session.input[..end]).into_owned();
        session.input.drain(..end);
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap_or_default();
        if !status.starts_with("HTTP/1.1 101 ") {
            return Err(format!("server refused the WebSocket upgrade: {status}").into());
        }
        let header = |name: &str| {
            head.split("\r\n").skip(1).find_map(|line| {
                let (n, v) = line.split_once(':')?;
                n.trim()
                    .eq_ignore_ascii_case(name)
                    .then(|| v.trim().to_owned())
            })
        };
        let accept = base64(&sha1(
            format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
        ));
        if header("Sec-WebSocket-Accept").as_deref() != Some(accept.as_str()) {
            return Err("server's Sec-WebSocket-Accept does not answer our key".into());
        }
        if header("Sec-WebSocket-Protocol").as_deref() != Some("hirsel.5") {
            return Err("server did not select the hirsel.5 subprotocol".into());
        }
        Ok(session)
    }

    fn fill(&mut self) -> Result<(), Error> {
        let left = self
            .deadline
            .map(|deadline| deadline.saturating_duration_since(Instant::now()));
        if left == Some(Duration::ZERO) {
            return Err("timed out waiting for the server".into());
        }
        hirsel_host_tools::socket_option(self.stream.set_read_timeout(left))?;
        let mut buffer = [0u8; 65536];
        match self.stream.read(&mut buffer) {
            Ok(0) => Err("server closed the connection".into()),
            Ok(n) => {
                self.input.extend_from_slice(&buffer[..n]);
                Ok(())
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Err("timed out waiting for the server".into())
            }
            Err(e) => Err(e.into()),
        }
    }

    pub(super) fn send(&mut self, opcode: u8, payload: &[u8]) -> Result<(), Error> {
        let mut frame = vec![0x80 | opcode];
        match payload.len() {
            n if n < 126 => frame.push(0x80 | n as u8),
            n if n < 65536 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        let mask = random::<4>()?;
        frame.extend_from_slice(&mask);
        frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.stream.write_all(&frame)?;
        Ok(())
    }

    /// The next complete binary message. Pings are answered; Close ends the session.
    pub(super) fn message(&mut self) -> Result<Vec<u8>, Error> {
        let mut message: Vec<u8> = Vec::new();
        let mut fragmented = false;
        loop {
            while self.input.len() < 2 {
                self.fill()?;
            }
            let (first, second) = (self.input[0], self.input[1]);
            if first & 0x70 != 0 || second & 0x80 != 0 {
                return Err("server sent a malformed WebSocket frame".into());
            }
            let (header, length) = match second & 0x7f {
                126 => (4, None),
                127 => (10, None),
                n => (2, Some(n as usize)),
            };
            while self.input.len() < header {
                self.fill()?;
            }
            let length = match length {
                Some(n) => n,
                None if header == 4 => u16::from_be_bytes([self.input[2], self.input[3]]) as usize,
                None => usize::try_from(u64::from_be_bytes(self.input[2..10].try_into().unwrap()))
                    .unwrap_or(usize::MAX),
            };
            if length > MESSAGE_LIMIT - message.len() {
                return Err(format!("server message exceeds {MESSAGE_LIMIT_MIB} MiB").into());
            }
            while self.input.len() < header + length {
                self.fill()?;
            }
            let payload: Vec<u8> = self.input.drain(..header + length).skip(header).collect();
            let fin = first & 0x80 != 0;
            match first & 0x0f {
                0x9 => self.send(0xA, &payload)?,
                0xA => {}
                0x8 => {
                    let code = payload.get(..2).map(|c| u16::from_be_bytes([c[0], c[1]]));
                    let _ = self.send(0x8, payload.get(..2).unwrap_or_default());
                    return Err(match code {
                        Some(code) => format!("server closed the session with code {code}"),
                        None => "server closed the session".into(),
                    }
                    .into());
                }
                0x2 if !fragmented => {
                    message = payload;
                    if fin {
                        return Ok(message);
                    }
                    fragmented = true;
                }
                0x0 if fragmented => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return Ok(message);
                    }
                }
                op => return Err(format!("server sent unexpected WebSocket opcode {op}").into()),
            }
        }
    }

    pub(super) fn close(&mut self) {
        let _ = self.send(0x8, &1000u16.to_be_bytes());
        let _ = self.stream.shutdown(std::net::Shutdown::Write);
    }
}

// ---------------------------------------------------------------------------
// RFC 3174 SHA-1 and RFC 4648 base64, for the RFC 6455 accept check only.

pub(crate) fn sha1(data: &[u8]) -> [u8; 20] {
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

pub(crate) fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | ((*b as u32) << (16 - 8 * i)));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}
