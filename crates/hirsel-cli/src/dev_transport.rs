use crate::call::random;
use crate::call::websocket::{
    MESSAGE_LIMIT, MESSAGE_LIMIT_MIB, UPGRADE_HEAD_LIMIT, upgrade_head_end,
};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use super::{CONTROL_POLL, Error, STOP, stopped};

const HANDSHAKE: Duration = Duration::from_secs(5);

struct Reader {
    stream: TcpStream,
    buffered: Vec<u8>,
}

pub(super) enum Incoming {
    Binary(Vec<u8>),
    Close(Vec<u8>),
}

fn is_websocket(head: &[u8]) -> bool {
    head.split(|&byte| byte == b'\n').skip(1).any(|line| {
        line.iter()
            .position(|&byte| byte == b':')
            .is_some_and(|at| {
                line[..at].eq_ignore_ascii_case(b"Upgrade")
                    && line[at + 1..]
                        .trim_ascii()
                        .eq_ignore_ascii_case(b"websocket")
            })
    })
}

impl Reader {
    fn new(stream: TcpStream) -> Result<Self, Error> {
        hirsel_host_tools::socket_option(stream.set_nodelay(true))?;
        hirsel_host_tools::socket_option(stream.set_read_timeout(Some(HANDSHAKE)))?;
        hirsel_host_tools::socket_option(stream.set_write_timeout(Some(HANDSHAKE)))?;
        Ok(Self {
            stream,
            buffered: Vec::new(),
        })
    }

    fn fill(&mut self) -> Result<(), Error> {
        let mut data = [0; 8192];
        let count = self.stream.read(&mut data)?;
        if count == 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        self.buffered.extend_from_slice(&data[..count]);
        Ok(())
    }

    fn head(&mut self) -> Result<Vec<u8>, Error> {
        loop {
            if let Some(end) = upgrade_head_end(&self.buffered) {
                return Ok(self.buffered.drain(..end).collect());
            }
            if self.buffered.len() >= UPGRADE_HEAD_LIMIT {
                return Err(
                    format!("WebSocket request head exceeds {UPGRADE_HEAD_LIMIT} bytes").into(),
                );
            }
            self.fill()?;
        }
    }

    fn need(&mut self, size: usize) -> Result<(), Error> {
        while self.buffered.len() < size {
            self.fill()?;
        }
        Ok(())
    }

    fn message(&mut self, other: &Sender) -> Result<Incoming, Error> {
        let mut partial: Option<Vec<u8>> = None;
        loop {
            self.need(2)?;
            let (op, len) = (self.buffered[0], self.buffered[1]);
            let fin = op & 128 != 0;
            let control = op & 8 != 0;
            if op & 0x70 != 0
                || (len & 128 != 0) == other.mask
                || (control && (!fin || len & 127 > 125))
            {
                return Err("malformed WebSocket frame".into());
            }
            let (mut start, size) = match len & 127 {
                126 => {
                    self.need(4)?;
                    (
                        4,
                        u64::from(u16::from_be_bytes(self.buffered[2..4].try_into()?)),
                    )
                }
                127 => {
                    self.need(10)?;
                    (10, u64::from_be_bytes(self.buffered[2..10].try_into()?))
                }
                size => (2, u64::from(size)),
            };
            if size > (MESSAGE_LIMIT - partial.as_ref().map_or(0, Vec::len)) as u64 {
                return Err(format!("WebSocket message exceeds {MESSAGE_LIMIT_MIB} MiB").into());
            }
            let size = size as usize;
            let mask = if len & 128 != 0 {
                self.need(start + 4)?;
                let mask: [u8; 4] = self.buffered[start..start + 4].try_into()?;
                start += 4;
                Some(mask)
            } else {
                None
            };
            self.need(start + size)?;
            let mut payload: Vec<_> = self.buffered.drain(..start + size).skip(start).collect();
            if let Some(mask) = mask {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[i % 4];
                }
            }
            match op & 15 {
                0 if let Some(message) = &mut partial => {
                    message.append(&mut payload);
                    if fin {
                        return Ok(Incoming::Binary(partial.unwrap()));
                    }
                }
                2 if partial.is_none() => {
                    if fin {
                        return Ok(Incoming::Binary(payload));
                    }
                    partial = Some(payload);
                }
                8 => {
                    other.frame(8, &payload)?;
                    return Ok(Incoming::Close(payload));
                }
                9 => other.frame(10, &payload)?,
                10 => {}
                _ => return Err("expected a binary WebSocket message".into()),
            }
        }
    }
}

struct Sender {
    stream: TcpStream,
    // Both the reader's Close reply and the session's writes use this lock.
    close_sent: Mutex<bool>,
    mask: bool,
}

impl Sender {
    fn frame(&self, opcode: u8, payload: &[u8]) -> Result<(), Error> {
        let mut close_sent = self.close_sent.lock().unwrap();
        if *close_sent {
            return Ok(());
        }
        if opcode == 8 {
            *close_sent = true;
        }
        let flags = if self.mask { 128 } else { 0 };
        let mut head = vec![128 | opcode];
        match payload.len() {
            len if len < 126 => head.push(flags | len as u8),
            len if len <= u16::MAX as usize => {
                head.push(flags | 126);
                head.extend_from_slice(&(len as u16).to_be_bytes());
            }
            len => {
                head.push(flags | 127);
                head.extend_from_slice(&(len as u64).to_be_bytes());
            }
        }
        let mut writer = &self.stream;
        if self.mask {
            let mask = random::<4>()?;
            head.extend_from_slice(&mask);
            head.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(i, byte)| byte ^ mask[i % 4]),
            );
            writer.write_all(&head)?;
        } else {
            writer.write_all(&head)?;
            writer.write_all(payload)?;
        }
        Ok(())
    }
}

pub(super) struct Socket {
    sender: Arc<Sender>,
    pub(super) incoming: mpsc::Receiver<Incoming>,
    reader: Option<JoinHandle<()>>,
}

pub(super) struct Request {
    reader: Reader,
    head: Vec<u8>,
}

impl Request {
    pub(super) fn read(stream: TcpStream) -> Result<Self, Error> {
        let mut reader = Reader::new(stream)?;
        let head = reader.head()?;
        Ok(Self { reader, head })
    }

    pub(super) fn manifest_request(&self) -> Option<bool> {
        let head_only = match self.head.split(|&byte| byte == b'\n').next()? {
            b"GET /hirsel/manifest.json HTTP/1.1\r" => false,
            b"HEAD /hirsel/manifest.json HTTP/1.1\r" => true,
            _ => return None,
        };
        (!is_websocket(&self.head)).then_some(head_only)
    }

    pub(super) fn serve_manifest(
        mut self,
        head_only: bool,
        describe: Option<&hirsel_sdk::Describe>,
    ) -> Result<(), Error> {
        let manifest = describe.map(hirsel_sdk::manifest_json).transpose();
        let (status, body) = match &manifest {
            Ok(Some(body)) => ("200 OK", body.as_str()),
            Ok(None) => ("503 Service Unavailable", ""),
            Err(_) => ("500 Internal Server Error", ""),
        };
        write!(
            self.reader.stream,
            "HTTP/1.1 {status}\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )?;
        if !head_only {
            self.reader.stream.write_all(body.as_bytes())?;
        }
        manifest.map(|_| ())
    }

    pub(super) fn forward(self, backend: SocketAddr) -> Result<Option<Upgrade>, Error> {
        let Self { mut reader, head } = self;
        if !is_websocket(&head) {
            relay_http(reader, backend, String::from_utf8(head)?)?;
            return Ok(None);
        }
        let (mut upstream, response) = upstream_upgrade(backend, &head)?;
        reader.stream.write_all(&response)?;
        if !response.starts_with(b"HTTP/1.1 101 ") {
            reader.stream.write_all(&upstream.buffered)?;
            io::copy(&mut upstream.stream, &mut reader.stream)?;
            return Ok(None);
        }
        Ok(Some(Upgrade {
            client: Socket::new(reader, false)?,
            upstream: Socket::new(upstream, true)?,
            request: head,
        }))
    }
}

pub(super) struct Upgrade {
    pub(super) client: Socket,
    pub(super) upstream: Socket,
    pub(super) request: Vec<u8>,
}

fn upstream_upgrade(backend: SocketAddr, request: &[u8]) -> Result<(Reader, Vec<u8>), Error> {
    let mut upstream = Reader::new(TcpStream::connect_timeout(&backend, HANDSHAKE)?)?;
    upstream.stream.write_all(request)?;
    let response = upstream.head()?;
    Ok((upstream, response))
}

impl Socket {
    fn new(mut reader: Reader, mask: bool) -> Result<Self, Error> {
        hirsel_host_tools::socket_option(reader.stream.set_read_timeout(None))?;
        let sender = Arc::new(Sender {
            stream: reader.stream.try_clone()?,
            close_sent: Mutex::new(false),
            mask,
        });
        let output = Arc::clone(&sender);
        let (messages, incoming) = mpsc::sync_channel(1);
        let task = thread::Builder::new().spawn(move || {
            while let Ok(message) = reader.message(&output) {
                let closing = matches!(message, Incoming::Close(_));
                if messages.send(message).is_err() {
                    break;
                }
                if closing {
                    break;
                }
            }
        })?;
        Ok(Self {
            sender,
            incoming,
            reader: Some(task),
        })
    }

    pub(super) fn open(backend: SocketAddr, request: &[u8]) -> Result<Self, Error> {
        let (reader, response) = upstream_upgrade(backend, request)?;
        if !response.starts_with(b"HTTP/1.1 101 ") {
            return Err("the place refused the WebSocket upgrade".into());
        }
        Self::new(reader, true)
    }

    pub(super) fn send(&self, raw: &[u8]) -> Result<(), Error> {
        self.sender.frame(2, raw)
    }

    pub(super) fn close(&self, payload: &[u8]) -> Result<(), Error> {
        self.sender.frame(8, payload)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.sender.stream.shutdown(Shutdown::Both);
        // An unread message must release a reader blocked on a full channel.
        drop(std::mem::replace(&mut self.incoming, mpsc::channel().1));
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub(super) fn relay_plain(client: TcpStream, backend: SocketAddr) -> io::Result<()> {
    let server = TcpStream::connect_timeout(&backend, HANDSHAKE)?;
    for socket in [&client, &server] {
        hirsel_host_tools::socket_option(socket.set_read_timeout(Some(CONTROL_POLL)))?;
        hirsel_host_tools::socket_option(socket.set_write_timeout(Some(CONTROL_POLL)))?;
    }
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = copy_plain(&client, &server);
        });
        copy_plain(&server, &client)
    })
}

fn copy_plain(mut input: &TcpStream, mut output: &TcpStream) -> io::Result<()> {
    fn retry(error: &io::Error) -> bool {
        matches!(
            error.kind(),
            io::ErrorKind::Interrupted | io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
        )
    }
    let result = (|| {
        let mut buf = [0; 8192];
        while !stopped() {
            let mut pending = match input.read(&mut buf) {
                Ok(0) => break,
                Ok(count) => &buf[..count],
                Err(error) if retry(&error) => continue,
                Err(error) => return Err(error),
            };
            while !pending.is_empty() && !stopped() {
                match output.write(pending) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(count) => pending = &pending[count..],
                    Err(error) if retry(&error) => (),
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = input.shutdown(Shutdown::Both);
        let _ = output.shutdown(Shutdown::Both);
    } else {
        let _ = output.shutdown(Shutdown::Write);
    }
    result
}

fn relay_http(mut client: Reader, addr: SocketAddr, request: String) -> Result<(), Error> {
    let mut server = TcpStream::connect_timeout(&addr, HANDSHAKE)?;
    hirsel_host_tools::socket_option(server.set_read_timeout(Some(HANDSHAKE)))?;
    hirsel_host_tools::socket_option(server.set_write_timeout(Some(HANDSHAKE)))?;
    for line in request.split("\r\n").take_while(|line| !line.is_empty()) {
        if !line
            .split_once(':')
            .is_some_and(|(name, _)| name.eq_ignore_ascii_case("Connection"))
        {
            write!(server, "{line}\r\n")?;
        }
    }
    server.write_all(b"Connection: close\r\n\r\n")?;
    server.write_all(&client.buffered)?;
    let upload = server.try_clone()?;
    let mut download = client.stream.try_clone()?;
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = io::copy(&mut client.stream, &mut &upload);
            let _ = upload.shutdown(Shutdown::Write);
        });
        let mut bytes = [0; 8192];
        while !STOP.load(std::sync::atomic::Ordering::Relaxed) {
            let count = server.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            download.write_all(&bytes[..count])?;
        }
        let _ = download.shutdown(Shutdown::Both);
        Ok(())
    })
}
