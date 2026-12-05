//! An anonymous compiler input pair. Only the receiver can leave the table
//! as a stream. The producer uses the existing socket ownership operations.
use super::*;
use std::os::unix::net::UnixStream;

/// Submit/retire may take another io_uring turn. Shut down the endpoint
/// when its logical owner retires, even if a removed watch still pins it.
pub(super) struct ReceiverWatch(Arc<OwnedFd>);

impl Drop for ReceiverWatch {
    fn drop(&mut self) {
        // SAFETY: this is a descriptor for the same socket as the receiver.
        unsafe { libc::shutdown(self.0.as_raw_fd(), libc::SHUT_RDWR) };
    }
}

pub struct LibraryInputSocket {
    stream: UnixStream,
    _watch: Option<ReceiverWatch>,
}

impl LibraryInputSocket {
    /// Keep the watch shutdown tied to this job until its reader returns.
    pub fn run<T>(self, read: impl FnOnce(UnixStream) -> T) -> T {
        read(self.stream)
    }
}

impl Record {
    pub(super) fn watch_fd(&mut self, _poller: &Poller) -> io::Result<&Arc<OwnedFd>> {
        #[cfg(target_os = "linux")]
        if let DescriptorKind::LibraryReceiver(watch) = &mut self.kind
            && _poller.reactor() == Reactor::IoUring
        {
            if watch.is_none() {
                *watch = Some(ReceiverWatch(Arc::new(self.fd.try_clone()?)));
            }
            return Ok(&watch.as_ref().unwrap().0);
        }
        Ok(&self.fd)
    }
}

impl Sockets {
    /// iOS has no compiler workers, so its runtime never makes the pair.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn library_pipe(&mut self) -> io::Result<(u64, u64)> {
        self.reserve(2)?;
        let (producer, receiver) = UnixStream::pair()?;
        producer.set_nonblocking(true)?;
        receiver.set_nonblocking(true)?;
        let producer = self
            .insert(producer.into())
            .expect("reserved producer slot");
        let receiver = self
            .insert_fd(
                Arc::new(receiver.into()),
                DescriptorKind::LibraryReceiver(None),
                0,
            )
            .expect("reserved receiver slot");
        Ok((producer, receiver))
    }

    pub fn is_library_receiver(&self, key: u64) -> bool {
        let index = (key >> 2) as u32 as usize;
        self.slots.get(index).is_some_and(|slot| {
            key & 3 == 0
                && key >> 34 == u64::from(slot.generation)
                && slot.record.as_ref().is_some_and(|record| {
                    matches!(record.kind, DescriptorKind::LibraryReceiver(_))
                        && record.owners == 1
                        && record.waiters == [None; 2]
                })
        })
    }

    /// Withdraw this identity from the Unit poller and hand its descriptor
    /// to the admitted job. A rejected key cannot consume another socket.
    pub fn take_library_receiver(&mut self, key: u64) -> io::Result<LibraryInputSocket> {
        if !self.is_library_receiver(key) {
            return Err(io::Error::from_raw_os_error(libc::EBADF));
        }
        let SocketTransfer(record) = self.detach(key)?;
        let DescriptorKind::LibraryReceiver(watch) = record.kind else {
            unreachable!()
        };
        let fd =
            Arc::try_unwrap(record.fd).map_err(|_| io::Error::from_raw_os_error(libc::EBUSY))?;
        Ok(LibraryInputSocket {
            stream: UnixStream::from(fd),
            _watch: watch,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write},
        os::fd::AsFd,
    };

    #[test]
    fn library_pipe_transfers_only_the_live_whole_receiver() {
        let mut sockets = Sockets::default();
        let (producer, receiver) = sockets.library_pipe().unwrap();
        assert_ne!(producer, receiver);
        for key in [producer, receiver] {
            let fd = sockets.fd(key);
            // SAFETY: both descriptors are still owned by this table.
            assert_ne!(
                unsafe { libc::fcntl(fd, libc::F_GETFD) } & libc::FD_CLOEXEC,
                0
            );
            assert_ne!(
                unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_NONBLOCK,
                0
            );
        }
        let (read, write) = sockets.split(receiver);
        for wrong in [
            producer,
            receiver,
            read,
            write,
            receiver ^ (1 << 34),
            u64::MAX,
        ] {
            assert_eq!(
                sockets
                    .take_library_receiver(wrong)
                    .err()
                    .unwrap()
                    .raw_os_error(),
                Some(libc::EBADF)
            );
        }
        sockets.rejoin(receiver);
        let tag = sockets.arm(receiver, false, 17).unwrap();
        assert!(sockets.take_library_receiver(receiver).is_err());
        sockets.disarm(receiver, false);
        let original_fd = sockets.fd(receiver);
        let mut stream = sockets.take_library_receiver(receiver).unwrap();
        assert_eq!(stream.stream.as_raw_fd(), original_fd);
        assert!(sockets.take_library_receiver(receiver).is_err());
        let (next_producer, next_receiver) = sockets.library_pipe().unwrap();
        assert!(sockets.take_library_receiver(receiver).is_err());
        sockets.dispatch(tag, crate::ready::Ready::READABLE, |_| {
            panic!("retired watch")
        });
        assert!(sockets.release(next_producer));
        assert!(sockets.release(next_receiver));

        let mut other = Sockets::default();
        let key = other.attach(sockets.detach(producer).unwrap()).unwrap();
        assert!(sockets.is_empty());
        assert!(other.take_library_receiver(key).is_err());
        let (read, write) = other.split(key);
        let mut peer =
            UnixStream::from(other.record(write).fd.as_fd().try_clone_to_owned().unwrap());
        peer.write_all(b"manifest").unwrap();
        assert!(!other.release(write));
        let mut received = Vec::new();
        stream.stream.read_to_end(&mut received).unwrap();
        assert_eq!(received, b"manifest");
        drop(stream);
        assert_eq!(peer.read(&mut [0]).unwrap(), 0);
        assert!(other.release(read));
    }

    #[test]
    fn library_pipe_fd_exhaustion_publishes_neither_endpoint() {
        const CHILD: &str = "HIRSEL_TEST_LIBRARY_PIPE_NOFILE";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "reactor::library_pipe::tests::library_pipe_fd_exhaustion_publishes_neither_endpoint"])
                .env(CHILD, "1").output().unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{output:?}"
            );
            return;
        }
        let mut sockets = Sockets::default();
        let (producer, receiver) = sockets.library_pipe().unwrap();
        let limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: only this single-test child loses the ability to open fds.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
        assert_eq!(
            sockets.library_pipe().unwrap_err().raw_os_error(),
            Some(libc::EMFILE)
        );
        assert_eq!(sockets.len(), 2);
        assert!(sockets.release(producer));
        assert!(sockets.take_library_receiver(receiver).is_ok());
    }
}
