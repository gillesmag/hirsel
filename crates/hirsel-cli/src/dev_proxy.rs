use hirsel_sdk::Schema;
use std::{
    io,
    net::{SocketAddr, TcpListener},
    sync::{Arc, atomic::Ordering},
    thread,
};

use super::{CONTROL_POLL, Error, STOP, session, stopped};

struct Connections(Vec<thread::JoinHandle<()>>);

impl Connections {
    fn reap(&mut self) {
        let mut i = 0;
        while i < self.0.len() {
            if self.0[i].is_finished() {
                let _ = self.0.swap_remove(i).join();
            } else {
                i += 1;
            }
        }
    }
}

impl Drop for Connections {
    fn drop(&mut self) {
        STOP.store(true, Ordering::Relaxed);
        for join in self.0.drain(..) {
            let _ = join.join();
        }
    }
}

pub(super) struct Proxy(thread::JoinHandle<io::Result<()>>);

impl Proxy {
    pub(super) fn start(
        public: TcpListener,
        address: SocketAddr,
        current: session::Current,
    ) -> Result<Self, Error> {
        let codec = Arc::new(Schema::read(hirsel_bundled::FRAME_SCHEMA)?);
        Ok(Self(thread::Builder::new().spawn(move || {
            let mut connections = Connections(Vec::new());
            while !stopped() {
                match public.accept() {
                    Ok((stream, _)) => {
                        // Darwin inherits O_NONBLOCK from the listener onto accepted sockets.
                        stream.set_nonblocking(false)?;
                        let current = Arc::clone(&current);
                        let codec = Arc::clone(&codec);
                        connections.0.push(thread::Builder::new().spawn(move || {
                            if let Err(problem) = session::serve(stream, address, current, codec) {
                                eprintln!("hirsel dev session: {problem}");
                            }
                        })?);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(CONTROL_POLL)
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => (),
                    Err(error) => return Err(error),
                }
                connections.reap();
            }
            Ok(())
        })?))
    }

    pub(super) fn stop(self) -> Result<(), Error> {
        STOP.store(true, Ordering::Relaxed);
        self.0.join().map_err(|_| "dev proxy thread panicked")??;
        Ok(())
    }
}
