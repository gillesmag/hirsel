use hirsel_rt_kernel::Joined;
use hirsel_sdk::Schema;
use std::{
    io,
    net::{SocketAddr, TcpListener},
    os::fd::AsRawFd,
    sync::{Arc, atomic::Ordering},
    thread,
};

use super::{CONTROL_POLL, Error, STOP, channel::DevChannel, session, stopped};

const MAX_LIVE_CONNECTIONS: usize = 64;

struct Connections<'a> {
    front: &'a Front,
    workers: Vec<thread::JoinHandle<()>>,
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
        STOP.store(true, Ordering::Relaxed);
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

pub(super) struct Proxy(thread::JoinHandle<io::Result<()>>);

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
        let loopback = DevChannel::should_inject(public.local_addr()?, false);
        let front = front.gate_loopback(loopback);
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA)?);
        Ok(Self(thread::Builder::new().spawn(move || {
            let mut connections = Connections {
                front: &front,
                workers: Vec::new(),
            };
            let mut ready = libc::pollfd {
                fd: public.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            while !stopped() {
                connections.reap();
                match public.accept() {
                    Ok((stream, _)) => {
                        if connections.workers.len() == MAX_LIVE_CONNECTIONS {
                            continue;
                        }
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
        })?))
    }

    pub(super) fn stop(self) -> Result<(), Error> {
        STOP.store(true, Ordering::Relaxed);
        self.0.joined()?;
        Ok(())
    }
}
