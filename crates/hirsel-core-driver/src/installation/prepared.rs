//! Install-time Core verification for canonical bodies with no app-bound constants.
use super::*;
use crate::code_admission::engine;
use crate::code_admission::{AdmissionError, ObjectKind};
use crate::code_store::CodeStore;
use hirsel_code_admission::prepared::{PreparedIndex, digest};
use hirsel_code_admission_host::prepared::{load_index, path};
use hirsel_core_ir::{FuncId, Identity};
use hirsel_core_ir::{decode::Debit, normal, release_recipe::BodyRef};
use std::collections::BTreeMap;
use std::sync::Arc;
mod contracts;
mod projections;

struct PreparedBody {
    code: Arc<[u8]>,
    annex: ContentHash,
    requirements: [u8; engine::ROW],
}

pub(crate) struct PreparedLibrary {
    compiler: ContentHash,
    image: ContentHash,
    target: String,
    bodies: BTreeMap<ContentHash, PreparedBody>,
    annexes: BTreeMap<ContentHash, Vec<u8>>,
    contracts: BTreeMap<Identity, contracts::Contract>,
}

impl PreparedLibrary {
    pub(crate) fn new(compiler: ContentHash, image: ContentHash, target: &str) -> Self {
        Self {
            compiler,
            image,
            target: target.to_owned(),
            bodies: BTreeMap::new(),
            annexes: BTreeMap::new(),
            contracts: BTreeMap::new(),
        }
    }

    pub(crate) fn verify_unit(
        &mut self,
        code: &Arc<[u8]>,
        annex: Vec<u8>,
    ) -> Result<(), AdmissionError> {
        let budget_budget = crate::code_admission::limits::local_budget();
        let budget = budget_budget.debit();
        let mut decoded = normal::decode(code, &budget)?;
        if decoded.constant_slots.is_empty() {
            hirsel_core_ir::wf::metering_with_budget(&decoded.module, &budget)?;
            let hash = ObjectKind::Body.hash(code);
            let identity = decoded.identity(FuncId(0), &budget)?;
            let contract = contracts::Contract::read(&mut decoded, hash, &budget)?;
            let mut requirements = [0; engine::ROW];
            engine::visit(&decoded.module, |r| {
                r.insert(&mut requirements);
                Ok(())
            })?;
            normal::Annex::decode(&annex, &decoded.module, &budget)?;
            let annex_hash = ObjectKind::Annex.hash(&annex);
            self.contracts.insert(identity, contract);
            self.annexes.entry(annex_hash).or_insert(annex);
            self.bodies.insert(
                hash,
                PreparedBody {
                    code: code.clone(),
                    annex: annex_hash,
                    requirements,
                },
            );
        }
        Ok(())
    }

    pub(super) fn publish(&self, root: &Path) -> io::Result<ContentHash> {
        let mut bytes = self.image.0.to_vec();
        let store = object_store(root);
        let groups = contracts::groups(&self.contracts)?;
        bytes.extend_from_slice(&(groups.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&(self.bodies.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&(self.annexes.len() as u64).to_le_bytes());
        for (hash, group) in groups
            .iter()
            .map(|(hash, bytes)| (hash, bytes))
            .collect::<BTreeMap<_, _>>()
        {
            install_file(group, &store.path(ObjectKind::Group, *hash), 0o444)?;
            bytes.extend_from_slice(&hash.0);
        }
        for (&body, unit) in &self.bodies {
            install_file(&unit.code, &store.path(ObjectKind::Body, body), 0o444)?;
            bytes.extend_from_slice(&body.0);
        }
        for (&hash, annex) in &self.annexes {
            install_file(annex, &store.path(ObjectKind::Annex, hash), 0o444)?;
            bytes.extend_from_slice(&hash.0);
        }
        for unit in self.bodies.values() {
            bytes.extend_from_slice(&unit.annex.0);
        }
        for unit in self.bodies.values() {
            bytes.extend_from_slice(&unit.requirements);
        }
        projections::write(&groups, &mut bytes)?;
        let digest = digest(self.compiler, &self.target, &bytes);
        install_file(&bytes, &path(root, digest), 0o444)?;
        Ok(digest)
    }
}

fn object_store(root: &Path) -> CodeStore {
    CodeStore::new(hirsel_pkg::installed::prepared_directory(root).join("objects"))
}

/// One or more installed prepared libraries resolved for an admission attempt.
/// All prepared packages in an installation share `objects: CodeStore`.
pub(crate) struct PreparedObjects {
    pub(crate) libraries: Vec<PreparedIndex>,
    pub(crate) objects: CodeStore,
}

impl PreparedObjects {
    pub(crate) fn covers(&self, body: &BodyRef) -> bool {
        self.libraries.iter().any(|library| library.covers(body))
    }

    pub(crate) fn contains(&self, kind: ObjectKind, hash: ContentHash) -> bool {
        self.libraries
            .iter()
            .any(|library| library.contains(kind, hash))
    }
}

impl Installed {
    pub(crate) fn prepared_digest(&self, target: &str, image: ContentHash) -> Option<ContentHash> {
        self.registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
            .find(|s| s.image == image)
            .map(|selection| selection.record)
    }

    /// Every registered prepared library `(image, record)` for `target`.
    pub(crate) fn prepared_digests(&self, target: &str) -> Vec<(ContentHash, ContentHash)> {
        self.registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
            .map(|selection| (selection.image, selection.record))
            .collect()
    }

    pub(crate) fn prepared_objects(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        target: &str,
        expected: ContentHash,
        budget: &Debit<'_>,
    ) -> Result<PreparedObjects, AdmissionError> {
        self.prepared_objects_multi(compiler, target, &[expected], budget)
    }

    /// The prepared library `expected` as a publication's coverage reads it.
    /// A dev worker loads and checks each version of its index file once
    /// (`working_sets::PREPARED_COVERAGE`); admission loads it on every
    /// request ([`Self::prepared_objects`]).
    pub(crate) fn prepared_coverage(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        target: &str,
        expected: ContentHash,
    ) -> Result<Arc<PreparedObjects>, AdmissionError> {
        let image = self
            .registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
            .find(|selection| selection.record == expected)
            .map(|selection| selection.image);
        // The index's digest covers every byte, so one file version under
        // one registration row checks the same way each time.
        let key = std::fs::metadata(path(&self.root, expected))
            .ok()
            .map(|metadata| crate::working_sets::PreparedKey {
                root: self.root.clone(),
                compiler: compiler.0,
                target: target.to_owned(),
                record: expected,
                image,
                file: crate::store::hpack::verified::FileId::of(&metadata),
            });
        crate::working_sets::PREPARED_COVERAGE.get_or(key, || {
            let budget = crate::code_admission::limits::local_budget();
            self.prepared_objects(compiler, target, expected, &budget.debit())
                .map(Arc::new)
        })
    }

    pub(crate) fn prepared_objects_multi(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        target: &str,
        expected: &[ContentHash],
        budget: &Debit<'_>,
    ) -> Result<PreparedObjects, AdmissionError> {
        let mut libraries = Vec::new();
        budget.reserve(&mut libraries, expected.len())?;
        for &digest in expected {
            libraries.push(self.load_prepared_index(compiler, target, digest, budget)?);
        }
        Ok(PreparedObjects {
            libraries,
            objects: object_store(&self.root),
        })
    }

    fn load_prepared_index(
        &self,
        compiler: hirsel_core_ids::CompilerIdentity,
        target: &str,
        expected: ContentHash,
        budget: &Debit<'_>,
    ) -> Result<PreparedIndex, AdmissionError> {
        load_index(
            &self.root,
            &self.registration,
            compiler,
            target,
            expected,
            budget,
        )
    }
}
