use super::{
    AdmissionError, ObjectKey, check_hash, object_error, packed, read_stored_object, read_verified,
};
use crate::code_store::{CodeStore, Object, ObjectKind};
use hirsel_core_ids::ContentHash;
use hirsel_core_ir::decode::Debit;
use hirsel_core_ir::normal::PackedClosure;
use hirsel_core_ir::release_recipe::{BodyRef, ObjectRef};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

type PackSlot = Mutex<Option<Arc<PackedClosure>>>;

#[derive(Default)]
struct BodyPackCache {
    recent: VecDeque<(u32, Arc<PackSlot>)>,
    slots: BTreeMap<u32, Weak<PackSlot>>,
    #[cfg(test)]
    loads: Vec<u32>,
}

impl BodyPackCache {
    fn slot(&mut self, index: u32) -> Arc<PackSlot> {
        if let Some(pos) = self.recent.iter().position(|(cached, _)| *cached == index) {
            let entry = self.recent.remove(pos).expect("found cached pack");
            let slot = Arc::clone(&entry.1);
            self.recent.push_back(entry);
            return slot;
        }
        let slot = if let Some(slot) = self.slots.get(&index).and_then(Weak::upgrade) {
            slot
        } else {
            self.slots.retain(|_, slot| slot.strong_count() > 0);
            let slot = Arc::default();
            self.slots.insert(index, Arc::downgrade(&slot));
            slot
        };
        // Keep up to one active pack per worker (capped at 4) so adjacent
        // workers crossing pack boundaries do not evict each other's pack.
        let cap = hirsel_guard::jobs().clamp(1, 4);
        while self.recent.len() >= cap {
            self.recent.pop_front();
        }
        self.recent.push_back((index, Arc::clone(&slot)));
        slot
    }
}

pub(crate) struct BodySource {
    backend: BodySourceBackend,
    packs: Arc<[ObjectRef]>,
    pack_cache: Mutex<BodyPackCache>,
    /// Only verified compressed bytes cross assembly phases. Decoded chunks
    /// (including on dev requests) are only held by the single-pack cache
    /// and its in-flight readers.
    request: Mutex<Option<BTreeMap<ContentHash, Arc<[u8]>>>>,
}

pub(crate) struct RequestHold<'a>(&'a BodySource);

impl Drop for RequestHold<'_> {
    fn drop(&mut self) {
        self.0.release_request_packs();
    }
}

impl BodySource {
    pub(crate) fn store(
        store: CodeStore,
        prepared: Option<CodeStore>,
        packs: &[ObjectRef],
    ) -> Self {
        Self {
            backend: BodySourceBackend::Store { store, prepared },
            packs: Arc::from(packs),
            pack_cache: Mutex::default(),
            request: Mutex::default(),
        }
    }

    pub(crate) fn store_request(
        store: CodeStore,
        prepared: Option<CodeStore>,
        packs: &[ObjectRef],
    ) -> Self {
        Self {
            request: Mutex::new(Some(BTreeMap::new())),
            ..Self::store(store, prepared, packs)
        }
    }

    pub(crate) fn bundle(entries: BTreeMap<ObjectKey, Arc<[u8]>>, packs: &[ObjectRef]) -> Self {
        Self {
            backend: BodySourceBackend::Bundle(entries),
            packs: Arc::from(packs),
            pack_cache: Mutex::default(),
            request: Mutex::default(),
        }
    }

    pub(crate) fn reservation(
        store: CodeStore,
        prepared: Option<CodeStore>,
        staged: BTreeMap<ObjectKey, PathBuf>,
        packs: &[ObjectRef],
    ) -> Self {
        Self {
            backend: BodySourceBackend::Reservation {
                store,
                prepared,
                staged,
            },
            packs: Arc::from(packs),
            pack_cache: Mutex::default(),
            request: Mutex::default(),
        }
    }

    pub(crate) fn none() -> Self {
        Self {
            backend: BodySourceBackend::None,
            packs: Arc::from([]),
            pack_cache: Mutex::default(),
            request: Mutex::default(),
        }
    }

    pub(crate) fn read_verified(
        &self,
        kind: ObjectKind,
        object: &ObjectRef,
    ) -> Result<Vec<u8>, AdmissionError> {
        let key = ObjectKey {
            kind,
            hash: object.hash,
        };
        match &self.backend {
            BodySourceBackend::Store { store, prepared } => {
                match read_stored_object(
                    store,
                    kind,
                    object,
                    &crate::code_admission::limits::local_budget().debit(),
                ) {
                    Ok(bytes) => Ok(bytes),
                    Err(AdmissionError::Missing(_)) if prepared.is_some() => read_stored_object(
                        prepared.as_ref().unwrap(),
                        kind,
                        object,
                        &crate::code_admission::limits::local_budget().debit(),
                    ),
                    Err(err) => Err(err),
                }
            }
            BodySourceBackend::Bundle(entries) => {
                let bytes = entries
                    .get(&key)
                    .ok_or(AdmissionError::Missing(object.hash))?;
                if bytes.len() as u64 != object.len {
                    return Err(AdmissionError::Hash(object.hash));
                }
                check_hash(kind.hash(bytes), object.hash)?;
                Ok(bytes.to_vec())
            }
            BodySourceBackend::Reservation {
                store,
                prepared,
                staged,
            } => {
                if let Some(path) = staged.get(&key)
                    && let Ok(file) = std::fs::File::open(path)
                {
                    let file = Object::file(file).map_err(|e| object_error(object.hash, e))?;
                    read_verified(
                        file,
                        kind,
                        object,
                        &crate::code_admission::limits::local_budget().debit(),
                    )
                } else if let Ok(file) = store.open(kind, object.hash) {
                    read_verified(
                        file,
                        kind,
                        object,
                        &crate::code_admission::limits::local_budget().debit(),
                    )
                } else if let Some(prepared) = prepared
                    && let Ok(file) = prepared.open(kind, object.hash)
                {
                    read_verified(
                        file,
                        kind,
                        object,
                        &crate::code_admission::limits::local_budget().debit(),
                    )
                } else {
                    Err(AdmissionError::Missing(object.hash))
                }
            }
            BodySourceBackend::None => Err(AdmissionError::Missing(object.hash)),
        }
    }

    pub(crate) fn clear_pack_cache(&self) {
        self.pack_cache.lock().unwrap().recent.clear();
    }

    pub(crate) fn release_request_packs(&self) {
        *self.request.lock().unwrap() = None;
        self.clear_pack_cache();
    }

    pub(crate) fn hold_request(&self) -> RequestHold<'_> {
        RequestHold(self)
    }

    pub(super) fn read_held(
        &self,
        kind: ObjectKind,
        object: &ObjectRef,
        budget: &Debit<'_>,
        read: impl FnOnce(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<Vec<u8>, AdmissionError> {
        if kind != ObjectKind::Body || !self.packs.contains(object) {
            return read(kind, object, budget);
        }
        if let Some(bytes) = self.held_pack(object.hash) {
            budget.check().map_err(|e| {
                AdmissionError::from(e).with_limit_context(None, Some(kind), Some(object.hash))
            })?;
            return Ok(bytes.to_vec());
        }
        let bytes = read(kind, object, budget)?;
        if let Some(request) = &mut *self.request.lock().unwrap() {
            request.insert(object.hash, Arc::from(bytes.as_slice()));
        }
        Ok(bytes)
    }

    fn held_pack(&self, hash: ContentHash) -> Option<Arc<[u8]>> {
        self.request.lock().unwrap().as_ref()?.get(&hash).cloned()
    }

    #[cfg(test)]
    pub(crate) fn pack_loads(&self) -> Vec<u32> {
        self.pack_cache.lock().unwrap().loads.clone()
    }

    pub(super) fn load_pack(&self, pack_idx: u32) -> Result<Arc<PackedClosure>, AdmissionError> {
        let pack_ref = self
            .packs
            .get(pack_idx as usize)
            .ok_or(AdmissionError::Malformed("body pack index out of range"))?;
        let slot = self.pack_cache.lock().unwrap().slot(pack_idx);
        let mut loaded = slot.lock().unwrap();
        if let Some(pack) = &*loaded {
            return Ok(Arc::clone(pack));
        }
        let held = self.held_pack(pack_ref.hash);
        let read;
        let compressed = match held.as_deref() {
            Some(bytes) => bytes,
            None => {
                read = self.read_held(
                    ObjectKind::Body,
                    pack_ref,
                    &crate::code_admission::limits::local_budget().debit(),
                    |kind, object, _| self.read_verified(kind, object),
                )?;
                &read
            }
        };
        #[cfg(test)]
        self.pack_cache.lock().unwrap().loads.push(pack_idx);
        let decoded = Arc::new(packed::decode_pack(
            compressed,
            pack_ref.hash,
            &crate::code_admission::limits::local_budget().debit(),
        )?);
        *loaded = Some(Arc::clone(&decoded));
        Ok(decoded)
    }

    pub(crate) fn read_module(
        &self,
        pair: &BodyRef,
    ) -> Result<hirsel_core_ir::Module, AdmissionError> {
        let Some(pack_idx) = pair.pack else {
            let bytes = self.read_verified(ObjectKind::Body, &pair.body)?;
            return Ok(hirsel_core_ir::normal::assembly_module(&bytes));
        };
        let pack = self.load_pack(pack_idx)?;
        let entry = pack
            .find_body(pair.body.hash)
            .ok_or(AdmissionError::Missing(pair.body.hash))?;
        Ok(pack.unpack_module(entry)?)
    }

    pub(crate) fn read_body(&self, pair: &BodyRef) -> Result<Vec<u8>, AdmissionError> {
        let Some(pack_idx) = pair.pack else {
            return self.read_verified(ObjectKind::Body, &pair.body);
        };
        let pack = self.load_pack(pack_idx)?;
        let entry = pack
            .find_body(pair.body.hash)
            .ok_or(AdmissionError::Missing(pair.body.hash))?;
        pack.unpack_body(
            entry,
            pair.body.len,
            &crate::code_admission::limits::local_budget().debit(),
        )?
        .ok_or(AdmissionError::Hash(pair.body.hash))
    }

    pub(crate) fn read_annex(&self, pair: &BodyRef) -> Result<Vec<u8>, AdmissionError> {
        let Some(pack_idx) = pair.pack else {
            return self.read_verified(ObjectKind::Annex, &pair.annex);
        };
        let pack = self.load_pack(pack_idx)?;
        let entry = pack
            .find_body(pair.body.hash)
            .ok_or(AdmissionError::Missing(pair.body.hash))?;
        let bytes = pack.annex_bytes(entry);
        if bytes.len() as u64 != pair.annex.len {
            return Err(AdmissionError::Hash(pair.annex.hash));
        }
        Ok(bytes.to_vec())
    }
}

enum BodySourceBackend {
    Store {
        store: CodeStore,
        prepared: Option<CodeStore>,
    },
    Bundle(BTreeMap<ObjectKey, Arc<[u8]>>),
    Reservation {
        store: CodeStore,
        prepared: Option<CodeStore>,
        staged: BTreeMap<ObjectKey, PathBuf>,
    },
    None,
}
