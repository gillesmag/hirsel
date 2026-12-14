//! APP-6/APP-7 dev Front for `app.route_tool`: one stable loopback origin that serves each
//! route-tool site path from its tool's current ready upstream, across tool restarts.
//!
//! Every request is checked before any upstream is touched, with the public Front's route
//! policy (HTTP "Public Front route policy", LAUNCH reserved `/place`): a missing, repeated or
//! malformed Host is 400, an unknown host 421, a noncanonical target 400, `/place` and a private
//! path 404, and a path outside every route-tool prefix 404. A prefix ends at a segment
//! boundary, so `/ui` serves `/ui` and `/ui/...` but never `/uiextra`. A routed request goes to
//! the upstream the [`ReadyGate`] holds for its input now; while the tool is starting or
//! restarting the answer is 503.
//!
//! One client connection carries one checked request, so no unchecked request reaches a tool:
//! a plain request is sent with `Connection: close` and nothing more is read from the client,
//! and a WebSocket upgrade becomes a byte tunnel only when the upstream answers 101.
//!
//! The origin admits at most [`MAX_LIVE`] connections and answers 503 beyond that. It owns
//! every connection it admits: when it stops it closes each one's sockets, blocked tunnels
//! included, and joins its thread.
use super::ready::ReadyGate;
use hirsel_core_driver::app::{CheckedPlan, Kind, Protocol};
use hirsel_rt_kernel::Joined as _;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

/// Live client connections one origin serves at once.
pub const MAX_LIVE: usize = 64;
const MAX_HEAD: usize = 64 * 1024;
const MAX_HEADERS: usize = 128;
const CLIENT_READ: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(2);
/// Headers that describe the client's connection, replaced by `Connection: close`.
const HOP: [&str; 3] = ["connection", "keep-alive", "proxy-connection"];

/// One `app.route_tool` site path and the ready input its tool announces on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    /// Normalized (lowercase) host.
    pub host: String,
    pub prefix: String,
    pub input: String,
}

struct Table {
    routes: Vec<Route>,
    /// `(host, path)` declared with `http.private_path`.
    private: Vec<(String, String)>,
    upstreams: Mutex<BTreeMap<String, SocketAddr>>,
}

/// The session's route-tool Front. Clones share one route table and one upstream view.
#[derive(Clone)]
pub struct Front {
    table: Arc<Table>,
}

impl Front {
    pub fn new(routes: Vec<Route>, private: Vec<(String, String)>) -> Self {
        Self {
            table: Arc::new(Table {
                routes,
                private,
                upstreams: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    /// The route tools and private paths of a checked plan.
    pub fn from_checked(plan: &CheckedPlan) -> Self {
        let routes = plan
            .own
            .tools
            .iter()
            .filter(|f| f.kind == Kind::RouteTool)
            .map(|f| Route {
                host: f.slot.to_ascii_lowercase(),
                prefix: f.value.clone(),
                input: super::plan::route_input(&f.slot, &f.value),
            })
            .collect();
        let private = plan
            .provenance
            .iter()
            .map(|(f, _)| f)
            .filter(|f| f.kind == Kind::Publish && f.protocol == Protocol::Http && f.required)
            .map(|f| (f.slot.to_ascii_lowercase(), f.value.clone()))
            .collect();
        Self::new(routes, private)
    }

    pub fn is_empty(&self) -> bool {
        self.table.routes.is_empty()
    }

    /// Serve from the gate's current upstream for every route: a generation that restarted
    /// and has not announced again leaves service.
    pub fn sync(&self, gate: &ReadyGate) {
        let mut upstreams = self.table.upstreams.lock().unwrap();
        for r in &self.table.routes {
            match gate.upstream(&r.input).and_then(endpoint_address) {
                Some(address) => upstreams.insert(r.input.clone(), address),
                None => upstreams.remove(&r.input),
            };
        }
    }

    /// Accept on `listener` until `stop`, one owned thread per admitted client connection.
    /// Returns once every admitted connection is closed and its thread joined.
    pub fn serve(&self, listener: TcpListener, stop: &dyn Fn() -> bool) -> io::Result<()> {
        self.serve_with(listener, stop, MAX_LIVE)
    }

    fn serve_with(
        &self,
        listener: TcpListener,
        stop: &dyn Fn() -> bool,
        max: usize,
    ) -> io::Result<()> {
        listener.set_nonblocking(true)?;
        let mut live = Live(Vec::new());
        while !stop() {
            live.reap();
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false)?;
                    if live.0.len() >= max {
                        // Read what the client already sent so the close carries the answer.
                        stream.set_nonblocking(true)?;
                        let _ = stream.read(&mut [0u8; 4096]);
                        stream.set_nonblocking(false)?;
                        let _ = refuse(&mut stream, 503);
                        continue;
                    }
                    let held = Arc::new(Held::default());
                    held.hold(&stream)?;
                    let (front, owned) = (self.clone(), held.clone());
                    let thread = std::thread::Builder::new()
                        .name("hirsel-dev-front".into())
                        .spawn(move || {
                            let _ = front.exchange(stream, &owned);
                        })?;
                    live.0.push((thread, held));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// The route for one request, or the status that refuses it.
    pub(super) fn route(&self, host: &str, target: &str) -> Result<&Route, u16> {
        let host = authority_host(host).ok_or(400u16)?;
        if !self.table.routes.iter().any(|r| r.host == host) {
            return Err(421);
        }
        let path = canonical_path(target).ok_or(400u16)?;
        if under(path, "/place")
            || self
                .table
                .private
                .iter()
                .any(|(h, p)| *h == host && under(path, p))
        {
            return Err(404);
        }
        self.table
            .routes
            .iter()
            .filter(|r| r.host == host && under(path, &r.prefix))
            .max_by_key(|r| r.prefix.len())
            .ok_or(404)
    }

    fn exchange(&self, mut client: TcpStream, held: &Held) -> io::Result<()> {
        client.set_read_timeout(Some(CLIENT_READ))?;
        let (buf, head) = match read_head(&mut client)? {
            Head::Complete(buf, head) => (buf, head),
            Head::TooLarge => return refuse(&mut client, 431),
            Head::Closed => return Ok(()),
        };
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        if !matches!(
            request.parse(&buf[..head]),
            Ok(httparse::Status::Complete(_))
        ) {
            return refuse(&mut client, 400);
        }
        let (Some(method), Some(target), Some(version)) =
            (request.method, request.path, request.version)
        else {
            return refuse(&mut client, 400);
        };
        let values = |name: &'static str| {
            request
                .headers
                .iter()
                .filter(move |h| h.name.eq_ignore_ascii_case(name))
                .map(|h| h.value)
        };
        let hosts: Vec<&[u8]> = values("host").collect();
        let [host] = hosts[..] else {
            return refuse(&mut client, 400);
        };
        let Ok(host) = std::str::from_utf8(host) else {
            return refuse(&mut client, 400);
        };
        let input = match self.route(host, target) {
            Ok(route) => route.input.clone(),
            Err(code) => return refuse(&mut client, code),
        };
        let upgrade = values("upgrade").next().is_some()
            && values("connection").any(|v| tokens(v).any(|t| t.eq_ignore_ascii_case("upgrade")));
        let lengths: Vec<&[u8]> = values("content-length").collect();
        let encodings: Vec<&[u8]> = values("transfer-encoding").collect();
        let framing = match (&lengths[..], &encodings[..]) {
            ([], []) => Framing::Length(0),
            ([n], []) => match std::str::from_utf8(n).ok().and_then(|n| n.parse().ok()) {
                Some(n) => Framing::Length(n),
                None => return refuse(&mut client, 400),
            },
            ([], [te]) if te.eq_ignore_ascii_case(b"chunked") => Framing::Chunked,
            _ => return refuse(&mut client, 400),
        };
        let upstream = self.table.upstreams.lock().unwrap().get(&input).copied();
        let Some(mut up) = upstream.and_then(|a| TcpStream::connect_timeout(&a, CONNECT).ok())
        else {
            return refuse(&mut client, 503);
        };
        held.hold(&up)?;
        if upgrade {
            client.set_read_timeout(None)?;
            // Only the checked head goes ahead of the answer: bytes the client sent after it
            // are tunnel data after a 101 and are never sent at all otherwise.
            up.write_all(&buf[..head])?;
            let (answer, at) = match read_head(&mut up)? {
                Head::Complete(answer, at) => (answer, at),
                _ => return refuse(&mut client, 503),
            };
            client.write_all(&answer)?;
            if status(&answer[..at]) == Some(101) {
                up.write_all(&buf[head..])?;
                return splice(client, up);
            }
        } else {
            let mut sent = format!("{method} {target} HTTP/1.{version}\r\n").into_bytes();
            for h in request
                .headers
                .iter()
                .filter(|h| !HOP.iter().any(|n| h.name.eq_ignore_ascii_case(n)))
            {
                sent.extend_from_slice(h.name.as_bytes());
                sent.extend_from_slice(b": ");
                sent.extend_from_slice(h.value);
                sent.extend_from_slice(b"\r\n");
            }
            sent.extend_from_slice(b"Connection: close\r\n\r\n");
            up.write_all(&sent)?;
            let mut body = BufReader::new(io::Cursor::new(&buf[head..]).chain(client.try_clone()?));
            match framing {
                Framing::Length(n) => {
                    if io::copy(&mut (&mut body).take(n), &mut up)? != n {
                        return Ok(());
                    }
                }
                Framing::Chunked => relay_chunked(&mut body, &mut up)?,
            }
        }
        // Nothing more from this client reaches the upstream, which closes after its answer.
        // The upstream's write side stays open: a server may read a half-close as a cancel.
        io::copy(&mut up, &mut client)?;
        let _ = client.shutdown(Shutdown::Both);
        Ok(())
    }
}

/// The sockets of one admitted connection, closed when the origin stops.
#[derive(Default)]
struct Held(Mutex<Sockets>);

#[derive(Default)]
struct Sockets {
    closed: bool,
    streams: Vec<TcpStream>,
}

impl Held {
    /// Own `stream` until [`Held::close`]; one that arrives after the close is closed at once.
    fn hold(&self, stream: &TcpStream) -> io::Result<()> {
        let mut sockets = self.0.lock().unwrap();
        if sockets.closed {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(io::Error::other("the dev front stopped"));
        }
        sockets.streams.push(stream.try_clone()?);
        Ok(())
    }

    /// Close every held socket, which ends any read or write blocked on it.
    fn close(&self) {
        let mut sockets = self.0.lock().unwrap();
        sockets.closed = true;
        for stream in sockets.streams.drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// The origin's admitted connections. Dropping it closes and joins every one.
struct Live(Vec<(JoinHandle<()>, Arc<Held>)>);

impl Live {
    fn reap(&mut self) {
        let (done, live) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(|(thread, _)| thread.is_finished());
        self.0 = live;
        for (thread, _) in done {
            thread.joined();
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        for (_, held) in &self.0 {
            held.close();
        }
        for (thread, _) in self.0.drain(..) {
            #[expect(
                clippy::disallowed_methods,
                reason = "joined in drop: resuming the panic mid-unwind would abort, and the panic hook already reported it"
            )]
            let _ = thread.join();
        }
    }
}

enum Framing {
    Length(u64),
    Chunked,
}

enum Head {
    /// The bytes read and the length of the head, through its blank line.
    Complete(Vec<u8>, usize),
    TooLarge,
    Closed,
}

fn read_head(stream: &mut TcpStream) -> io::Result<Head> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            return Ok(Head::Complete(buf, i + 4));
        }
        if buf.len() > MAX_HEAD {
            return Ok(Head::TooLarge);
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(Head::Closed),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn status(head: &[u8]) -> Option<u16> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut response = httparse::Response::new(&mut headers);
    match response.parse(head) {
        Ok(httparse::Status::Complete(_)) => response.code,
        _ => None,
    }
}

fn tokens(value: &[u8]) -> impl Iterator<Item = &str> {
    std::str::from_utf8(value)
        .unwrap_or("")
        .split(',')
        .map(str::trim)
}

/// Copy one chunked body, chunk sizes and trailers included, and nothing after it.
fn relay_chunked(body: &mut impl BufRead, up: &mut impl Write) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "malformed chunked body");
    let mut line = Vec::new();
    loop {
        line.clear();
        body.by_ref().take(1024).read_until(b'\n', &mut line)?;
        if !line.ends_with(b"\n") {
            return Err(bad());
        }
        up.write_all(&line)?;
        let size = std::str::from_utf8(&line)
            .ok()
            .and_then(|l| l.split([';', '\r', '\n']).next())
            .and_then(|s| u64::from_str_radix(s.trim(), 16).ok())
            .ok_or_else(bad)?;
        if size == 0 {
            loop {
                line.clear();
                body.by_ref().take(1024).read_until(b'\n', &mut line)?;
                if !line.ends_with(b"\n") {
                    return Err(bad());
                }
                up.write_all(&line)?;
                if line == b"\r\n" || line == b"\n" {
                    return Ok(());
                }
            }
        }
        let want = size.checked_add(2).ok_or_else(bad)?;
        if io::copy(&mut body.by_ref().take(want), up)? != want {
            return Err(bad());
        }
    }
}

/// Tunnel an upgraded connection both ways until the upstream ends it, then close both, so a
/// tool restart closes the client's WebSocket. Closing both also ends the inbound copy.
fn splice(client: TcpStream, up: TcpStream) -> io::Result<()> {
    let (mut client_in, mut up_out) = (client.try_clone()?, up.try_clone()?);
    let inbound = std::thread::Builder::new()
        .name("hirsel-dev-front-in".into())
        .spawn(move || {
            let _ = io::copy(&mut client_in, &mut up_out);
            let _ = up_out.shutdown(Shutdown::Write);
        })?;
    let (mut up_in, mut client_out) = (up, client);
    let _ = io::copy(&mut up_in, &mut client_out);
    let _ = client_out.shutdown(Shutdown::Both);
    let _ = up_in.shutdown(Shutdown::Both);
    inbound.joined();
    Ok(())
}

fn refuse(client: &mut TcpStream, code: u16) -> io::Result<()> {
    let reason = match code {
        400 => "Bad Request",
        404 => "Not Found",
        421 => "Misdirected Request",
        431 => "Request Header Fields Too Large",
        _ => "Service Unavailable",
    };
    let retry = if code == 503 {
        "Retry-After: 1\r\n"
    } else {
        ""
    };
    write!(
        client,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n{retry}Connection: close\r\n\r\n{reason}\n",
        reason.len() + 1
    )?;
    let _ = client.shutdown(Shutdown::Both);
    Ok(())
}

/// A ready endpoint's socket address (`http://` or `tcp://`, loopback by the gate).
fn endpoint_address(endpoint: &str) -> Option<SocketAddr> {
    endpoint.split_once("://")?.1.parse().ok()
}

/// The lowercase host of a Host field value, without its port and one trailing dot.
fn authority_host(value: &str) -> Option<String> {
    let value = value.trim_matches([' ', '\t']);
    if value.is_empty()
        || value
            .bytes()
            .any(|b| b <= b' ' || b == b',' || b == b'/' || b == b'@')
    {
        return None;
    }
    let (host, port) = match value.strip_prefix('[') {
        Some(rest) => {
            let (host, after) = rest.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match value.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        },
    };
    if port.is_some_and(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// The path of an origin-form target in canonical form, or `None` when the Front refuses it:
/// empty interior segments, dot segments, backslashes, fragments, encoded separators, escaped
/// unreserved characters and noncanonical percent escapes.
fn canonical_path(target: &str) -> Option<&str> {
    let path = target.split_once('?').map_or(target, |(p, _)| p);
    if !path.starts_with('/') || path.contains(['#', '\\']) {
        return None;
    }
    let segments: Vec<&str> = path[1..].split('/').collect();
    let last = segments.len() - 1;
    for (i, s) in segments.iter().enumerate() {
        if (s.is_empty() && i != last) || *s == "." || *s == ".." {
            return None;
        }
    }
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            if !hex
                .iter()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(b))
            {
                return None;
            }
            let decoded = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            if decoded.is_ascii_alphanumeric() || b"-._~/\\".contains(&decoded) {
                return None;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    Some(path)
}

/// `path` is `prefix` or below it; a prefix ends at a segment boundary.
fn under(path: &str, prefix: &str) -> bool {
    let prefix = prefix.trim_end_matches('/');
    prefix.is_empty()
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests;
