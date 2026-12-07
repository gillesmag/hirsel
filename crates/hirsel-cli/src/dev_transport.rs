use crate::call::url::{MESSAGE_LIMIT, MESSAGE_LIMIT_MIB};
use hirsel_client::live::{UPGRADE_HEAD_LIMIT, upgrade_head_end};
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    sync::{Arc, Mutex, TryLockError, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use super::{
    CONTROL_POLL, Error,
    channel::{self, DevChannel},
    session::Current,
    sse, stopped,
};

pub(super) enum DevChannelRoute {
    Script { head_only: bool },
    Events,
}

const HANDSHAKE: Duration = Duration::from_secs(5);
const CLIENT_IDLE_HEAD: Duration = Duration::from_secs(30);

pub(super) struct Rejoin<'a> {
    deadline: Instant,
    wait: &'a mpsc::Receiver<()>,
    stopped: &'a dyn Fn() -> bool,
}

impl<'a> Rejoin<'a> {
    pub(super) fn new(wait: &'a mpsc::Receiver<()>, stopped: &'a dyn Fn() -> bool) -> Self {
        Self {
            deadline: Instant::now() + HANDSHAKE,
            wait,
            stopped,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        if (self.stopped)() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "development stopped",
            ));
        }
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(rejoin_timeout)
    }

    fn io<T>(&self, mut operation: impl FnMut(Duration) -> io::Result<T>) -> io::Result<T> {
        loop {
            let wait = self.remaining()?.min(CONTROL_POLL);
            match operation(wait) {
                Err(error) if timed_out(&error) || error.kind() == io::ErrorKind::Interrupted => {}
                result => return result,
            }
        }
    }

    fn write(&self, mut stream: &TcpStream, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let count = self.io(|wait| {
                stream.set_write_timeout(Some(wait))?;
                stream.write(bytes)
            })?;
            if count == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            bytes = &bytes[count..];
        }
        self.remaining().map(|_| ())
    }

    pub(super) fn receive(&self, upstream: &Socket) -> Result<Incoming, Error> {
        loop {
            self.remaining()?;
            match upstream.incoming.try_recv() {
                Ok(message) => return Ok(message),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err("Place closed while restoring a development session".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            match self.wait.recv_timeout(self.remaining()?) {
                Ok(()) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(rejoin_timeout().into()),
                Err(error) => return Err(error.into()),
            }
        }
    }
}

fn rejoin_timeout() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "timed out restoring a development session",
    )
}

pub(super) struct Reader {
    pub(super) stream: TcpStream,
    buffered: Vec<u8>,
    /// A browser's client connection, which may stay idle before its request:
    /// reads wait until bytes arrive, the client closes, or dev stops. The
    /// Place's side must answer within `HANDSHAKE`.
    client: bool,
}

/// A socket read timeout. Linux and Darwin report it as EAGAIN.
fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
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
    fn new(stream: TcpStream, client: bool) -> Result<Self, Error> {
        hirsel_host_tools::socket_option(stream.set_nodelay(true))?;
        let wait = if client { CONTROL_POLL } else { HANDSHAKE };
        hirsel_host_tools::socket_option(stream.set_read_timeout(Some(wait)))?;
        hirsel_host_tools::socket_option(stream.set_write_timeout(Some(HANDSHAKE)))?;
        Ok(Self {
            stream,
            buffered: Vec::new(),
            client,
        })
    }

    /// Reads more bytes. False means the peer closed, or dev stopped while a
    /// client connection waited.
    fn fill(&mut self, rejoin: Option<&Rejoin<'_>>) -> Result<bool, Error> {
        let mut data = [0; 8192];
        if let Some(rejoin) = rejoin {
            let count = rejoin.io(|wait| {
                self.stream.set_read_timeout(Some(wait))?;
                self.stream.read(&mut data)
            })?;
            self.buffered.extend_from_slice(&data[..count]);
            return Ok(count != 0);
        }
        loop {
            match self.stream.read(&mut data) {
                Ok(0) => return Ok(false),
                Ok(count) => {
                    self.buffered.extend_from_slice(&data[..count]);
                    return Ok(true);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if self.client && timed_out(&error) => {
                    if stopped() {
                        return Ok(false);
                    }
                }
                Err(error) if timed_out(&error) => {
                    return Err(format!(
                        "the Place sent no reply within {} s",
                        HANDSHAKE.as_secs()
                    )
                    .into());
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    fn more(&mut self) -> Result<(), Error> {
        if self.fill(None)? {
            Ok(())
        } else {
            Err(io::Error::from(io::ErrorKind::UnexpectedEof).into())
        }
    }

    /// The next head, or None if the stream ended before its first byte.
    fn head(&mut self, rejoin: Option<&Rejoin<'_>>) -> Result<Option<Vec<u8>>, Error> {
        loop {
            if let Some(end) = upgrade_head_end(&self.buffered) {
                return Ok(Some(self.buffered.drain(..end).collect()));
            }
            if self.buffered.len() >= UPGRADE_HEAD_LIMIT {
                return Err(
                    format!("WebSocket request head exceeds {UPGRADE_HEAD_LIMIT} bytes").into(),
                );
            }
            if !self.fill(rejoin)? {
                if self.buffered.is_empty() {
                    return Ok(None);
                }
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
        }
    }

    /// Reads a client's request head under two bounds: `idle_timeout` before the
    /// first byte (closing cleanly on expiry so idle browser preconnects release
    /// their worker slot while waiting past `HANDSHAKE`), and total `head_timeout`
    /// once the first byte arrives so stalled or trickled heads cannot pin a slot.
    fn client_head(
        &mut self,
        idle_timeout: Duration,
        head_timeout: Duration,
    ) -> Result<Option<Vec<u8>>, Error> {
        let idle_deadline = Instant::now() + idle_timeout;
        let mut head_deadline = None;
        let mut data = [0; 8192];
        let result = loop {
            if let Some(end) = upgrade_head_end(&self.buffered) {
                break Ok(Some(self.buffered.drain(..end).collect()));
            }
            if self.buffered.len() >= UPGRADE_HEAD_LIMIT {
                break Err(
                    format!("WebSocket request head exceeds {UPGRADE_HEAD_LIMIT} bytes").into(),
                );
            }
            let remaining = head_deadline
                .unwrap_or(idle_deadline)
                .saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                if self.buffered.is_empty() {
                    break Ok(None);
                }
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out reading client request head",
                )
                .into());
            }
            hirsel_host_tools::socket_option(
                self.stream
                    .set_read_timeout(Some(remaining.min(CONTROL_POLL))),
            )?;
            match self.stream.read(&mut data) {
                Ok(0) => {
                    if self.buffered.is_empty() {
                        break Ok(None);
                    }
                    break Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }
                Ok(count) => {
                    head_deadline.get_or_insert_with(|| Instant::now() + head_timeout);
                    self.buffered.extend_from_slice(&data[..count]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) if timed_out(&error) => {
                    if stopped() {
                        break Ok(None);
                    }
                }
                Err(error) => break Err(error.into()),
            }
        };
        let _ = self.stream.set_read_timeout(Some(CONTROL_POLL));
        result
    }

    fn need(&mut self, size: usize) -> Result<(), Error> {
        while self.buffered.len() < size {
            self.more()?;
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
                    other.frame(8, &payload, None)?;
                    return Ok(Incoming::Close(payload));
                }
                9 => other.frame(10, &payload, None)?,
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
    fn frame(&self, opcode: u8, payload: &[u8], rejoin: Option<&Rejoin<'_>>) -> Result<(), Error> {
        let mut close_sent = if let Some(rejoin) = rejoin {
            loop {
                let left = rejoin.remaining()?;
                match self.close_sent.try_lock() {
                    Ok(guard) => break guard,
                    Err(TryLockError::WouldBlock) => {
                        thread::sleep(left.min(Duration::from_millis(1)))
                    }
                    Err(TryLockError::Poisoned(error)) => panic!("{error}"),
                }
            }
        } else {
            self.close_sent.lock().unwrap()
        };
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
        let write = |bytes: &[u8]| match rejoin {
            Some(rejoin) => {
                let result = rejoin.write(&self.stream, bytes);
                let reset = self.stream.set_write_timeout(Some(HANDSHAKE));
                result.and(reset)
            }
            None => (&self.stream).write_all(bytes),
        };
        if self.mask {
            let mut mask = [0; 4];
            SystemRandom::new()
                .fill(&mut mask)
                .map_err(|_| io::Error::other("WebSocket mask entropy unavailable"))?;
            head.extend_from_slice(&mask);
            head.extend(
                payload
                    .iter()
                    .enumerate()
                    .map(|(i, byte)| byte ^ mask[i % 4]),
            );
            write(&head)?;
        } else {
            write(&head)?;
            write(payload)?;
        }
        Ok(())
    }
}

/// A session's sockets and supervisor share one pending wakeup.
pub(super) struct Bell(mpsc::SyncSender<()>);

impl Bell {
    pub(super) fn new(sender: mpsc::SyncSender<()>) -> Self {
        Self(sender)
    }

    pub(super) fn ring(&self) {
        let _ = self.0.try_send(());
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
    /// The client's request, or None if the client closed an idle connection
    /// or dev stopped before the request arrived.
    pub(super) fn read(stream: TcpStream) -> Result<Option<Self>, Error> {
        Self::read_within(stream, CLIENT_IDLE_HEAD, HANDSHAKE)
    }

    fn read_within(
        stream: TcpStream,
        idle_timeout: Duration,
        head_timeout: Duration,
    ) -> Result<Option<Self>, Error> {
        let mut reader = Reader::new(stream, true)?;
        Ok(reader
            .client_head(idle_timeout, head_timeout)?
            .map(|head| Self { reader, head }))
    }

    /// The request target: the second word of the request line.
    pub(super) fn target(&self) -> Option<&[u8]> {
        let line = self.head.split(|&byte| byte == b'\n').next()?;
        line.split(|&byte| byte == b' ').nth(1)
    }

    pub(super) fn not_found(mut self) -> Result<(), Error> {
        self.reader.stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
        )?;
        Ok(())
    }

    /// Passes a request to a plain program's backend as bytes. A WebSocket
    /// upgrade keeps the connection; any other request ends it, so the next
    /// request on the browser's connection is routed again.
    pub(super) fn pass_through(self, backend: SocketAddr) -> Result<(), Error> {
        let Self { reader, head } = self;
        if !is_websocket(&head) {
            return relay_http(reader, backend, String::from_utf8(head)?);
        }
        let mut server = TcpStream::connect_timeout(&backend, HANDSHAKE)?;
        server.write_all(&head)?;
        server.write_all(&reader.buffered)?;
        Ok(relay_streams(reader.stream, server)?)
    }

    pub(super) fn manifest_request(&self, key: Option<&str>) -> Option<bool> {
        let line = self.head.split(|&byte| byte == b'\n').next()?;
        let mut words = line.split(|&byte| byte == b' ');
        let head_only = match words.next()? {
            b"GET" => false,
            b"HEAD" => true,
            _ => return None,
        };
        let target = words.next()?;
        if words.next()? != b"HTTP/1.1\r" || words.next().is_some() {
            return None;
        }
        let own = b"/hirsel/manifest.json";
        let keyed = key.is_some_and(|key| {
            target
                .strip_prefix(b"/place/")
                .and_then(|path| path.strip_prefix(key.as_bytes()))
                == Some(own.as_slice())
        });
        if target != own && !keyed {
            return None;
        }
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

    pub(super) fn dev_channel_request(&self) -> Option<DevChannelRoute> {
        let line = self.head.split(|&byte| byte == b'\n').next()?;
        let mut words = line.split(|&byte| byte == b' ');
        let head_only = match words.next()? {
            b"GET" => false,
            b"HEAD" => true,
            _ => return None,
        };
        let target = words.next()?;
        let path = target
            .split(|&byte| byte == b'?' || byte == b'#')
            .next()
            .unwrap_or(target);
        if words.next()? != b"HTTP/1.1\r" || words.next().is_some() || is_websocket(&self.head) {
            return None;
        }
        if path == channel::SCRIPT_PATH.as_bytes() {
            return Some(DevChannelRoute::Script { head_only });
        }
        if !head_only && path == channel::EVENTS_PATH.as_bytes() {
            return Some(DevChannelRoute::Events);
        }
        None
    }

    pub(super) fn serve_dev_script(mut self, head_only: bool) -> Result<(), Error> {
        DevChannel::serve_script(&mut self.reader.stream, head_only)?;
        Ok(())
    }

    pub(super) fn serve_dev_events(mut self, channel: &DevChannel) -> Result<(), Error> {
        channel.serve_events(&mut self.reader.stream)?;
        Ok(())
    }

    pub(super) fn forward(
        self,
        backend: SocketAddr,
        current: &Current,
        inject_dev: bool,
    ) -> Result<Option<Upgrade>, Error> {
        let Self { mut reader, head } = self;
        if !is_websocket(&head) {
            let request = String::from_utf8(head)?;
            if request.starts_with("GET ") {
                relay_http_inspect(reader, backend, request, current, inject_dev)?;
            } else {
                relay_http(reader, backend, request)?;
            }
            return Ok(None);
        }
        let (mut upstream, response) = upstream_upgrade(backend, &head, None)?;
        reader.stream.write_all(&response)?;
        if !response.starts_with(b"HTTP/1.1 101 ") {
            reader.stream.write_all(&upstream.buffered)?;
            io::copy(&mut upstream.stream, &mut reader.stream)?;
            return Ok(None);
        }
        let (bell, wait) = mpsc::sync_channel(1);
        let bell = Arc::new(Bell(bell));
        Ok(Some(Upgrade {
            client: Socket::new(reader, false, Arc::clone(&bell))?,
            upstream: Socket::new(upstream, true, Arc::clone(&bell))?,
            request: head,
            bell,
            wait,
        }))
    }
}

pub(super) struct Upgrade {
    pub(super) client: Socket,
    pub(super) upstream: Socket,
    pub(super) request: Vec<u8>,
    /// Rung by both sockets and by every upstream the session opens later.
    pub(super) bell: Arc<Bell>,
    pub(super) wait: mpsc::Receiver<()>,
}

fn upstream_upgrade(
    backend: SocketAddr,
    request: &[u8],
    rejoin: Option<&Rejoin<'_>>,
) -> Result<(Reader, Vec<u8>), Error> {
    let stream = match rejoin {
        Some(rejoin) => rejoin.io(|wait| TcpStream::connect_timeout(&backend, wait))?,
        None => TcpStream::connect_timeout(&backend, HANDSHAKE)?,
    };
    let mut upstream = Reader::new(stream, false)?;
    if let Some(rejoin) = rejoin {
        rejoin.write(&upstream.stream, request)?;
        upstream.stream.set_write_timeout(Some(HANDSHAKE))?;
    } else {
        upstream.stream.write_all(request)?;
    }
    let response = upstream
        .head(rejoin)?
        .ok_or("the Place closed the connection before answering the WebSocket upgrade")?;
    Ok((upstream, response))
}

impl Socket {
    fn new(mut reader: Reader, mask: bool, bell: Arc<Bell>) -> Result<Self, Error> {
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
                bell.ring();
                if closing {
                    break;
                }
            }
            // The channel disconnects when this thread returns; ring after that.
            drop(messages);
            bell.ring();
        })?;
        Ok(Self {
            sender,
            incoming,
            reader: Some(task),
        })
    }

    pub(super) fn open(
        backend: SocketAddr,
        request: &[u8],
        bell: Arc<Bell>,
        rejoin: &Rejoin<'_>,
    ) -> Result<Self, Error> {
        let (reader, response) = upstream_upgrade(backend, request, Some(rejoin))?;
        if !response.starts_with(b"HTTP/1.1 101 ") {
            return Err("the place refused the WebSocket upgrade".into());
        }
        rejoin.remaining()?;
        Self::new(reader, true, bell)
    }

    pub(super) fn send(&self, raw: &[u8]) -> Result<(), Error> {
        self.sender.frame(2, raw, None)
    }

    pub(super) fn send_rejoin(&self, raw: &[u8], rejoin: &Rejoin<'_>) -> Result<(), Error> {
        self.sender.frame(2, raw, Some(rejoin))
    }

    pub(super) fn close(&self, payload: &[u8]) -> Result<(), Error> {
        self.sender.frame(8, payload, None)
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.sender.stream.shutdown(Shutdown::Both);
        // An unread message must release a reader blocked on a full channel.
        drop(std::mem::replace(&mut self.incoming, mpsc::channel().1));
        if let Some(reader) = self.reader.take() {
            #[expect(
                clippy::disallowed_methods,
                reason = "joined in drop: resuming the panic mid-unwind would abort, and the panic hook already reported it"
            )]
            let _ = reader.join();
        }
    }
}

pub(super) fn relay_plain(client: TcpStream, backend: SocketAddr) -> io::Result<()> {
    relay_streams(client, TcpStream::connect_timeout(&backend, HANDSHAKE)?)
}

fn relay_streams(client: TcpStream, server: TcpStream) -> io::Result<()> {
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
        error.kind() == io::ErrorKind::Interrupted || timed_out(error)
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

fn relay_http(client: Reader, addr: SocketAddr, request: String) -> Result<(), Error> {
    let mut server = TcpStream::connect_timeout(&addr, HANDSHAKE)?;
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
    // A response may take any time to start and may pause between bytes (a
    // long poll or event stream): the relay waits for it until dev stops.
    for socket in [&client.stream, &server] {
        hirsel_host_tools::socket_option(socket.set_read_timeout(Some(CONTROL_POLL)))?;
        hirsel_host_tools::socket_option(socket.set_write_timeout(Some(CONTROL_POLL)))?;
    }
    thread::scope(|scope| {
        scope.spawn(|| {
            let _ = copy_plain(&client.stream, &server);
        });
        let download = copy_plain(&server, &client.stream);
        let _ = client.stream.shutdown(Shutdown::Both);
        download
    })?;
    Ok(())
}

fn header_value<'a>(head: &'a [u8], name: &str) -> Option<&'a str> {
    let text = std::str::from_utf8(head).ok()?;
    for line in text.split("\r\n").skip(1) {
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.trim().eq_ignore_ascii_case(name)
        {
            return Some(value.trim());
        }
    }
    None
}

fn is_html_content_type(head: &[u8]) -> bool {
    header_value(head, "Content-Type").is_some_and(|value| {
        let mime = value.split(';').next().unwrap_or("").trim();
        mime.eq_ignore_ascii_case("text/html")
    })
}

fn is_sse_content_type(head: &[u8]) -> bool {
    header_value(head, "Content-Type").is_some_and(|value| {
        let mime = value.split(';').next().unwrap_or("").trim();
        mime.eq_ignore_ascii_case("text/event-stream")
    })
}

fn is_unencoded(head: &[u8]) -> bool {
    match header_value(head, "Content-Encoding") {
        None => true,
        Some(value) => value.eq_ignore_ascii_case("identity"),
    }
}

fn is_chunked(head: &[u8]) -> bool {
    header_value(head, "Transfer-Encoding")
        .is_some_and(|value| value.to_ascii_lowercase().contains("chunked"))
}

fn decode_chunked(mut raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let crlf = raw.windows(2).position(|w| w == b"\r\n")?;
        let size_str = std::str::from_utf8(&raw[..crlf])
            .ok()?
            .split(';')
            .next()?
            .trim();
        let size = usize::from_str_radix(size_str, 16).ok()?;
        raw = &raw[crlf + 2..];
        if size == 0 {
            return Some(out);
        }
        if raw.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&raw[..size]);
        raw = &raw[size + 2..];
    }
}

fn relay_http_inspect(
    mut client: Reader,
    addr: SocketAddr,
    request: String,
    current: &Current,
    inject_dev: bool,
) -> Result<(), Error> {
    let mut server = TcpStream::connect_timeout(&addr, HANDSHAKE)?;
    hirsel_host_tools::socket_option(server.set_write_timeout(Some(HANDSHAKE)))?;
    // One write. An injected body must stay rewritable, so neither keep-alive
    // nor (when injecting) a content coding is negotiated with the Place.
    let mut head = String::with_capacity(request.len() + 32);
    for line in request.split("\r\n").take_while(|line| !line.is_empty()) {
        if !line.split_once(':').is_some_and(|(name, _)| {
            name.eq_ignore_ascii_case("Connection")
                || (inject_dev && name.eq_ignore_ascii_case("Accept-Encoding"))
        }) {
            head.push_str(line);
            head.push_str("\r\n");
        }
    }
    head.push_str("Connection: close\r\n\r\n");
    let mut head = head.into_bytes();
    head.extend_from_slice(&client.buffered);
    server.write_all(&head)?;
    hirsel_host_tools::socket_option(server.set_read_timeout(Some(CONTROL_POLL)))?;
    hirsel_host_tools::socket_option(server.set_write_timeout(Some(CONTROL_POLL)))?;
    hirsel_host_tools::socket_option(client.stream.set_read_timeout(Some(CONTROL_POLL)))?;
    hirsel_host_tools::socket_option(client.stream.set_write_timeout(Some(CONTROL_POLL)))?;

    let mut head_buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(end) = upgrade_head_end(&head_buf) {
            break end;
        }
        if stopped() {
            return Ok(());
        }
        match server.read(&mut chunk) {
            Ok(0) => {
                if !head_buf.is_empty() {
                    let _ = client.stream.write_all(&head_buf);
                }
                let _ = client.stream.shutdown(Shutdown::Both);
                return Ok(());
            }
            Ok(n) => {
                head_buf.extend_from_slice(&chunk[..n]);
                if head_buf.len() >= UPGRADE_HEAD_LIMIT {
                    break head_buf.len();
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted || timed_out(&error) => {}
            Err(error) => return Err(error.into()),
        }
    };
    let head = &head_buf[..head_end];
    let rest = &head_buf[head_end..];
    let ok = head.starts_with(b"HTTP/1.1 200 ");
    if ok && is_sse_content_type(head) {
        return sse::relay_sse(client, server, head, rest, is_chunked(head), current);
    }
    if !inject_dev || !ok || !is_html_content_type(head) || !is_unencoded(head) {
        client.stream.write_all(head)?;
        client.stream.write_all(rest)?;
        let download = copy_plain(&server, &client.stream);
        let _ = client.stream.shutdown(Shutdown::Both);
        download?;
        return Ok(());
    }
    let content_length =
        header_value(head, "Content-Length").and_then(|value| value.parse::<usize>().ok());
    let chunked = is_chunked(head);
    let mut raw_body = rest.to_vec();
    while !stopped() {
        if let Some(expected) = content_length
            && raw_body.len() >= expected
        {
            raw_body.truncate(expected);
            break;
        }
        if chunked && decode_chunked(&raw_body).is_some() {
            break;
        }
        match server.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => raw_body.extend_from_slice(&chunk[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted || timed_out(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let decoded = if chunked {
        decode_chunked(&raw_body).unwrap_or(raw_body)
    } else {
        raw_body
    };
    let injected = channel::inject_html(&decoded);
    let head_text = std::str::from_utf8(head)?;
    let mut out_head = Vec::with_capacity(head.len() + 64);
    for (i, line) in head_text
        .split("\r\n")
        .take_while(|line| !line.is_empty())
        .enumerate()
    {
        if i > 0
            && line.split_once(':').is_some_and(|(name, _)| {
                name.eq_ignore_ascii_case("Content-Length")
                    || name.eq_ignore_ascii_case("Transfer-Encoding")
                    || name.eq_ignore_ascii_case("Connection")
            })
        {
            continue;
        }
        write!(out_head, "{line}\r\n")?;
    }
    write!(
        out_head,
        "Connection: close\r\nContent-Length: {}\r\n\r\n",
        injected.len()
    )?;
    client.stream.write_all(&out_head)?;
    client.stream.write_all(&injected)?;
    let _ = client.stream.shutdown(Shutdown::Both);
    Ok(())
}

#[cfg(test)]
#[path = "dev_transport/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "dev_transport/rejoin_tests.rs"]
mod rejoin_tests;
