use super::{
    admit, pipe,
    ready::{READ, Readiness, Watch},
    session::{Event, Wire},
};
use crate::{
    operator::{Answer, Ask, Class},
    operator_cli::pitr_decision::host_restore,
};
use std::{
    fs::File,
    io::{self, Read},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
};

pub(super) struct Restoring {
    state: PathBuf,
    generation: u64,
    working: bool,
    replies: mpsc::Receiver<(u64, Event)>,
    sender: mpsc::Sender<(u64, Event)>,
    wake: File,
    waker: Arc<File>,
    _watch: Watch,
}

impl Restoring {
    pub(super) fn new(poll: &Readiness, state: &Path) -> io::Result<Self> {
        let (wake, write) = pipe()?;
        let mut watch = poll.watch(wake.as_raw_fd());
        watch.set(READ)?;
        let (sender, replies) = mpsc::channel();
        Ok(Self {
            state: state.into(),
            generation: 0,
            working: false,
            replies,
            sender,
            wake,
            waker: admit::waker(write)?,
            _watch: watch,
        })
    }

    pub(super) fn new_session(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn start(&mut self, conn: u64, body: &[u8]) -> Option<Event> {
        if self.working {
            return Some(Event::RestoreResult(
                conn,
                Answer::Error(Class::Busy, "another restore operation is running".into()).encode(),
            ));
        }
        let Ok(Ask::Pinned(hi, lo, request)) = Ask::decode(body) else {
            return Some(Event::RestoreResult(
                conn,
                Answer::Error(Class::Protocol, "invalid restore operation".into()).encode(),
            ));
        };
        let generation = self.generation;
        let (state, sender, wake) = (self.state.clone(), self.sender.clone(), self.waker.clone());
        match std::thread::Builder::new()
            .name("hirsel-restore".into())
            .spawn(move || {
                let answer = match Ask::decode(&request) {
                    Ok(ask) => host_restore(&state, hi, lo, ask),
                    Err(_) => Answer::Error(Class::Protocol, "invalid pinned restore".into()),
                };
                let answer = answer.encode();
                let _ = sender.send((generation, Event::RestoreResult(conn, answer)));
                admit::wake(&wake);
            }) {
            Ok(_) => {
                self.working = true;
                None
            }
            Err(error) => Some(Event::RestoreResult(
                conn,
                Answer::Error(Class::Store, error.to_string()).encode(),
            )),
        }
    }

    pub(super) fn reply(&mut self) -> Option<Event> {
        let mut bytes = [0; 64];
        while matches!((&self.wake).read(&mut bytes), Ok(n) if n > 0) {}
        let (generation, event) = self.replies.try_recv().ok()?;
        self.working = false;
        (generation == self.generation).then_some(event)
    }
}
