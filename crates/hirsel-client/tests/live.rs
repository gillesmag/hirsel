//! The WebSocket transport's socket laws, against real loopback TCP peers.
use hirsel_client::live::{Address, Read as WsRead, Transport, WebSocket, sha1};
use hirsel_client::protocol::SUBPROTOCOL;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

hirsel_guard::install!();

fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk
            .iter()
            .enumerate()
            .fold(0u32, |acc, (i, b)| acc | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[((word >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn accept_ws(listener: &TcpListener) -> TcpStream {
    let (mut stream, _) = listener.accept().unwrap();
    stream.set_nodelay(true).unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8; 1];
        stream.read_exact(&mut byte).unwrap();
        head.push(byte[0]);
    }
    let head = String::from_utf8(head).unwrap();
    let key = head
        .split("\r\n")
        .find_map(|line| line.strip_prefix("Sec-WebSocket-Key: "))
        .unwrap();
    let accept = base64_encode(&sha1(
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    ));
    write!(
        stream,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Protocol: {SUBPROTOCOL}\r\n\r\n"
    )
    .unwrap();
    stream.flush().unwrap();
    stream
}

/// Independent RFC 6455 client-to-server masked frame decoder.
fn decode_client_frame(wire: &[u8]) -> Result<(u8, bool, Vec<u8>, usize), String> {
    if wire.len() < 2 {
        return Err(format!("truncated frame header: {} bytes", wire.len()));
    }
    let first = wire[0];
    let second = wire[1];
    let fin = first & 0x80 != 0;
    let rsv = first & 0x70;
    if rsv != 0 {
        return Err(format!("non-zero RSV bits: {rsv:#x}"));
    }
    let opcode = first & 0x0f;
    if second & 0x80 == 0 {
        return Err("RFC 6455 requires masked client frames".into());
    }
    let (len, mut at) = match second & 0x7f {
        126 => {
            if wire.len() < 4 {
                return Err("truncated 16-bit frame length".into());
            }
            (usize::from(u16::from_be_bytes([wire[2], wire[3]])), 4)
        }
        127 => {
            if wire.len() < 10 {
                return Err("truncated 64-bit frame length".into());
            }
            let raw = u64::from_be_bytes(wire[2..10].try_into().unwrap());
            (
                usize::try_from(raw).map_err(|_| "frame length overflow".to_string())?,
                10,
            )
        }
        n => (usize::from(n), 2),
    };
    if wire.len() < at + 4 {
        return Err("truncated masking key".into());
    }
    let mask = [wire[at], wire[at + 1], wire[at + 2], wire[at + 3]];
    at += 4;
    if wire.len() < at + len {
        return Err(format!(
            "truncated payload: expected {len} bytes at offset {at}, only {} available",
            wire.len() - at
        ));
    }
    let payload = wire[at..at + len]
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ mask[i % 4])
        .collect();
    Ok((opcode, fin, payload, at + len))
}

fn encode_server_binary_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 10);
    frame.push(0x82);
    match payload.len() {
        n if n < 126 => frame.push(n as u8),
        n if n < 65_536 => {
            frame.push(126);
            frame.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            frame.push(127);
            frame.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(payload);
    frame
}

#[test]
fn partial_write_timeout_resumes_exact_rfc6455_frame_bytes() {
    // Bug: WebSocket::wait used write_all, discarding k > 0 bytes already accepted on a
    // write timeout and resending that prefix on retry, corrupting the RFC 6455 stream.
    // Oracle: independent RFC 6455 client-to-server masked frame decoder.
    const PAYLOAD_LEN: usize = 16 * 1024 * 1024;
    const PARTIAL_DRAIN: usize = 256 * 1024;
    const SENTINEL: &[u8] = b"END-SENTINEL";
    let expected: Vec<u8> = (0..PAYLOAD_LEN)
        .map(|i| ((i.wrapping_mul(131) ^ (i >> 8)) & 0xff) as u8)
        .collect();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = Address::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
    let (drain_partial_tx, drain_partial_rx) = mpsc::channel();
    let (partial_done_tx, partial_done_rx) = mpsc::channel();
    let (drain_all_tx, drain_all_rx) = mpsc::channel();

    let server = thread::spawn(move || {
        let mut stream = accept_ws(&listener);
        drain_partial_rx.recv().unwrap();

        let mut wire = vec![0u8; PARTIAL_DRAIN];
        stream.read_exact(&mut wire).unwrap();
        partial_done_tx.send(()).unwrap();

        drain_all_rx.recv().unwrap();
        let expected_wire_len = (14 + PAYLOAD_LEN) + (6 + SENTINEL.len());
        let mut buf = [0u8; 64 * 1024];
        while wire.len() < expected_wire_len {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            wire.extend_from_slice(&buf[..n]);
        }
        let ack = encode_server_binary_frame(b"OK");
        let _ = stream.write_all(&ack);
        let _ = stream.flush();
        wire
    });

    let mut ws = WebSocket::connect(
        &addr,
        None,
        Instant::now() + Duration::from_secs(5),
        64 * 1024,
    )
    .expect("connect");

    ws.send(&expected);
    drain_partial_tx.send(()).unwrap();
    partial_done_rx.recv().unwrap();
    thread::sleep(Duration::from_millis(10));

    let before = Instant::now();
    ws.wait(Duration::from_millis(40));
    assert!(
        before.elapsed() >= Duration::from_millis(20),
        "expected wait() to block and time out on backpressured write, elapsed={:?}",
        before.elapsed()
    );

    ws.send(SENTINEL);
    drain_all_tx.send(()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match ws.read(64 * 1024) {
            WsRead::Message => {
                assert_eq!(ws.message(), b"OK");
                break;
            }
            WsRead::Idle => {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for server ack"
                );
                ws.wait(Duration::from_millis(50));
            }
            WsRead::Closed(code, from_peer) => {
                panic!("unexpected close during flush: code={code} from_peer={from_peer}");
            }
        }
    }
    ws.close();

    let wire = server.join().unwrap();
    let (op1, fin1, payload1, used1) =
        decode_client_frame(&wire).expect("frame 1 must decode cleanly as RFC 6455");
    assert_eq!((op1, fin1), (0x2, true));
    assert_eq!(payload1.len(), expected.len());
    assert_eq!(
        payload1, expected,
        "resumed write corrupted payload bytes (partial write prefix resent)"
    );

    let (op2, fin2, payload2, used2) = decode_client_frame(&wire[used1..])
        .expect("sentinel frame immediately after frame 1 must decode cleanly");
    assert_eq!((op2, fin2), (0x2, true));
    assert_eq!(payload2.as_slice(), SENTINEL);
    assert_eq!(used1 + used2, wire.len());
}

#[test]
fn split_tcp_frame_blocks_without_busy_spin() {
    // Bug: WebSocket::wait returned immediately whenever self.at < self.input.len(),
    // causing a 100% CPU busy loop on any frame split across two TCP segments.
    // Oracle (derived wakeup bound): at most 1 wait() before segment 1 arrives + 1 wait()
    // blocking ~50 ms between segments + 1 wakeup margin = at most 3 waits (4 reads).
    const MAX_WAITS: usize = 3;
    const MAX_READS: usize = 4;

    let payload: Vec<u8> = (0..256u16).map(|i| (i & 0xff) as u8).collect();
    let frame = encode_server_binary_frame(&payload);
    let split = 4 + 100;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = Address::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();

    let server = thread::spawn(move || {
        let mut stream = accept_ws(&listener);
        stream.write_all(&frame[..split]).unwrap();
        stream.flush().unwrap();
        thread::sleep(Duration::from_millis(50));
        stream.write_all(&frame[split..]).unwrap();
        stream.flush().unwrap();
    });

    let mut ws = WebSocket::connect(
        &addr,
        None,
        Instant::now() + Duration::from_secs(5),
        64 * 1024,
    )
    .expect("connect");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut reads = 0usize;
    let mut waits = 0usize;
    let received = loop {
        reads += 1;
        match ws.read(64 * 1024) {
            WsRead::Message => break ws.message().to_vec(),
            WsRead::Idle => {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "timed out waiting for split TCP frame");
                waits += 1;
                ws.wait(left);
            }
            WsRead::Closed(code, from_peer) => {
                panic!("unexpected close on split frame: code={code} from_peer={from_peer}");
            }
        }
    };
    ws.close();
    server.join().unwrap();

    assert_eq!(received, payload);
    assert!(
        waits <= MAX_WAITS && reads <= MAX_READS,
        "split TCP frame busy-spun: waits={waits} (bound {MAX_WAITS}), reads={reads} (bound {MAX_READS})"
    );
}

#[test]
fn wait_bounds_write_and_read_under_single_deadline() {
    // Bug: WebSocket::wait set both write_timeout(limit) and read_timeout(limit)
    // independently, allowing a single wait(limit) to block up to 2 * limit.
    // Oracle: with write finishing at ~60 ms and no peer reply, wait(100 ms) must return
    // under one 100 ms deadline (< 140 ms), not 60 ms + 100 ms = 160 ms.
    const PAYLOAD_LEN: usize = 16 * 1024 * 1024;
    let payload = vec![0x5au8; PAYLOAD_LEN];

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = Address::parse(&format!("ws://{}/", listener.local_addr().unwrap())).unwrap();
    let (go_tx, go_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();

    let server = thread::spawn(move || {
        let mut stream = accept_ws(&listener);
        go_rx.recv().unwrap();
        thread::sleep(Duration::from_millis(60));
        let mut remaining = 14 + PAYLOAD_LEN;
        let mut buf = [0u8; 64 * 1024];
        while remaining > 0 {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            remaining = remaining.saturating_sub(n);
        }
        let _ = done_rx.recv();
    });

    let mut ws = WebSocket::connect(
        &addr,
        None,
        Instant::now() + Duration::from_secs(5),
        64 * 1024,
    )
    .expect("connect");

    ws.send(&payload);
    go_tx.send(()).unwrap();
    let started = Instant::now();
    ws.wait(Duration::from_millis(100));
    let elapsed = started.elapsed();

    let _ = done_tx.send(());
    ws.close();
    server.join().unwrap();

    assert!(
        elapsed < Duration::from_millis(140),
        "wait(100ms) overran single deadline (separate write+read timeouts): elapsed={elapsed:?}"
    );
}
