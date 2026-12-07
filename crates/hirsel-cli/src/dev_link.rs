use hirsel_rt_kernel::Joined;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::Duration,
};

use super::{CONTROL_POLL, Error, LOOPBACK, stopped};

const CONNECT_WAIT: Duration = Duration::from_secs(2);
const COPY_BYTES: usize = 16384;

#[derive(Clone, Copy)]
enum Direction {
    In,
    Out,
}

struct Connection {
    client: TcpStream,
    place: TcpStream,
}

#[derive(Default)]
struct SharedState {
    hold_in: bool,
    hold_out: bool,
    closing: bool,
    connections: HashMap<u64, Connection>,
    next_connection: u64,
}

struct Shared {
    state: Mutex<SharedState>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, SharedState> {
        self.state.lock().unwrap()
    }

    fn held(&self, direction: Direction) -> bool {
        let state = self.lock();
        match direction {
            Direction::In => state.hold_in,
            Direction::Out => state.hold_out,
        }
    }

    fn wait_flowing(&self, direction: Direction) -> bool {
        let mut state = self.lock();
        loop {
            let held = match direction {
                Direction::In => state.hold_in,
                Direction::Out => state.hold_out,
            };
            if !held || state.closing || stopped() {
                return !state.closing && !stopped();
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    fn remove(&self, id: u64) {
        self.lock().connections.remove(&id);
        self.changed.notify_all();
    }
}

#[derive(Clone)]
pub(super) struct Control {
    shared: Arc<Shared>,
    address: SocketAddr,
}

impl Control {
    pub(super) fn hold(&self, input: &str) -> io::Result<Value> {
        let (hold_in, hold_out) = match input {
            "in" => (true, false),
            "out" => (false, true),
            "both" => (true, true),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "dev link hold expects in, out or both",
                ));
            }
        };
        {
            let mut state = self.shared.lock();
            state.hold_in |= hold_in;
            state.hold_out |= hold_out;
        }
        self.shared.changed.notify_all();
        Ok(self.snapshot())
    }

    pub(super) fn open(&self) -> Value {
        {
            let mut state = self.shared.lock();
            state.hold_in = false;
            state.hold_out = false;
        }
        self.shared.changed.notify_all();
        self.snapshot()
    }

    pub(super) fn cut(&self) -> Value {
        let ids: Vec<u64> = {
            let mut state = self.shared.lock();
            state.hold_in = false;
            state.hold_out = false;
            for connection in state.connections.values() {
                let _ = connection.client.shutdown(Shutdown::Both);
                let _ = connection.place.shutdown(Shutdown::Both);
            }
            state.connections.keys().copied().collect()
        };
        self.shared.changed.notify_all();
        let mut state = self.shared.lock();
        while ids.iter().any(|id| state.connections.contains_key(id)) {
            state = self.shared.changed.wait(state).unwrap();
        }
        drop(state);
        self.snapshot()
    }

    pub(super) fn snapshot(&self) -> Value {
        let state = self.shared.lock();
        json!({
            "address": self.address.to_string(),
            "hold": {"in": state.hold_in, "out": state.hold_out},
            "connections": state.connections.len().to_string(),
        })
    }

    fn close(&self) {
        {
            let mut state = self.shared.lock();
            state.closing = true;
            state.hold_in = false;
            state.hold_out = false;
            for connection in state.connections.values() {
                let _ = connection.client.shutdown(Shutdown::Both);
                let _ = connection.place.shutdown(Shutdown::Both);
            }
        }
        self.shared.changed.notify_all();
        let mut state = self.shared.lock();
        while !state.connections.is_empty() {
            state = self.shared.changed.wait(state).unwrap();
        }
    }
}

pub(super) struct Relay {
    control: Control,
    accept: thread::JoinHandle<io::Result<()>>,
}

impl Relay {
    pub(super) fn start(place: SocketAddr) -> Result<Self, Error> {
        let listener = TcpListener::bind(LOOPBACK)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(SharedState::default()),
            changed: Condvar::new(),
        });
        let control = Control {
            shared: Arc::clone(&shared),
            address,
        };
        let accepting = Arc::clone(&shared);
        let accept = thread::Builder::new().spawn(move || {
            while !stopped() && !accepting.lock().closing {
                match listener.accept() {
                    Ok((client, _)) => {
                        client.set_nonblocking(false)?;
                        if let Err(error) = connection(client, place, Arc::clone(&accepting)) {
                            eprintln!("hirsel dev link: {error}");
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(CONTROL_POLL)
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })?;
        Ok(Self { control, accept })
    }

    pub(super) fn control(&self) -> Control {
        self.control.clone()
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.control.address
    }

    pub(super) fn stop(self) -> Result<(), Error> {
        self.control.close();
        self.accept.joined()?;
        Ok(())
    }
}

struct RegisteredConnection {
    id: u64,
    client: TcpStream,
    place: TcpStream,
    shared: Arc<Shared>,
}

impl RegisteredConnection {
    fn register(
        client: TcpStream,
        place: TcpStream,
        shared: Arc<Shared>,
    ) -> io::Result<Option<Self>> {
        let mut state = shared.lock();
        if state.closing {
            return Ok(None);
        }
        let id = state.next_connection;
        state.next_connection = state.next_connection.wrapping_add(1);
        state.connections.insert(
            id,
            Connection {
                client: client.try_clone()?,
                place: place.try_clone()?,
            },
        );
        drop(state);
        Ok(Some(Self {
            id,
            client,
            place,
            shared,
        }))
    }

    fn shutdown(&self) {
        let _ = self.client.shutdown(Shutdown::Both);
        let _ = self.place.shutdown(Shutdown::Both);
    }
}

impl Drop for RegisteredConnection {
    fn drop(&mut self) {
        self.shutdown();
        self.shared.remove(self.id);
    }
}

fn connection(client: TcpStream, place: SocketAddr, shared: Arc<Shared>) -> io::Result<()> {
    connection_with(client, place, shared, |task| {
        thread::Builder::new().spawn(task)
    })
}

fn connection_with<F>(
    client: TcpStream,
    place: SocketAddr,
    shared: Arc<Shared>,
    mut spawn_pump: F,
) -> io::Result<()>
where
    F: FnMut(Box<dyn FnOnce() + Send>) -> io::Result<thread::JoinHandle<()>> + Send + 'static,
{
    let place = TcpStream::connect_timeout(&place, CONNECT_WAIT)?;
    place.set_nodelay(true)?;
    client.set_nodelay(true)?;
    let Some(registered) = RegisteredConnection::register(client, place, shared)? else {
        return Ok(());
    };
    thread::Builder::new()
        .spawn(move || {
            let mut client_read = match registered.client.try_clone() {
                Ok(stream) => stream,
                Err(error) => {
                    eprintln!("hirsel dev link: {error}");
                    return;
                }
            };
            let mut place_write = match registered.place.try_clone() {
                Ok(stream) => stream,
                Err(error) => {
                    eprintln!("hirsel dev link: {error}");
                    return;
                }
            };
            let mut place_read = match registered.place.try_clone() {
                Ok(stream) => stream,
                Err(error) => {
                    eprintln!("hirsel dev link: {error}");
                    return;
                }
            };
            let mut client_write = match registered.client.try_clone() {
                Ok(stream) => stream,
                Err(error) => {
                    eprintln!("hirsel dev link: {error}");
                    return;
                }
            };
            let uplink = {
                let shared = Arc::clone(&registered.shared);
                match spawn_pump(Box::new(move || {
                    pump(&mut client_read, &mut place_write, Direction::Out, &shared)
                })) {
                    Ok(handle) => handle,
                    Err(error) => {
                        eprintln!("hirsel dev link: {error}");
                        return;
                    }
                }
            };
            let downlink = {
                let shared = Arc::clone(&registered.shared);
                match spawn_pump(Box::new(move || {
                    pump(&mut place_read, &mut client_write, Direction::In, &shared)
                })) {
                    Ok(handle) => handle,
                    Err(error) => {
                        eprintln!("hirsel dev link: {error}");
                        registered.shutdown();
                        uplink.joined();
                        return;
                    }
                }
            };
            uplink.joined();
            downlink.joined();
        })
        .map(|_| ())
}

fn pump(read: &mut TcpStream, write: &mut TcpStream, direction: Direction, shared: &Arc<Shared>) {
    let mut bytes = [0; COPY_BYTES];
    loop {
        if !shared.wait_flowing(direction) {
            break;
        }
        let count = match read.read(&mut bytes) {
            Ok(0) => {
                let _ = write.shutdown(Shutdown::Write);
                break;
            }
            Ok(count) => count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut written = 0;
        while written < count {
            if !shared.wait_flowing(direction) {
                return;
            }
            match write.write(&bytes[written..count]) {
                Ok(0) => return,
                Ok(more) => written += more,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                Err(_) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_client::{
        codec::encode,
        protocol::{Frame, SUBPROTOCOL, Server},
    };

    fn empty_batch(version: u64) -> Vec<u8> {
        encode(&Frame::Batch(
            version,
            Server::Holder,
            0,
            vec![],
            vec![],
            vec![],
        ))
        .unwrap()
    }

    fn upgrade_heads() -> (String, String) {
        let request = format!(
            "GET /hirsel HTTP/1.1\r\nHost: localhost\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\n\r\n"
        );
        let switching = format!(
            "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n\
             Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\n\r\n"
        );
        (request, switching)
    }

    #[test]
    fn queued_upstream_data_cannot_follow_close_on_the_client_wire() {
        use super::super::session;
        use hirsel_sdk::Schema;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        let backend = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = backend.local_addr().unwrap();
        let current = session::Current::default();
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
        let batch = empty_batch(1);
        let serving = thread::spawn({
            let current = Arc::clone(&current);
            move || session::serve(relay, address, current, None, codec).unwrap()
        });

        let (request, switching) = upgrade_heads();
        client.write_all(request.as_bytes()).unwrap();
        let (mut place, _) = backend.accept().unwrap();
        for peer in [&client, &place] {
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        let mut forwarded = vec![0; request.len()];
        place.read_exact(&mut forwarded).unwrap();
        assert_eq!(forwarded.as_slice(), request.as_bytes());

        // Hold the session loop at its generation check while both readers run.
        let generation = current.lock().unwrap();
        place.write_all(switching.as_bytes()).unwrap();
        let mut response = vec![0; switching.len()];
        client.read_exact(&mut response).unwrap();
        assert_eq!(response.as_slice(), switching.as_bytes());

        // A pong proves the preceding binary message is queued for forwarding.
        let mut frames = vec![0x82, u8::try_from(batch.len()).unwrap()];
        frames.extend(batch);
        frames.extend([0x89, 0]);
        place.write_all(&frames).unwrap();
        client
            .write_all(&[0x88, 0x82, 0, 0, 0, 0, 0x03, 0xe8])
            .unwrap();
        let mut pong = [0; 6];
        place.read_exact(&mut pong).unwrap();
        assert_eq!(pong[..2], [0x8a, 0x80]);
        let mut close = [0; 4];
        client.read_exact(&mut close).unwrap();
        assert_eq!(close, [0x88, 2, 0x03, 0xe8]);
        drop(generation);

        serving.join().unwrap();
        let mut trailing = Vec::new();
        client.read_to_end(&mut trailing).unwrap();
        assert!(trailing.is_empty(), "bytes after Close: {trailing:?}");
    }

    /// Bug (S08-F3): the session loop polled the Place once per 10 ms wait on
    /// the client, so while the page sent nothing the proxy forwarded at most
    /// 100 Place frames a second. It waits on both sockets at once, so an idle
    /// client receives a burst at socket speed, well over 1,000 frames a second.
    #[test]
    fn an_idle_client_receives_place_frames_faster_than_1000_a_second() {
        use super::super::session;
        use hirsel_sdk::Schema;
        use std::time::Instant;

        const FRAMES: u64 = 200;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        let backend = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = backend.local_addr().unwrap();
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
        let batches: Vec<Vec<u8>> = (1..=FRAMES).map(empty_batch).collect();
        let serving = thread::spawn(move || {
            session::serve(relay, address, session::Current::default(), None, codec)
                .map_err(|error| error.to_string())
        });

        let (request, switching) = upgrade_heads();
        client.write_all(request.as_bytes()).unwrap();
        let (mut place, _) = backend.accept().unwrap();
        for peer in [&client, &place] {
            peer.set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
        }
        place.read_exact(&mut vec![0; request.len()]).unwrap();
        place.write_all(switching.as_bytes()).unwrap();
        client.read_exact(&mut vec![0; switching.len()]).unwrap();

        let mut wire = Vec::new();
        for batch in &batches {
            wire.extend([0x82, u8::try_from(batch.len()).unwrap()]);
            wire.extend(batch);
        }
        let started = Instant::now();
        place.write_all(&wire).unwrap();
        let mut forwarded = vec![0; wire.len()];
        client.read_exact(&mut forwarded).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(forwarded, wire);
        let rate = FRAMES as f64 / elapsed.as_secs_f64();
        assert!(
            rate > 1000.0,
            "{rate:.0} frames/s ({FRAMES} in {elapsed:?})"
        );

        client.write_all(&[0x88, 0x80, 0, 0, 0, 0]).unwrap();
        serving.join().unwrap().unwrap();
    }

    /// Bug (6320): the dev session proxy refused every client frame outside a
    /// hand-kept list, so the SDK's first `Ping` ended the session with
    /// "unexpected frame from a development client" and the page's first call
    /// came back `LocallyUnknown`. Every frame RUNNER-SPEC section 3 "Frames"
    /// has a client send must reach the Place unchanged after Hello. The bytes
    /// are the codec.md-derived vectors in core/programs/runner/frame-vectors.json.
    #[test]
    fn every_client_frame_reaches_the_place_after_hello() {
        use super::super::session;
        use hirsel_sdk::Schema;

        const CLIENT_FRAMES: [(&str, &str); 10] = [
            (
                "hello_empty",
                "00000000000000000000000000000000000000000000000000000000",
            ),
            (
                "call_streamid",
                "0100000001000000080706050403020128272625242322213837363534333231141312112423222102000000aabb0000000000000000",
            ),
            (
                "call_local",
                "0100000000000000010000000700000000000000030000000a00000002000000aabb00000000",
            ),
            (
                "subscribe_none",
                "02000000040302010700000002000000aabb000000000000000000000000",
            ),
            ("unsubscribe", "0300000004030201"),
            ("set_state", "09000000070000000100000002000000aabb"),
            (
                "send_direct",
                "0a00000007000000010000000800000002000000aabb",
            ),
            (
                "window",
                "0c0000000900000000000000020000005a000000000000002600000003000000000000004200000000000000",
            ),
            ("ping", "110000000807060504030201"),
            ("latest", "1300000008070605040302012827262524232221"),
        ];

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (relay, _) = listener.accept().unwrap();
        let backend = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = backend.local_addr().unwrap();
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA).unwrap());
        let serving = thread::spawn(move || {
            session::serve(relay, address, session::Current::default(), None, codec)
                .map_err(|error| error.to_string())
        });

        let (request, switching) = upgrade_heads();
        client.write_all(request.as_bytes()).unwrap();
        let (mut place, _) = backend.accept().unwrap();
        for peer in [&client, &place] {
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        place.read_exact(&mut vec![0; request.len()]).unwrap();
        place.write_all(switching.as_bytes()).unwrap();
        client.read_exact(&mut vec![0; switching.len()]).unwrap();

        for (name, hex) in CLIENT_FRAMES {
            let payload = hirsel_core_ids::hex::decode(hex).unwrap();
            let len = u8::try_from(payload.len()).unwrap();
            assert!(len < 126);
            // A binary frame from a client, masked with a zero key.
            let mut frame = vec![0x82, 0x80 | len, 0, 0, 0, 0];
            frame.extend(&payload);
            client.write_all(&frame).unwrap();

            let mut head = [0; 6];
            place
                .read_exact(&mut head)
                .unwrap_or_else(|error| panic!("{name} did not reach the Place: {error}"));
            assert_eq!(head[..2], [0x82, 0x80 | len], "{name}");
            let mut forwarded = vec![0; payload.len()];
            place.read_exact(&mut forwarded).unwrap();
            for (i, byte) in forwarded.iter_mut().enumerate() {
                *byte ^= head[2 + i % 4];
            }
            assert_eq!(forwarded, payload, "{name}");
        }

        client
            .write_all(&[0x88, 0x82, 0, 0, 0, 0, 0x03, 0xe8])
            .unwrap();
        assert_eq!(serving.join().unwrap(), Ok(()));
    }

    #[test]
    fn link_hold_open_and_cut_move_bytes_without_parsing() {
        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_address = upstream.local_addr().unwrap();
        let echo = thread::spawn(move || {
            let (mut socket, _) = upstream.accept().unwrap();
            let mut byte = [0];
            while socket.read(&mut byte).unwrap() == 1 {
                socket.write_all(&byte).unwrap();
            }
        });
        let relay = Relay::start(upstream_address).unwrap();
        let control = relay.control();
        let mut socket = TcpStream::connect(control.address).unwrap();
        socket.write_all(b"a").unwrap();
        socket.read_exact(&mut [0]).unwrap();

        control.hold("in").unwrap();
        socket.write_all(b"b").unwrap();
        let mut one = [0];
        socket
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        assert!(socket.read_exact(&mut one).is_err());
        control.open();
        socket.read_exact(&mut one).unwrap();
        assert_eq!(one, *b"b");

        let cut = control.cut();
        assert_eq!(cut["connections"], "0");
        assert!(socket.read(&mut one).unwrap() == 0);
        drop(socket);
        relay.stop().unwrap();
        echo.join().unwrap();
    }

    #[test]
    fn worker_spawn_failure_or_panic_releases_connection_for_cut_and_close() {
        use std::sync::mpsc;

        fn assert_cut_finishes(control: Control, label: &str) {
            let (done_tx, done_rx) = mpsc::channel();
            thread::spawn(move || {
                let snapshot = control.cut();
                let _ = done_tx.send(snapshot);
            });
            let snapshot = done_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap_or_else(|_| panic!("{label}: Control::cut wedged on leaked connection id"));
            assert_eq!(snapshot["connections"], "0", "{label}");
        }

        let upstream = TcpListener::bind("127.0.0.1:0").unwrap();
        let upstream_addr = upstream.local_addr().unwrap();
        let shared = Arc::new(Shared {
            state: Mutex::new(SharedState::default()),
            changed: Condvar::new(),
        });
        let control = Control {
            shared: Arc::clone(&shared),
            address: upstream_addr,
        };

        // Case 1: uplink thread spawn fails.
        {
            let client_listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let _peer = TcpStream::connect(client_listener.local_addr().unwrap()).unwrap();
            let (client, _) = client_listener.accept().unwrap();
            connection_with(client, upstream_addr, Arc::clone(&shared), |_| {
                Err(io::Error::new(io::ErrorKind::WouldBlock, "thread limit"))
            })
            .unwrap();
            let (_server_side, _) = upstream.accept().unwrap();
            assert_cut_finishes(control.clone(), "uplink spawn failure");
        }

        // Case 2: downlink thread spawn fails after uplink already spawned.
        {
            let client_listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let _peer = TcpStream::connect(client_listener.local_addr().unwrap()).unwrap();
            let (client, _) = client_listener.accept().unwrap();
            let mut spawns = 0usize;
            connection_with(client, upstream_addr, Arc::clone(&shared), move |task| {
                spawns += 1;
                if spawns == 1 {
                    thread::Builder::new().spawn(task)
                } else {
                    Err(io::Error::new(io::ErrorKind::WouldBlock, "thread limit"))
                }
            })
            .unwrap();
            let (_server_side, _) = upstream.accept().unwrap();
            assert_cut_finishes(control.clone(), "downlink spawn failure");
        }

        // Case 3: pump thread panics unexpectedly -> RAII guard still removes id.
        {
            let client_listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let _peer = TcpStream::connect(client_listener.local_addr().unwrap()).unwrap();
            let (client, _) = client_listener.accept().unwrap();
            let mut spawns = 0usize;
            connection_with(client, upstream_addr, Arc::clone(&shared), move |task| {
                spawns += 1;
                if spawns == 1 {
                    thread::Builder::new().spawn(|| panic!("simulated pump panic"))
                } else {
                    thread::Builder::new().spawn(task)
                }
            })
            .unwrap();
            let (_server_side, _) = upstream.accept().unwrap();
            assert_cut_finishes(control.clone(), "pump panic");
        }

        // Control::close also returns promptly with zero leaked connections.
        let (closed_tx, closed_rx) = mpsc::channel();
        let closing = control.clone();
        thread::spawn(move || {
            closing.close();
            let _ = closed_tx.send(());
        });
        closed_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Control::close wedged on leaked connection id");
    }
}
