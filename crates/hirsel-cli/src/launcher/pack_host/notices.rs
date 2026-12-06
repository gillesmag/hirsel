//! The pack host's notices: queued under `board`, written by one thread.
use super::{Child, Notice, Phase, Wire};
use crate::resident::wire::write_message;
use std::collections::BTreeMap;
use std::io;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};

/// How many notices may wait for the launcher to read them. A launcher that
/// falls further behind has stopped serving this host.
const NOTICE_BACKLOG: usize = 1024;

/// The launcher stopped reading notices: the socket and the backlog are full.
/// The host closes rather than park a thread that holds `board`.
#[derive(Debug)]
pub(super) struct NoticesStalled;

impl std::fmt::Display for NoticesStalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the launcher stopped reading notices with {NOTICE_BACKLOG} queued"
        )
    }
}

impl std::error::Error for NoticesStalled {}

/// The notice queue and the Places it reports on. An end is reported from a
/// pool worker, so every notice is queued under this one lock, and no pool
/// call or descriptor write is made while it is held: one writer thread
/// drains the queue onto the launcher's stream.
pub(super) struct Board {
    queue: SyncSender<Vec<u8>>,
    /// Shut down when the queue is full, to wake the order read.
    stream: UnixStream,
    stalled: bool,
    pub(super) places: BTreeMap<Child, Phase>,
}

impl Board {
    pub(super) fn new(notices: UnixStream) -> io::Result<Self> {
        let (queue, queued) = sync_channel::<Vec<u8>>(NOTICE_BACKLOG);
        let mut writer = notices.try_clone()?;
        std::thread::Builder::new()
            .name("pack-host-notices".into())
            .spawn(move || {
                for notice in queued {
                    // A launcher that has gone ends this host at its next order read.
                    if write_message(&mut writer, &notice, &[]).is_err() {
                        return;
                    }
                }
            })?;
        Ok(Self {
            queue,
            stream: notices,
            stalled: false,
            places: BTreeMap::new(),
        })
    }

    pub(super) fn tell(&mut self, notice: Notice) {
        match self.queue.try_send(notice.encode()) {
            // A writer that stopped has seen the launcher go.
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(_)) => {
                self.stalled = true;
                let _ = self.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    pub(super) fn check(&self) -> io::Result<()> {
        if self.stalled {
            return Err(io::Error::other(NoticesStalled));
        }
        Ok(())
    }
}
