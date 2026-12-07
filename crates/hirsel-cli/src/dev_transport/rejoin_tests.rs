use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn rejoin_keeps_one_deadline_for_both_upgrade_routes_and_replies() {
    for path in ["/hirsel", "/place/member/hirsel"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let backend = listener.local_addr().unwrap();
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\r\n");
        let expected = request.clone();
        let peer = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(HANDSHAKE)).unwrap();
            let mut raw = vec![0; expected.len()];
            stream.read_exact(&mut raw).unwrap();
            assert_eq!(raw, expected.as_bytes());
            stream
                .write_all(b"HTTP/1.1 101 Switching Protocols\r\n\r\n\x82\x01a\x82\x01b")
                .unwrap();
        });

        let (bell, wait) = mpsc::sync_channel(1);
        let budget = Rejoin {
            deadline: Instant::now() + Duration::from_millis(500),
            wait: &wait,
            stopped: &|| false,
        };
        let socket =
            Socket::open(backend, request.as_bytes(), Arc::new(Bell(bell)), &budget).unwrap();
        assert!(matches!(budget.receive(&socket).unwrap(), Incoming::Binary(raw) if raw == b"a"));
        thread::sleep(budget.deadline.saturating_duration_since(Instant::now()));
        let error = budget.receive(&socket).err().unwrap();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::TimedOut
        );
        assert!(
            matches!(socket.incoming.recv_timeout(HANDSHAKE).unwrap(), Incoming::Binary(raw) if raw == b"b")
        );
        peer.join().unwrap();
    }
}

#[test]
fn rejoin_stop_rings_the_wait_for_an_unanswered_frame() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let _peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    let (bell, wait) = mpsc::sync_channel(1);
    let bell = Arc::new(Bell(bell));
    let socket = Socket::new(Reader::new(stream, false).unwrap(), true, Arc::clone(&bell)).unwrap();

    let stop = AtomicBool::new(false);
    let (checked, checking) = mpsc::channel();
    let stopped = || {
        let value = stop.load(Ordering::Acquire);
        let _ = checked.send(());
        value
    };
    thread::scope(|scope| {
        let stop_flag = &stop;
        let signal = scope.spawn(move || {
            for _ in 0..2 {
                checking.recv_timeout(HANDSHAKE).unwrap();
            }
            stop_flag.store(true, Ordering::Release);
            bell.ring();
        });
        let budget = Rejoin {
            deadline: Instant::now() + HANDSHAKE,
            wait: &wait,
            stopped: &stopped,
        };
        let error = budget.receive(&socket).err().unwrap();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::Interrupted
        );
        signal.join().unwrap();
    });
}

#[test]
fn client_head_bounds_idle_and_stalled_partial_requests() {
    let run_read = |stream: TcpStream, idle: Duration, head: Duration| {
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = Request::read_within(stream, idle, head)
                .map(|req| req.is_some())
                .map_err(|err| {
                    (
                        err.downcast_ref::<io::Error>().map(io::Error::kind),
                        err.to_string(),
                    )
                });
            let _ = tx.send(result);
        });
        (rx, worker)
    };

    // 1. An idle 0-byte client closes cleanly once the idle budget expires.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    let start = Instant::now();
    let (rx, worker) = run_read(
        stream,
        Duration::from_millis(120),
        Duration::from_millis(120),
    );
    let idle_result = rx.recv_timeout(Duration::from_secs(1));
    drop(peer);
    let _ = worker.join();
    let idle_result = idle_result.expect("idle client read must finish within idle budget");
    assert!(
        !idle_result.expect("idle timeout closes cleanly without error"),
        "idle client should return Ok(None)"
    );
    assert!(
        start.elapsed() >= Duration::from_millis(100),
        "idle client returned prematurely after {:?}",
        start.elapsed()
    );

    // 2. A stalled partial request head times out under the shorter head budget.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    peer.write_all(b"GET / HTTP/1.1\r\nHost: a\r\n").unwrap();
    let (rx, worker) = run_read(
        stream,
        Duration::from_millis(500),
        Duration::from_millis(120),
    );
    let partial_result = rx.recv_timeout(Duration::from_secs(1));
    drop(peer);
    let _ = worker.join();
    let (kind, msg) = partial_result
        .expect("partial head read must finish within head budget")
        .expect_err("stalled partial head must return TimedOut");
    assert_eq!(
        kind,
        Some(io::ErrorKind::TimedOut),
        "unexpected error: {msg}"
    );

    // 3. A slowloris client trickling 1 byte every 35 ms cannot reset the total head deadline.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (stream, _) = listener.accept().unwrap();
    let stop_trickle = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop_trickle);
    let trickler = thread::spawn(move || {
        let bytes = b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Slow: aaaaaaaaaaaaaaaaaa\r\n\r\n";
        for byte in bytes {
            if stop_flag.load(Ordering::Relaxed) || peer.write_all(&[*byte]).is_err() {
                break;
            }
            thread::sleep(Duration::from_millis(35));
        }
    });
    let (rx, worker) = run_read(
        stream,
        Duration::from_millis(500),
        Duration::from_millis(140),
    );
    let slow_result = rx.recv_timeout(Duration::from_secs(1));
    stop_trickle.store(true, Ordering::Relaxed);
    let _ = trickler.join();
    let _ = worker.join();
    let (kind, msg) = slow_result
        .expect("slowloris head read must enforce total deadline")
        .expect_err("slowloris client must return TimedOut");
    assert_eq!(
        kind,
        Some(io::ErrorKind::TimedOut),
        "unexpected error: {msg}"
    );
}
