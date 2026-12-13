use super::assets::need_events;
use super::session::{Attempt, Event};
use bytes::Bytes;
use hirsel_pkg::package_content::{CONTENT_LIMIT, Content, Root};
use hirsel_pkg::package_store::{Entry, PackageStore};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRoot {
    pub root: [u8; 32],
    pub len: u64,
}

pub(super) struct PackageStager {
    store: PackageStore,
    pending: HashMap<Attempt, Pending>,
}

#[derive(Default)]
struct Pending {
    needs: VecDeque<PackageRoot>,
    bytes: Vec<u8>,
}

impl PackageStager {
    pub(super) fn new(state: &Path) -> Self {
        Self {
            store: PackageStore::new(Some(state.join("packages"))).expect("explicit package store"),
            pending: HashMap::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.pending.clear();
    }

    pub(super) fn cancel(&mut self, a: Attempt) {
        self.pending.remove(&a);
    }

    pub(super) fn contains(&self, a: Attempt) -> bool {
        self.pending.contains_key(&a)
    }

    pub(super) fn start(
        &mut self,
        a: Attempt,
        manifest: Vec<PackageRoot>,
        held: Vec<[u8; 32]>,
    ) -> Vec<Event> {
        self.cancel(a);
        match self.start_inner(a, manifest, held) {
            Ok(events) => events,
            Err(why) => vec![Event::AssetsFailed(a, why)],
        }
    }

    fn start_inner(
        &mut self,
        a: Attempt,
        manifest: Vec<PackageRoot>,
        held: Vec<[u8; 32]>,
    ) -> Result<Vec<Event>, String> {
        let mut seen = BTreeSet::new();
        if manifest.is_empty()
            || manifest.iter().any(|entry| {
                entry.len == 0 || entry.len > CONTENT_LIMIT as u64 || !seen.insert(entry.root)
            })
        {
            return Err("malformed package root manifest".into());
        }
        let held: BTreeSet<_> = held.into_iter().collect();
        let mut pending = Pending::default();
        for entry in manifest {
            if held.contains(&entry.root) {
                match self
                    .store
                    .read(Root(entry.root))
                    .map_err(|e| e.to_string())?
                {
                    Entry::Present(library) if library.encoded.len() as u64 == entry.len => {
                        continue;
                    }
                    Entry::Present(_) => {
                        return Err("held package root has a different length".into());
                    }
                    Entry::Missing | Entry::Damaged => (),
                }
            }
            pending.needs.push_back(entry);
        }
        let digests: Vec<_> = pending
            .needs
            .iter()
            .map(|entry| entry.root.to_vec())
            .collect();
        let events = if digests.is_empty() {
            vec![Event::AssetsNeed(a, Vec::new(), true)]
        } else {
            need_events(a, digests)
        };
        self.pending.insert(a, pending);
        Ok(events)
    }

    pub(super) fn data(&mut self, a: Attempt, chunk: &[u8]) -> Event {
        let pending = self.pending.get_mut(&a).expect("package upload");
        match pending.put(chunk, &self.store) {
            Ok(()) => Event::AssetsAccepted(a),
            Err(why) => {
                self.cancel(a);
                Event::AssetsFailed(a, why)
            }
        }
    }

    pub(super) fn end(&mut self, a: Attempt) -> Event {
        let pending = self.pending.remove(&a).expect("package upload");
        if pending.needs.is_empty() {
            Event::PackagesStaged(a)
        } else {
            Event::AssetsFailed(a, "package upload is incomplete".into())
        }
    }
}

impl Pending {
    fn put(&mut self, chunk: &[u8], store: &PackageStore) -> Result<(), String> {
        let entry = self.needs.front().ok_or("no outstanding package root")?;
        let width = (entry.len - self.bytes.len() as u64).min(65536);
        if chunk.len() as u64 != width {
            return Err("expected a full chunk or the package's final bytes".into());
        }
        self.bytes.extend_from_slice(chunk);
        if self.bytes.len() as u64 == entry.len {
            let root = Root(entry.root);
            if Root::of(&self.bytes) != root {
                return Err(format!("staged bytes do not match package root {root}"));
            }
            let bytes = Bytes::from(std::mem::take(&mut self.bytes));
            Content::decode_as(&bytes, false)?;
            store
                .install_entry(root, &bytes)
                .map_err(|e| e.to_string())?;
            self.needs.pop_front();
        }
        Ok(())
    }
}
