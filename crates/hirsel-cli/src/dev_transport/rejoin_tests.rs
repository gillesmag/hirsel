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
