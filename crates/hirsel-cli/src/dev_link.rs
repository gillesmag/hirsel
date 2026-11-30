use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::Duration,
};

use super::{CONTROL_POLL, Error, stopped};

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
    pub(super) fn start(address: SocketAddr, place: SocketAddr) -> Result<Self, Error> {
        let listener = TcpListener::bind(address)?;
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
        match self.accept.join() {
            Ok(result) => result?,
            Err(_) => return Err("dev link accept thread panicked".into()),
        }
        Ok(())
    }
}

fn connection(client: TcpStream, place: SocketAddr, shared: Arc<Shared>) -> io::Result<()> {
    let place = TcpStream::connect_timeout(&place, CONNECT_WAIT)?;
    place.set_nodelay(true)?;
    client.set_nodelay(true)?;
    let id = {
        let mut state = shared.lock();
        if state.closing {
            return Ok(());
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
        id
    };
    let worker_shared = Arc::clone(&shared);
    let spawned = thread::Builder::new().spawn(move || {
        let uplink = {
            let shared = Arc::clone(&worker_shared);
            let mut client_read = client.try_clone().expect("clone relay client");
            let mut place_write = place.try_clone().expect("clone relay place");
            thread::Builder::new()
                .spawn(move || pump(&mut client_read, &mut place_write, Direction::Out, &shared))
                .expect("spawn relay uplink")
        };
        let downlink = {
            let shared = Arc::clone(&worker_shared);
            let mut place_read = place.try_clone().expect("clone relay place");
            let mut client_write = client.try_clone().expect("clone relay client");
            thread::Builder::new()
                .spawn(move || pump(&mut place_read, &mut client_write, Direction::In, &shared))
                .expect("spawn relay downlink")
        };
        let _ = uplink.join();
        let _ = downlink.join();
        let _ = client.shutdown(Shutdown::Both);
        let _ = place.shutdown(Shutdown::Both);
        worker_shared.remove(id);
    });
    if spawned.is_err() {
        shared.remove(id);
    }
    spawned.map(|_| ())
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
        let batch =
            crate::call::encode(&codec, &json!({"tag":"Batch","values":[1,[],[],[]]})).unwrap();
        let serving = thread::spawn({
            let current = Arc::clone(&current);
            move || session::serve(relay, address, current, codec).unwrap()
        });

        let request = b"GET /hirsel HTTP/1.1\r\nUpgrade: websocket\r\n\r\n";
        client.write_all(request).unwrap();
        let (mut place, _) = backend.accept().unwrap();
        for peer in [&client, &place] {
            peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        let mut forwarded = vec![0; request.len()];
        place.read_exact(&mut forwarded).unwrap();
        assert_eq!(forwarded.as_slice(), request);

        // Hold the session loop at its generation check while both readers run.
        let generation = current.lock().unwrap();
        let switching = b"HTTP/1.1 101 Switching Protocols\r\n\r\n";
        place.write_all(switching).unwrap();
        let mut response = vec![0; switching.len()];
        client.read_exact(&mut response).unwrap();
        assert_eq!(response.as_slice(), switching);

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
        let relay = Relay::start("127.0.0.1:0".parse().unwrap(), upstream_address).unwrap();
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
}
