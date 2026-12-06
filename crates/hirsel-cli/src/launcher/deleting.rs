//! The group directories a `Delete` retirement owes (RUNNER-SPEC §14.5 "Removing a group",
//! step 4). The host asks for each by its group's name, from which the launcher derives the
//! directory beneath `STATE/groups`, and asks again at every start until `StoreDeleted`
//! answers it, so the launcher keeps no record of its own: a deletion that fails, or one a
//! lost launcher left half done, is answered with nothing.
use super::admit;
use super::group_dir::GroupDirs;
use super::pipe;
use super::ready::{READ, Readiness, Watch};
use super::session::Event;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::sync::{Arc, mpsc};

/// The deletions that run, each on its own thread so a large store does not hold the loop.
pub(super) struct Deletions {
    running: BTreeSet<String>,
    ended: mpsc::Receiver<(String, bool)>,
    sender: mpsc::Sender<(String, bool)>,
    wake: File,
    waker: Arc<File>,
    groups: GroupDirs,
    _watch: Watch,
}

impl Deletions {
    pub(super) fn new(poll: &Readiness, groups: GroupDirs) -> io::Result<Self> {
        let (wake, write) = pipe()?;
        let watch = poll.watch(wake.as_raw_fd(), READ)?;
        let (sender, ended) = mpsc::channel();
        Ok(Self {
            running: BTreeSet::new(),
            ended,
            sender,
            wake,
            waker: admit::waker(write)?,
            groups,
            _watch: watch,
        })
    }

    /// Delete the directory of the retired group `name`. A second ask for a name whose
    /// deletion runs adds nothing.
    pub(super) fn delete(&mut self, name: String) {
        if !self.running.insert(name.clone()) {
            return;
        }
        let (sender, waker, groups) =
            (self.sender.clone(), self.waker.clone(), self.groups.clone());
        let spawned = std::thread::Builder::new()
            .name("store-delete".into())
            .spawn({
                let name = name.clone();
                move || {
                    // A directory already gone is deleted.
                    let gone = groups.remove(&name).is_ok();
                    let _ = sender.send((name, gone));
                    admit::wake(&waker);
                }
            });
        if spawned.is_err() {
            self.running.remove(&name);
        }
    }

    /// `StoreDeleted` for each deletion that left nothing of its store.
    pub(super) fn ended(&mut self) -> Vec<Event> {
        let mut drained = [0; 64];
        while matches!((&self.wake).read(&mut drained), Ok(n) if n > 0) {}
        let mut events = Vec::new();
        while let Ok((name, gone)) = self.ended.try_recv() {
            self.running.remove(&name);
            if gone {
                events.push(Event::StoreDeleted(name));
            }
        }
        events
    }
}
