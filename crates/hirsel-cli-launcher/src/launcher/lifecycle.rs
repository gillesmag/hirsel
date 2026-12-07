//! Native objects kept by admission reservations (RUNNER-SPEC §14.3-§14.5).
use super::Images;
use super::admit::Admission;
use super::session::{Attempt, Event};
use super::supervision::{Collection, CollectionDecision};
use super::{Admissions, Launcher};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

/// The objects the launcher keeps and what holds them.
pub(super) struct ObjectLifecycle<I> {
    pub(super) images: I,
    reservations: BTreeMap<Attempt, BTreeSet<[u8; 32]>>,
}

impl<I: Images> ObjectLifecycle<I> {
    pub(super) fn new(images: I) -> Self {
        Self {
            images,
            reservations: BTreeMap::new(),
        }
    }

    /// Keep `objects` until the host releases `attempt`.
    pub(super) fn reserve(&mut self, attempt: Attempt, objects: BTreeSet<[u8; 32]>) {
        self.reservations
            .entry(attempt)
            .or_default()
            .extend(objects);
    }

    /// Remove every object neither `roots` nor a reservation keeps.
    /// The caller holds `admission`'s publish lock and has applied every written note.
    pub(super) fn collect(
        &mut self,
        roots: &[Vec<u8>],
        admission: Option<&Admission>,
        checkpoint: &mut dyn FnMut(),
    ) -> io::Result<u64> {
        let mut keep = BTreeSet::new();
        let mut whole = true;
        for root in roots {
            match <[u8; 32]>::try_from(root.as_slice()) {
                Ok(root) => drop(keep.insert(root)),
                Err(_) => whole = false,
            }
        }
        for objects in self.reservations.values() {
            keep.extend(objects);
        }
        // A launcher without a whole root set removes nothing.
        // Code objects an admission has reserved but not yet published stay, under the
        // admission store's collection lock.
        match (admission, whole) {
            (_, false) => Ok(0),
            (Some(a), true) => {
                a.under_collection(|reserved| self.images.collect(&keep, reserved, checkpoint))
            }
            (None, true) => self.images.collect(&keep, &|_| false, checkpoint),
        }
    }
}

impl<I: Images> Launcher<I> {
    pub(super) fn collect(&mut self, roots: &[Vec<u8>]) {
        if !self.collection(Collection::Query) {
            return self.emit(Event::Collected(0));
        }
        let mut next = true;
        self.session
            .collection_bind(&mut next, &mut self.supervisor, &self.poll);
        // Both locks span the sweep, including control checkpoints. Every record
        // already written has its note applied before the first deletion. No worker
        // can publish another record or change the code holds between deletions.
        let admission = self.admitting.as_ref().map(Admissions::admission);
        let _publishing = admission
            .as_ref()
            .map(|a| a.publish.lock().unwrap_or_else(|e| e.into_inner()));
        let notes = self.apply_admission_notes();
        let assets = self.asset_keep(roots);
        let mut visited = 0usize;
        let mut checkpoint = || {
            if next && visited.is_multiple_of(64) {
                self.session
                    .collection_bind(&mut next, &mut self.supervisor, &self.poll);
            }
            visited += 1;
        };
        let removed = self
            .objects
            .collect(roots, admission.as_deref(), &mut checkpoint)
            .and_then(|objects| {
                let Some(keep) = &assets else {
                    return Ok(objects);
                };
                Ok(objects + self.assets.collect(keep, &mut checkpoint)?)
            });
        self.collection(Collection::End);
        if !self.session.peer_closed() {
            self.session.extend(notes);
            self.emit(match removed {
                Ok(removed) => Event::Collected(removed),
                Err(error) => {
                    eprintln!("hirsel launcher: object collection failed: {error}");
                    Event::CollectFailed
                }
            });
        }
    }

    /// The asset generations a collection keeps: those `roots` name, those a child this
    /// launcher holds serves, and those a start waiting on its journal decision names. A
    /// root set that is not whole keeps everything (`None`). A generation digest names no
    /// assembly record, so the record sweep keeps nothing more for it.
    fn asset_keep(&mut self, roots: &[Vec<u8>]) -> Option<BTreeSet<[u8; 32]>> {
        let mut keep = BTreeSet::new();
        for root in roots {
            keep.insert(<[u8; 32]>::try_from(root.as_slice()).ok()?);
        }
        keep.extend(self.supervisor.linked_generations());
        keep.extend(self.journal.offered_generations());
        Some(keep)
    }

    /// Apply the supervisor's decision to the native object handles it names.
    pub(super) fn collection(&mut self, mut action: Collection) -> bool {
        loop {
            match self.supervisor.collection(action) {
                Some(CollectionDecision::Fenced(held)) => return held,
                Some(CollectionDecision::Drop(attempts, more)) => {
                    for attempt in attempts {
                        self.objects.reservations.remove(&attempt);
                    }
                    if !more {
                        return true;
                    }
                    action = Collection::End;
                }
                Some(CollectionDecision::DropAll) => {
                    self.objects.reservations.clear();
                    return true;
                }
                None => return false,
            }
        }
    }
}
