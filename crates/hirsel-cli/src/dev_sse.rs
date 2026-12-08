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

fn strip_chunked_headers(head: &[u8]) -> Result<Vec<u8>, Error> {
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

/// Streams a `text/event-stream` response for as long as the Place keeps it:
/// a resident switch decides which reads survive. When the stream ends, the
/// client is held until a generation serves, then told `retry: 50` and closed,
/// so the browser's EventSource reconnects at once to a ready Place.
pub(super) fn relay_sse(
    mut client: Reader,
    mut server: TcpStream,
    head: &[u8],
    rest: &[u8],
    chunked: bool,
    current: &Current,
) -> Result<(), Error> {
    let (bell_tx, wait) = mpsc::sync_channel(1);
    let bell = Arc::new(Bell::new(bell_tx));
    current.lock().unwrap().watch(&bell);

    hirsel_host_tools::socket_option(server.set_read_timeout(Some(SSE_POLL)))?;
    hirsel_host_tools::socket_option(client.stream.set_write_timeout(Some(CONTROL_POLL)))?;

    let mut decoder = chunked.then(ChunkDecoder::default);
    let head = if chunked {
        strip_chunked_headers(head)?
    } else {
        head.to_vec()
    };
    write_all_checked(&mut client.stream, &head)?;
    let mut ended_with_newline = true;
    if forward(
        &mut client.stream,
        &mut decoder,
        &mut ended_with_newline,
        rest,
    )
    .is_err()
    {
        return Ok(());
    }

    let mut buf = [0u8; 8192];
    while !stopped() && !decoder.as_ref().is_some_and(|decoder| decoder.done) {
        if channel::peer_closed(&client.stream) {
            return Ok(());
        }
        match server.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if forward(
                    &mut client.stream,
                    &mut decoder,
                    &mut ended_with_newline,
                    &buf[..n],
                )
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
    wait_until_ready(current, &wait, &client.stream);
    if !stopped() && !channel::peer_closed(&client.stream) {
        if !ended_with_newline {
            let _ = write_all_checked(&mut client.stream, b"\n");
        }
        let _ = write_all_checked(&mut client.stream, RETRY_HINT);
        let _ = client.stream.flush();
    }
    let _ = client.stream.shutdown(Shutdown::Both);
    Ok(())
}

/// Writes the event bytes in `bytes`, de-chunked when the Place chunked them.
fn forward(
    client: &mut TcpStream,
    decoder: &mut Option<ChunkDecoder>,
    ended_with_newline: &mut bool,
    bytes: &[u8],
) -> io::Result<()> {
    let payload = match decoder {
        Some(decoder) => decoder.feed(bytes),
        None => bytes.to_vec(),
    };
    if !payload.is_empty() {
        *ended_with_newline = payload.ends_with(b"\n");
        write_all_checked(client, &payload)?;
        client.flush()?;
    }
    Ok(())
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
