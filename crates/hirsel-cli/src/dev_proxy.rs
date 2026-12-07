use hirsel_rt_kernel::Joined;
use hirsel_sdk::Schema;
use std::{
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    os::fd::AsRawFd,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use super::{CONTROL_POLL, Error, STOP, channel::DevChannel, session, stopped};

const MAX_LIVE_CONNECTIONS: usize = 64;

fn reject_overloaded(mut stream: TcpStream, overload_logged: &mut bool, max_connections: usize) {
    if !*overload_logged {
        *overload_logged = true;
        eprintln!(
            "hirsel dev proxy: live connection limit ({max_connections}) reached; returning 503"
        );
    }
    // Drain any already-buffered request bytes without blocking so closing the
    // socket does not emit TCP RST and discard the 503 response.
    let _ = stream.set_nonblocking(true);
    let mut discard = [0u8; 4096];
    let _ = stream.read(&mut discard);
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(CONTROL_POLL));
    let _ = stream.write_all(
        b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
    );
    let _ = stream.shutdown(Shutdown::Write);
    let _ = stream.set_nonblocking(true);
    let _ = stream.read(&mut discard);
}

struct Connections<'a> {
    front: &'a Front,
    workers: Vec<thread::JoinHandle<()>>,
    stop: Option<Arc<AtomicBool>>,
}

impl Connections<'_> {
    fn reap(&mut self) {
        let mut i = 0;
        while i < self.workers.len() {
            if self.workers[i].is_finished() {
                self.workers.swap_remove(i).joined();
            } else {
                i += 1;
            }
        }
    }
}

impl Drop for Connections<'_> {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Relaxed);
        } else {
            STOP.store(true, Ordering::Relaxed);
        }
        self.front.wake_sessions();
        for join in self.workers.drain(..) {
            #[expect(
                clippy::disallowed_methods,
                reason = "joined in drop: resuming the panic mid-unwind would abort, and the panic hook already reported it"
            )]
            let _ = join.join();
        }
    }
}

pub(super) struct Proxy {
    worker: thread::JoinHandle<io::Result<()>>,
    stop: Option<Arc<AtomicBool>>,
}

/// What a public listener serves: one member, or a dev edge's routes.
#[derive(Clone)]
pub(super) enum Front {
    Member(SocketAddr, session::Current, Option<DevChannel>),
    Edge(Arc<[session::Route]>),
}

impl Front {
    fn wake_sessions(&self) {
        let wake = |current: &session::Current| current.lock().unwrap().wake_sessions();
        match self {
            Self::Member(_, current, channel) => {
                wake(current);
                if let Some(channel) = channel {
                    channel.wake_all();
                }
            }
            Self::Edge(routes) => routes.iter().for_each(|route| {
                wake(&route.current);
                if let Some(channel) = &route.channel {
                    channel.wake_all();
                }
            }),
        }
    }

    pub(super) fn gate_loopback(self, loopback: bool) -> Self {
        if loopback {
            return self;
        }
        match self {
            Self::Member(backend, current, _) => Self::Member(backend, current, None),
            Self::Edge(routes) => Self::Edge(
                routes
                    .iter()
                    .map(|route| session::Route {
                        prefix: route.prefix.clone(),
                        backend: route.backend,
                        current: Arc::clone(&route.current),
                        channel: None,
                        automatic: route.automatic,
                    })
                    .collect(),
            ),
        }
    }
}

impl Proxy {
    pub(super) fn start(public: TcpListener, front: Front) -> Result<Self, Error> {
        Self::start_with(public, front, MAX_LIVE_CONNECTIONS, None)
    }

    fn start_with(
        public: TcpListener,
        front: Front,
        max_connections: usize,
        stop: Option<Arc<AtomicBool>>,
    ) -> Result<Self, Error> {
        let loopback = DevChannel::should_inject(public.local_addr()?, false);
        let front = front.gate_loopback(loopback);
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA)?);
        let worker_stop = stop.clone();
        let worker = thread::Builder::new().spawn(move || {
            let mut connections = Connections {
                front: &front,
                workers: Vec::new(),
                stop: worker_stop.clone(),
            };
            let is_stopped = || {
                worker_stop
                    .as_ref()
                    .map_or_else(stopped, |flag| flag.load(Ordering::Relaxed))
            };
            let mut ready = libc::pollfd {
                fd: public.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let mut overload_logged = false;
            while !is_stopped() {
                connections.reap();
                if connections.workers.len() < max_connections {
                    overload_logged = false;
                }
                match public.accept() {
                    Ok((stream, _)) => {
                        if connections.workers.len() >= max_connections {
                            connections.reap();
                        }
                        if connections.workers.len() >= max_connections {
                            reject_overloaded(stream, &mut overload_logged, max_connections);
                            continue;
                        }
                        overload_logged = false;
                        // Darwin inherits O_NONBLOCK from the listener onto accepted sockets.
                        stream.set_nonblocking(false)?;
                        let front = front.clone();
                        let codec = Arc::clone(&codec);
                        let worker = thread::Builder::new().spawn(move || {
                            let served = match front {
                                Front::Member(backend, current, channel) => {
                                    session::serve(stream, backend, current, channel, codec)
                                }
                                Front::Edge(routes) => session::serve_edge(stream, &routes, codec),
                            };
                            if let Err(problem) = served {
                                eprintln!("hirsel dev session: {problem}");
                            }
                        })?;
                        connections.workers.push(worker);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        // The timeout lets this thread observe stop even with no incoming clients.
                        // SAFETY: ready borrows the live listener's fd for this poll.
                        let result = unsafe {
                            libc::poll(&raw mut ready, 1, CONTROL_POLL.as_millis() as i32)
                        };
                        if result < 0 {
                            let error = io::Error::last_os_error();
                            if error.kind() != io::ErrorKind::Interrupted {
                                return Err(error);
                            }
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                    Err(error) => return Err(error),
                }
            }
            Ok(())
        })?;
        Ok(Self { worker, stop })
    }

    pub(super) fn stop(self) -> Result<(), Error> {
        if let Some(stop) = &self.stop {
            stop.store(true, Ordering::Relaxed);
        } else {
            STOP.store(true, Ordering::Relaxed);
        }
        self.worker.joined()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpStream,
        sync::mpsc,
        time::Duration,
    };

    fn read_head(stream: &mut TcpStream) {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
    }

    #[test]
    fn proxy_rejects_excess_connections_with_503_and_recovers() {
        let backend_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let backend_addr = backend_listener.local_addr().unwrap();
        let (filled_tx, filled_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let backend = thread::spawn(move || {
            let (mut s1, _) = backend_listener.accept().unwrap();
            read_head(&mut s1);
            let (mut s2, _) = backend_listener.accept().unwrap();
            read_head(&mut s2);
            filled_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            for mut s in [s1, s2] {
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .unwrap();
            }
            let (mut s3, _) = backend_listener.accept().unwrap();
            read_head(&mut s3);
            s3.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });

        let public = TcpListener::bind("127.0.0.1:0").unwrap();
        let public_addr = public.local_addr().unwrap();
        public.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let proxy = Proxy::start_with(
            public,
            Front::Member(backend_addr, session::Current::default(), None),
            2,
            Some(Arc::clone(&stop)),
        )
        .unwrap();

        let mut c1 = TcpStream::connect(public_addr).unwrap();
        c1.write_all(b"GET /hold1 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut c2 = TcpStream::connect(public_addr).unwrap();
        c2.write_all(b"GET /hold2 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        filled_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("both held connections reached backend");

        let mut excess = TcpStream::connect(public_addr).unwrap();
        excess
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        excess
            .write_all(b"GET /excess HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut reply = String::new();
        excess.read_to_string(&mut reply).unwrap();

        release_tx.send(()).unwrap();
        let mut held_reply = Vec::new();
        c1.read_to_end(&mut held_reply).unwrap();
        held_reply.clear();
        c2.read_to_end(&mut held_reply).unwrap();
        drop((c1, c2));

        assert!(
            reply.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
            "expected 503 response on overload, got: {reply:?}"
        );
        assert!(
            reply.contains("Connection: close\r\n"),
            "expected Connection: close header, got: {reply:?}"
        );

        thread::sleep(Duration::from_millis(50));
        let mut recovered = TcpStream::connect(public_addr).unwrap();
        recovered
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        recovered
            .write_all(b"GET /after HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut ok_reply = String::new();
        recovered.read_to_string(&mut ok_reply).unwrap();
        assert!(
            ok_reply.starts_with("HTTP/1.1 200 OK\r\n") && ok_reply.ends_with("ok"),
            "expected 200 OK after slots freed, got: {ok_reply:?}"
        );

        proxy.stop().unwrap();
        backend.join().unwrap();
    }
}
