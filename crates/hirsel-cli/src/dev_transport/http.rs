use super::{CONTROL_POLL, Current, Error, HANDSHAKE, Reader, channel, sse, stopped, timed_out};
use hirsel_client::live::{UPGRADE_HEAD_LIMIT, upgrade_head_end};
use std::{
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpStream},
    thread,
};

pub(super) fn relay_streams(client: TcpStream, server: TcpStream) -> io::Result<()> {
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

pub(super) fn relay_http(client: Reader, addr: SocketAddr, request: String) -> Result<(), Error> {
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
    header_value(head, "Content-Type").is_some_and(is_event_stream)
}

fn is_event_stream(value: &str) -> bool {
    let mime = value.split(';').next().unwrap_or("").trim();
    mime.eq_ignore_ascii_case("text/event-stream")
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

pub(super) fn relay_http_inspect(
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
    let accepts_events = header_value(request.as_bytes(), "Accept")
        .is_some_and(|value| value.split(',').any(is_event_stream));
    let mut head = String::with_capacity(request.len() + 32);
    for line in request.split("\r\n").take_while(|line| !line.is_empty()) {
        if !line.split_once(':').is_some_and(|(name, _)| {
            name.eq_ignore_ascii_case("Connection")
                || ((inject_dev || accepts_events) && name.eq_ignore_ascii_case("Accept-Encoding"))
        }) {
            head.push_str(line);
            head.push_str("\r\n");
        }
    }
    if accepts_events {
        head.push_str("Accept-Encoding: identity\r\n");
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
    if ok && is_sse_content_type(head) && is_unencoded(head) {
        let length = header_value(head, "Content-Length").and_then(|value| value.parse().ok());
        let body = sse::Body::new(is_chunked(head), length);
        return sse::relay_sse(client, server, head, rest, body, current);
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
