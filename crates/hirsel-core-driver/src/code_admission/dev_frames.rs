//! Immutable decoded inputs held by a dev worker for its last admitted recipe.
//! Only the local compiler-cache path uses these with fixed local decode limits.
use super::*;
use hirsel_core_ir::release_recipe::BodyRef;
use hirsel_core_ir::static_data::StaticValue;
use std::collections::BTreeMap;
use std::sync::Arc;

type Key = (ContentHash, u64);

fn key(object: &ObjectRef) -> Key {
    (object.hash, object.len)
}

#[derive(Default)]
pub(crate) struct DevFrames {
    groups: BTreeMap<Key, Group>,
    cores: BTreeMap<Key, Arc<Core>>,
    annex_bytes: BTreeMap<Key, Arc<[u8]>>,
    annexes: BTreeMap<(Key, Key), Arc<Annex>>,
    values: BTreeMap<Key, (ContentHash, ContentHash, StaticValue)>,
}

pub(super) struct Frames<'a> {
    previous: Option<&'a DevFrames>,
    pub(super) next: DevFrames,
}

impl<'a> Frames<'a> {
    pub(super) fn new(previous: Option<&'a DevFrames>) -> Self {
        Self {
            previous,
            next: DevFrames::default(),
        }
    }

    pub(super) fn group(
        &mut self,
        object: &ObjectRef,
        budget: &Debit<'_>,
        load: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<Group, AdmissionError> {
        let k = key(object);
        let group = match self.previous.and_then(|prior| prior.groups.get(&k)) {
            Some(group) => group.clone(),
            None => Group::decode(&load()?, budget)?,
        };
        if self.previous.is_some() {
            self.next.groups.insert(k, group.clone());
        }
        Ok(group)
    }

    pub(super) fn body(
        &mut self,
        pair: &BodyRef,
        budget: &Debit<'_>,
        rows: &mut std::collections::HashSet<hirsel_core_layout::Row>,
        row_memory: &Debit<'_>,
        prepared: Option<&PreparedObjects>,
        mut load: impl FnMut(ObjectKind, &ObjectRef, &Debit<'_>) -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<Body, AdmissionError> {
        let core_key = key(&pair.body);
        let annex_key = key(&pair.annex);
        let core = match self.previous.and_then(|prior| prior.cores.get(&core_key)) {
            Some(core) => core.clone(),
            None => {
                let bytes = load(ObjectKind::Body, &pair.body, budget)?;
                let mut decoded = normal::decode(&bytes, budget)?;
                drop(bytes);
                for row in &mut decoded.module.types {
                    budget.check()?;
                    if let Some(shared) = rows.get(row) {
                        *row = std::sync::Arc::clone(shared);
                    } else {
                        charge_map::<hirsel_core_layout::Row, ()>(row_memory, 1)?;
                        rows.insert(row.clone());
                    }
                }
                charge_rows::<(Core, usize, usize)>(budget, 1)?;
                Arc::new(Core::new(decoded, budget)?)
            }
        };
        let decode_annex = |bytes: &[u8]| {
            if prepared.is_some_and(|p| p.covers_pair(pair)) {
                Annex::read_frame(bytes, core.decoded.module.functions.len(), budget)
            } else {
                Annex::decode(bytes, &core.decoded.module, budget)
            }
        };
        let annex = if let Some(prior) = self.previous {
            let bytes = match self.next.annex_bytes.entry(annex_key) {
                Entry::Occupied(slot) => slot.into_mut(),
                Entry::Vacant(slot) => slot.insert(match prior.annex_bytes.get(&annex_key) {
                    Some(bytes) => bytes.clone(),
                    None => Arc::from(load(ObjectKind::Annex, &pair.annex, budget)?),
                }),
            };
            let pair_key = (core_key, annex_key);
            let annex = match prior.annexes.get(&pair_key) {
                Some(annex) => annex.clone(),
                None => Arc::new(decode_annex(bytes)?),
            };
            self.next.annexes.insert(pair_key, annex.clone());
            self.next.cores.insert(core_key, core.clone());
            annex
        } else {
            let bytes = load(ObjectKind::Annex, &pair.annex, budget)?;
            charge_rows::<(Annex, usize, usize)>(budget, 1)?;
            Arc::new(decode_annex(&bytes)?)
        };
        Ok(Body {
            core,
            annex,
            values: Vec::new(),
        })
    }

    pub(super) fn verified_core(&self, object: &ObjectRef) -> bool {
        self.previous
            .is_some_and(|prior| prior.cores.contains_key(&key(object)))
    }

    pub(super) fn value(
        &mut self,
        object: &ObjectRef,
        budget: &Debit<'_>,
        load: impl FnOnce() -> Result<Vec<u8>, AdmissionError>,
    ) -> Result<(ContentHash, ContentHash, StaticValue), AdmissionError> {
        let k = key(object);
        let value = match self.previous.and_then(|prior| prior.values.get(&k)) {
            Some(value) => value.clone(),
            None => {
                let (hash, value) =
                    hirsel_core_ir::static_data::decode_value_object(&load()?, budget)?;
                (hash, object.hash, value)
            }
        };
        if self.previous.is_some() {
            self.next.values.insert(k, value.clone());
        }
        Ok(value)
    }
}

impl DevFrames {
    pub(crate) fn admit(
        &mut self,
        compiler: CompilerIdentity,
        store: &CodeStore,
        root: ContentHash,
    ) -> Result<VerifiedRelease, AdmissionError> {
        super::prepared::admit_local_with_verifier::<true>(
            store,
            root,
            &limits::local_admission_limits(),
            &NativeSemantics,
            HostInstallation::Current(compiler),
            VerifyCore::Dev(self),
        )
    }
}
