use super::{
    channel::{self, DevChannel},
    proxy::Front,
    session::{self, Releases},
};
use hirsel_sdk::Schema;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Duration,
};

fn read_http_response(mut stream: TcpStream) -> (String, Vec<u8>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header separator");
    let head = String::from_utf8(raw[..sep].to_vec()).unwrap();
    let body = raw[sep + 4..].to_vec();
    (head, body)
}

fn serve_once(
    backend_reply: &'static [u8],
    bind_addr: &str,
    no_reload: bool,
    request_path: &str,
) -> (String, Vec<u8>) {
    let backend = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend_addr = backend.local_addr().unwrap();
    let backend_task = thread::spawn(move || {
        let (mut stream, _) = backend.accept().unwrap();
        let mut req = Vec::new();
        let mut chunk = [0u8; 4096];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            match stream.read(&mut chunk).unwrap() {
                0 => break,
                n => req.extend_from_slice(&chunk[..n]),
            }
        }
        stream.write_all(backend_reply).unwrap();
    });

    let public = TcpListener::bind(bind_addr).unwrap();
    let public_addr = public.local_addr().unwrap();
    let connect_addr = SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), public_addr.port());
    let channel = (!no_reload).then(DevChannel::new);
    let current = Releases::for_member("app");
    let front = Front::Member(backend_addr, current, channel)
        .gate_loopback(DevChannel::should_inject(public_addr, false));
    let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());

    let req =
        format!("GET {request_path} HTTP/1.1\r\nHost: {connect_addr}\r\nConnection: close\r\n\r\n");
    let client = thread::spawn(move || {
        let mut stream = TcpStream::connect(connect_addr).unwrap();
        stream.write_all(req.as_bytes()).unwrap();
        read_http_response(stream)
    });

    let (stream, _) = public.accept().unwrap();
    let Front::Member(addr, cur, ch) = front else {
        unreachable!()
    };
    session::serve(stream, addr, cur, ch, codec).unwrap();
    backend_task.join().unwrap();
    client.join().unwrap()
}

#[test]
fn injects_script_before_closing_body_or_html_and_appends_otherwise() {
    assert_eq!(
        String::from_utf8(channel::inject_html(b"<html><body><p>hi</p></BODY></html>")).unwrap(),
        "<html><body><p>hi</p><script src=\"/__hirsel_dev/client.js\"></script></BODY></html>"
    );
    assert_eq!(
        String::from_utf8(channel::inject_html(b"<!doctype html><h1>hi</h1></html>")).unwrap(),
        "<!doctype html><h1>hi</h1><script src=\"/__hirsel_dev/client.js\"></script></html>"
    );
    assert_eq!(
        String::from_utf8(channel::inject_html(b"<h1>fragment</h1>")).unwrap(),
        "<h1>fragment</h1><script src=\"/__hirsel_dev/client.js\"></script>"
    );
}

#[test]
fn non_loopback_bind_and_no_reload_preserve_exact_html_bytes() {
    let html = b"<!doctype html><html><body><h1>Exact</h1></body></html>";
    let reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        std::str::from_utf8(html).unwrap()
    );
    let reply: &'static [u8] = Box::leak(reply.into_bytes().into_boxed_slice());

    // Non-loopback bind (0.0.0.0:0): zero injection, exact bytes.
    let (head, body) = serve_once(reply, "0.0.0.0:0", false, "/");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert_eq!(body, html);

    // Loopback bind with --no-reload: zero injection, exact bytes.
    let (head, body) = serve_once(reply, "127.0.0.1:0", true, "/");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert_eq!(body, html);

    // Loopback bind with reload enabled: script injected and Content-Length updated.
    let (head, body) = serve_once(reply, "127.0.0.1:0", false, "/");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    let expected =
        b"<!doctype html><html><body><h1>Exact</h1><script src=\"/__hirsel_dev/client.js\"></script></body></html>";
    assert_eq!(body, expected);
    assert!(
        head.contains(&format!("Content-Length: {}", expected.len())),
        "{head}"
    );
}

#[test]
fn loopback_injection_handles_chunked_html_and_skips_non_html() {
    let chunked = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nTransfer-Encoding: chunked\r\n\r\n19\r\n<html><body>hello</body><\r\n6\r\n/html>\r\n0\r\n\r\n";
    let (head, body) = serve_once(chunked, "127.0.0.1:0", false, "/");
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert!(!head.to_ascii_lowercase().contains("transfer-encoding"));
    assert_eq!(
        body,
        b"<html><body>hello<script src=\"/__hirsel_dev/client.js\"></script></body></html>"
    );

    let json = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"ok\":\"body\"}";
    let (_, body) = serve_once(json, "127.0.0.1:0", false, "/api");
    assert_eq!(body, br#"{"ok":"body"}"#);

    // A 304 carries no body; injecting one would corrupt the connection.
    let not_modified =
        b"HTTP/1.1 304 Not Modified\r\nContent-Type: text/html\r\nConnection: close\r\n\r\n";
    let (head, body) = serve_once(not_modified, "127.0.0.1:0", false, "/");
    assert!(head.starts_with("HTTP/1.1 304 "), "{head}");
    assert!(body.is_empty(), "{}", String::from_utf8_lossy(&body));
}

#[test]
fn dev_channel_serves_script_and_streams_events() {
    let public = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = public.local_addr().unwrap();
    let channel = DevChannel::new();
    let current = Releases::for_member("app");
    let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());

    // 1. /__hirsel_dev/client.js
    let client = thread::spawn(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"GET /__hirsel_dev/client.js HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        read_http_response(s)
    });
    let (stream, _) = public.accept().unwrap();
    session::serve(
        stream,
        addr,
        Arc::clone(&current),
        Some(channel.clone()),
        Arc::clone(&codec),
    )
    .unwrap();
    let (head, body) = client.join().unwrap();
    assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
    assert_eq!(body, channel::CLIENT_JS.as_bytes());

    // 2. /__hirsel_dev/events SSE stream
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let ch_emit = channel.clone();
    let client = thread::spawn(move || {
        let mut s = TcpStream::connect(addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(b"GET /__hirsel_dev/events HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .unwrap();
        let mut reader = BufReader::new(s);
        let mut line = String::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == ": connected\n" {
                break;
            }
        }
        ready_tx.send(()).unwrap();
        let mut frames = Vec::new();
        while frames.len() < 4 {
            line.clear();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if let Some(ev) = line.strip_prefix("event: ") {
                let name = ev.trim().to_owned();
                let mut data_line = String::new();
                reader.read_line(&mut data_line).unwrap();
                let data = data_line.strip_prefix("data: ").unwrap().trim().to_owned();
                frames.push((name, data));
            }
        }
        frames
    });

    let (stream, _) = public.accept().unwrap();
    let server = thread::spawn(move || {
        let _ = session::serve(stream, addr, current, Some(channel), codec);
    });
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    ch_emit.emit_css(&["/theme.css".into()]);
    ch_emit.emit_error(
        Some("TYPE-1"),
        "Type mismatch",
        Some("main.hirsel"),
        Some(12),
        Some(4),
    );
    ch_emit.emit_schema_changed(2);
    ch_emit.emit_reload("schema-changed", Some(2));
    let frames = client.join().unwrap();
    assert_eq!(frames[0].0, "css");
    assert!(frames[0].1.contains("/theme.css"), "{}", frames[0].1);
    assert_eq!(frames[1].0, "error");
    assert!(
        frames[1].1.contains("TYPE-1")
            && frames[1].1.contains("main.hirsel")
            && frames[1].1.contains("12"),
        "{}",
        frames[1].1
    );
    assert_eq!(frames[2].0, "schema-changed");
    assert_eq!(frames[3].0, "reload");
    // Drop server cleanly after client closed its socket (writes fail with EPIPE on next event).
    ch_emit.emit_activated(2, 17);
    let _ = server.join();
}
