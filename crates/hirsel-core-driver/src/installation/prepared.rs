//! Install-time Core verification for canonical bodies with no app-bound constants.
use super::*;
use crate::code_admission::engine;
use crate::code_admission::{AdmissionError, ObjectKind};
use crate::code_store::CodeStore;
use hirsel_code_admission::prepared::{PreparedIndex, digest, load_index, path};
use hirsel_core_ir::{FuncId, Identity};
use hirsel_core_ir::{decode::Debit, normal};
use std::collections::BTreeMap;
use std::sync::Arc;
mod contracts;
mod projections;

struct PreparedBody {
    code: Option<Arc<[u8]>>,
    code_len: u64,
    annex: ContentHash,
    annex_len: u64,
    abi: Vec<u8>,
}

pub(crate) struct PreparedLibrary {
    compiler: ContentHash,
    image: ContentHash,
    target: String,
    store: Option<CodeStore>,
    bodies: BTreeMap<ContentHash, PreparedBody>,
    annexes: BTreeMap<ContentHash, Option<Vec<u8>>>,
    contracts: BTreeMap<Identity, contracts::Contract>,
}

impl PreparedLibrary {
    pub(crate) fn new(compiler: ContentHash, image: ContentHash, target: &str) -> Self {
        Self {
            compiler,
            image,
            target: target.to_owned(),
            store: None,
            bodies: BTreeMap::new(),
            annexes: BTreeMap::new(),
            contracts: BTreeMap::new(),
        }
    }

    /// Stream verified body and annex objects directly into `root`'s prepared
    /// object store during verification so large library walks do not retain
    /// every verified blob in memory until [`Self::publish`].
    pub(crate) fn with_store(
        compiler: ContentHash,
        image: ContentHash,
        target: &str,
        root: &Path,
    ) -> Self {
        Self {
            store: Some(object_store(root)),
            ..Self::new(compiler, image, target)
        }
    }

    pub(crate) fn verify_unit(
        &mut self,
        code: &Arc<[u8]>,
        annex: Vec<u8>,
    ) -> Result<(), AdmissionError> {
        let limits = crate::code_admission::limits::local_budget();
        let budget = limits.debit();
        let mut decoded = normal::decode(code, &budget)?;
        if decoded.constant_slots.is_empty() {
            let hash = ObjectKind::Body.hash(code);
            let identity = decoded.identity(FuncId(0), &budget)?;
            let contract = contracts::Contract::read(&mut decoded, hash, &budget)?;
            let verified_annex = normal::Annex::decode(&annex, &decoded.module, &budget)?;
            hirsel_core_ir::wf::metering_with_budget(&decoded.module, &budget.scratch())?;
            let mut requirements = Vec::new();
            let mut seen = [false; engine::ROW * 8];
            engine::visit(&decoded.module, |requirement| {
                let code = requirement.code();
                if !std::mem::replace(&mut seen[usize::from(code)], true) {
                    requirements.push(code);
                }
                Ok(())
            })?;
            let mut abi = vec![u8::from(verified_annex.1.is_some())];
            abi.extend_from_slice(&(limits.used_members() as u64).to_le_bytes());
            abi.extend_from_slice(&(limits.used_slots() as u64).to_le_bytes());
            abi.extend_from_slice(&(requirements.len() as u16).to_le_bytes());
            for code in requirements {
                abi.extend_from_slice(&code.to_le_bytes());
            }
            abi.extend_from_slice(
                &normal::MemberAbi {
                    identity: identity.clone(),
                    signature: contract.signature,
                    slots: contract.slots.clone(),
                    pack_export: decoded.module.functions[0].pack_export,
                    has_pack_exports: decoded
                        .module
                        .functions
                        .iter()
                        .any(|f| f.pack_export && f.body.is_some()),
                    function_count: decoded.module.functions.len(),
                    has_error_desc: verified_annex.2.is_some(),
                    export_decl: verified_annex.3,
                }
                .encode(),
            );
            let annex_hash = ObjectKind::Annex.hash(&annex);
            let annex_len = annex.len() as u64;
            let code_len = code.len() as u64;
            self.contracts.insert(identity, contract);
            if let Some(store) = &self.store {
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    self.annexes.entry(annex_hash)
                {
                    install_file(&annex, &store.path(ObjectKind::Annex, annex_hash), 0o444)
                        .map_err(AdmissionError::Io)?;
                    entry.insert(None);
                }
                if !self.bodies.contains_key(&hash) {
                    install_file(code, &store.path(ObjectKind::Body, hash), 0o444)
                        .map_err(AdmissionError::Io)?;
                }
                self.bodies.insert(
                    hash,
                    PreparedBody {
                        code: None,
                        code_len,
                        annex: annex_hash,
                        annex_len,
                        abi,
                    },
                );
            } else {
                self.annexes.entry(annex_hash).or_insert(Some(annex));
                self.bodies.insert(
                    hash,
                    PreparedBody {
                        code: Some(code.clone()),
                        code_len,
                        annex: annex_hash,
                        annex_len,
                        abi,
                    },
                );
            }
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
            if let Some(code) = &unit.code {
                install_file(code, &store.path(ObjectKind::Body, body), 0o444)?;
            }
            bytes.extend_from_slice(&body.0);
        }
        for (&hash, annex) in &self.annexes {
            if let Some(annex) = annex {
                install_file(annex, &store.path(ObjectKind::Annex, hash), 0o444)?;
            }
            bytes.extend_from_slice(&hash.0);
        }
        for unit in self.bodies.values() {
            bytes.extend_from_slice(&unit.annex.0);
        }
        let mut offset = 0u64;
        for unit in self.bodies.values() {
            bytes.extend_from_slice(&offset.to_le_bytes());
            offset += 16 + unit.abi.len() as u64;
        }
        bytes.extend_from_slice(&offset.to_le_bytes());
        projections::write(&groups, &mut bytes)?;
        for unit in self.bodies.values() {
            bytes.extend_from_slice(&unit.code_len.to_le_bytes());
            bytes.extend_from_slice(&unit.annex_len.to_le_bytes());
            bytes.extend_from_slice(&unit.abi);
        }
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
            .map(|metadata| PreparedKey {
                root: self.root.clone(),
                compiler: compiler.0,
                target: target.to_owned(),
                record: expected,
                image,
                file: crate::store::hpack::verified::FileId::of(&metadata),
            });
        PREPARED_COVERAGE.get_or(key, || {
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

/// Prepared library indexes kept: an installation registers one per image
/// a target ships.
const PREPARED_COVERAGE_CAP: usize = 8;

/// What names one installed prepared library index as a publication reads it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct PreparedKey {
    pub(crate) root: PathBuf,
    pub(crate) compiler: ContentHash,
    pub(crate) target: String,
    pub(crate) record: ContentHash,
    pub(crate) image: Option<ContentHash>,
    pub(crate) file: crate::store::hpack::verified::FileId,
}

/// The installed prepared libraries a publication's coverage reads, checked
/// once per version of each index file.
pub(crate) static PREPARED_COVERAGE: crate::working_sets::Memo<
    PreparedKey,
    Arc<crate::installation::prepared::PreparedObjects>,
> = crate::working_sets::Memo::for_dev()
    .capped(PREPARED_COVERAGE_CAP)
    .shed(crate::working_sets::Shed::HEAVY_BUILD);
