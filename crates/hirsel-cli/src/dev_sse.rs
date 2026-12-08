//! Fast-recovery SSE (`text/event-stream`) proxy relay for `hirsel dev`.
use super::{
    CONTROL_POLL, Error, channel,
    session::Current,
    stopped,
    transport::{Bell, Reader},
};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, TcpStream},
    sync::{Arc, mpsc},
    time::Duration,
};

const SSE_POLL: Duration = Duration::from_millis(25);
const RETRY_HINT: &[u8] = b"retry: 50\n\n";

fn timed_out(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// Decodes an HTTP `Transfer-Encoding: chunked` byte stream incrementally.
#[derive(Default)]
struct ChunkDecoder {
    buf: Vec<u8>,
    remaining: usize,
    expect_crlf: bool,
    done: bool,
}

impl ChunkDecoder {
    fn feed(&mut self, input: &[u8]) -> Vec<u8> {
        if self.done {
            return Vec::new();
        }
        self.buf.extend_from_slice(input);
        let mut out = Vec::new();
        loop {
            if self.expect_crlf {
                if self.buf.len() < 2 {
                    break;
                }
                if &self.buf[..2] == b"\r\n" {
                    self.buf.drain(..2);
                }
                self.expect_crlf = false;
            }
            if self.remaining > 0 {
                let take = self.remaining.min(self.buf.len());
                if take == 0 {
                    break;
                }
                out.extend_from_slice(&self.buf[..take]);
                self.buf.drain(..take);
                self.remaining -= take;
                if self.remaining == 0 {
                    self.expect_crlf = true;
                }
                continue;
            }
            let Some(crlf) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let line = std::str::from_utf8(&self.buf[..crlf]).ok();
            let size = line
                .and_then(|s| s.split(';').next())
                .and_then(|s| usize::from_str_radix(s.trim(), 16).ok());
            self.buf.drain(..crlf + 2);
            let Some(size) = size else {
                self.done = true;
                break;
            };
            if size == 0 {
                self.done = true;
                break;
            }
            self.remaining = size;
        }
        out
    }
}

fn write_all_checked(stream: &mut TcpStream, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() && !stopped() {
        match stream.write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(err) if err.kind() == io::ErrorKind::Interrupted || timed_out(&err) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn close_delimited_head(head: &[u8]) -> Result<Vec<u8>, Error> {
    let head_text = std::str::from_utf8(head)?;
    let mut out = Vec::with_capacity(head.len() + 32);
    for (i, line) in head_text
        .split("\r\n")
        .take_while(|line| !line.is_empty())
        .enumerate()
    {
        if i > 0
            && line.split_once(':').is_some_and(|(name, _)| {
                name.eq_ignore_ascii_case("Transfer-Encoding")
                    || name.eq_ignore_ascii_case("Content-Length")
                    || name.eq_ignore_ascii_case("Connection")
            })
        {
            continue;
        }
        write!(out, "{line}\r\n")?;
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    Ok(out)
}

struct Events {
    pending: Vec<u8>,
    line_start: usize,
    after_cr: bool,
    first_line: bool,
}

impl Events {
    fn new() -> Self {
        Self {
            pending: Vec::new(),
            line_start: 0,
            after_cr: false,
            first_line: true,
        }
    }

    fn forward(&mut self, client: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
        let start = self.pending.len();
        self.pending.extend_from_slice(bytes);
        let mut complete = 0;
        for (i, &byte) in (start..).zip(bytes) {
            // CR already ended the line. An LF after it belongs to that same
            // terminator, even when it arrives in another read or HTTP chunk.
            let after_cr = std::mem::replace(&mut self.after_cr, byte == b'\r');
            if after_cr && byte == b'\n' {
                if complete == i {
                    complete = i + 1;
                }
                self.line_start = i + 1;
                continue;
            }
            if matches!(byte, b'\r' | b'\n') {
                if self.line_start == i || self.first_line && self.pending[..i] == *b"\xef\xbb\xbf"
                {
                    complete = i + 1;
                }
                self.line_start = i + 1;
                self.first_line = false;
            }
        }
        if complete > 0 {
            write_all_checked(client, &self.pending[..complete])?;
            client.flush()?;
            self.pending.drain(..complete);
            self.line_start -= complete;
        }
        Ok(())
    }
}

/// Streams a `text/event-stream` response for as long as the Place keeps it:
/// a resident switch decides which reads survive. When the stream ends, the
/// client is held until a generation serves, then told `retry: 50` and closed,
/// so the browser's EventSource reconnects at once to a ready Place.
pub(super) fn relay_sse(
    mut client: Reader,
    mut server: TcpStream,
    head: &[u8],
    rest: &[u8],
    mut body: Body,
    current: &Current,
) -> Result<(), Error> {
    let (bell_tx, wait) = mpsc::sync_channel(1);
    let bell = Arc::new(Bell::new(bell_tx));
    current.lock().unwrap().watch(&bell);

    hirsel_host_tools::socket_option(server.set_read_timeout(Some(SSE_POLL)))?;
    hirsel_host_tools::socket_option(client.stream.set_write_timeout(Some(CONTROL_POLL)))?;

    let head = close_delimited_head(head)?;
    write_all_checked(&mut client.stream, &head)?;
    let mut events = Events::new();
    if body.forward(&mut client.stream, &mut events, rest).is_err() {
        return Ok(());
    }

    let mut buf = [0u8; 8192];
    while !stopped() && !body.done() {
        if channel::peer_closed(&client.stream) {
            return Ok(());
        }
        match server.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if body
                    .forward(&mut client.stream, &mut events, &buf[..n])
                    .is_err()
                {
                    return Ok(());
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted || timed_out(&err) => {}
            Err(_) => break,
        }
    }
    drop(server);
    drop(events);
    wait_until_ready(current, &wait, &client.stream);
    if !stopped() && !channel::peer_closed(&client.stream) {
        let _ = write_all_checked(&mut client.stream, RETRY_HINT);
        let _ = client.stream.flush();
    }
    let _ = client.stream.shutdown(Shutdown::Both);
    Ok(())
}

pub(super) struct Body {
    chunked: Option<ChunkDecoder>,
    remaining: Option<usize>,
}

impl Body {
    pub(super) fn new(chunked: bool, length: Option<usize>) -> Self {
        Self {
            chunked: chunked.then(ChunkDecoder::default),
            remaining: length.filter(|_| !chunked),
        }
    }

    fn done(&self) -> bool {
        self.remaining == Some(0) || self.chunked.as_ref().is_some_and(|decoder| decoder.done)
    }

    fn forward(
        &mut self,
        client: &mut TcpStream,
        events: &mut Events,
        mut bytes: &[u8],
    ) -> io::Result<()> {
        if let Some(decoder) = &mut self.chunked {
            return events.forward(client, &decoder.feed(bytes));
        }
        if let Some(remaining) = &mut self.remaining {
            bytes = &bytes[..bytes.len().min(*remaining)];
            *remaining -= bytes.len();
        }
        events.forward(client, bytes)
    }
}

fn wait_until_ready(current: &Current, wait: &mpsc::Receiver<()>, client: &TcpStream) {
    while !stopped() && !channel::peer_closed(client) {
        let (release, switching) = current.lock().unwrap().snapshot();
        if !switching && release.is_some() {
            return;
        }
        let _ = wait.recv_timeout(CONTROL_POLL);
    }
}
