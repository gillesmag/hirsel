//! The group and Place directories a retirement or tenancy drop owes (RUNNER-SPEC §14.5
//! "Removing a group", step 4; launch.md "Group directories"). The host asks for each by
//! its group name or `(place, incarnation)`, from which the launcher derives the directory
//! beneath `STATE/groups` or `STATE/places`, and asks again at every start until
//! `StoreDeleted` or `PlaceDropped` answers it, so the launcher keeps no record of its own:
//! a deletion that fails, or one a lost launcher left half done, is answered with nothing.
use super::admit;
use super::group_dir::GroupDirs;
use super::pipe;
use super::place_dir::PlaceDirs;
use super::ready::{READ, Readiness, Watch};
use super::session::{Attempt, Child, Event, Group};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Group(String),
    Place(u64, u64),
    Fork(Child, Group, Attempt, u64),
}

/// The deletions that run, each on its own thread so a large store does not hold the loop.
pub(super) struct Deletions {
    running: BTreeSet<Target>,
    ended: mpsc::Receiver<(Target, bool)>,
    sender: mpsc::Sender<(Target, bool)>,
    wake: File,
    waker: Arc<File>,
    groups: GroupDirs,
    places: PlaceDirs,
    _watch: Watch,
}

impl Deletions {
    pub(super) fn new(poll: &Readiness, groups: GroupDirs, places: PlaceDirs) -> io::Result<Self> {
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
            places,
            _watch: watch,
        })
    }

    /// Delete the directory of the retired group `name`. A second ask for a name whose
    /// deletion runs adds nothing.
    pub(super) fn delete(&mut self, name: String) {
        let target = Target::Group(name.clone());
        if !self.running.insert(target.clone()) {
            return;
        }
        let key = target.clone();
        let (sender, waker, groups) =
            (self.sender.clone(), self.waker.clone(), self.groups.clone());
        let spawned = std::thread::Builder::new()
            .name("store-delete".into())
            .spawn(move || {
                // A directory already gone is deleted.
                let gone = groups.remove(&name).is_ok();
                let _ = sender.send((target, gone));
                admit::wake(&waker);
            });
        if spawned.is_err() {
            self.running.remove(&key);
        }
    }

    pub(super) fn reap_fork(
        &mut self,
        state: PathBuf,
        source: Child,
        target: Group,
        attempt: Attempt,
        generation: u64,
        discard_destination: bool,
        forks: File,
        lease: File,
    ) {
        let groups = self.groups.clone();
        let key = Target::Fork(source.clone(), target.clone(), attempt, generation);
        if !self.running.insert(key.clone()) {
            return;
        }
        let (sender, waker, done) = (self.sender.clone(), self.waker.clone(), key.clone());
        let spawned = std::thread::Builder::new()
            .name("fork-reap".into())
            .spawn(move || {
                let removed = super::fork_job::reclaim_capture(
                    &state,
                    &source.group,
                    &target,
                    attempt,
                    forks,
                    lease,
                    discard_destination.then_some(&groups),
                )
                .is_ok();
                let _ = sender.send((done, removed));
                admit::wake(&waker);
            });
        if spawned.is_err() {
            self.running.remove(&key);
        }
    }

    /// Remove the Place tenancy leaf `STATE/places/<place>/<incarnation>` and its parent
    /// `STATE/places/<place>` when empty. A failed removal is answered with nothing.
    pub(super) fn drop_place(&mut self, place: u64, incarnation: u64) {
        if place == 0 || incarnation == 0 {
            return;
        }
        let target = Target::Place(place, incarnation);
        if !self.running.insert(target.clone()) {
            return;
        }
        let (sender, waker, places) =
            (self.sender.clone(), self.waker.clone(), self.places.clone());
        let spawned = std::thread::Builder::new()
            .name("place-drop".into())
            .spawn(move || {
                let gone = places.remove(place, incarnation).is_ok();
                let _ = sender.send((target, gone));
                admit::wake(&waker);
            });
        if spawned.is_err() {
            self.running.remove(&Target::Place(place, incarnation));
        }
    }

    /// `StoreDeleted` or `PlaceDropped` for each deletion that left nothing at its leaf.
    pub(super) fn ended(&mut self) -> Vec<Event> {
        let mut drained = [0; 64];
        while matches!((&self.wake).read(&mut drained), Ok(n) if n > 0) {}
        let mut events = Vec::new();
        while let Ok((target, gone)) = self.ended.try_recv() {
            self.running.remove(&target);
            if gone {
                match target {
                    Target::Fork(source, target, attempt, generation) => {
                        events.push(Event::ForkReaped(source, target, attempt, generation))
                    }
                    Target::Group(name) => events.push(Event::StoreDeleted(name)),
                    Target::Place(place, incarnation) => {
                        events.push(Event::PlaceDropped(place, incarnation))
                    }
                }
            }
        }
        events
    }
}
