//! Install-time Core verification for canonical bodies with no app-bound constants.
use super::*;
use crate::code_admission::engine;
use crate::code_admission::{AdmissionError, ObjectKind};
use crate::code_store::CodeStore;
use hirsel_core_ir::{FuncId, Identity};
use hirsel_core_ir::{decode::Debit, normal, release_recipe::BodyRef};
use std::collections::BTreeMap;
use std::io::Read;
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

fn digest(compiler: ContentHash, target: &str, bytes: &[u8]) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.prepared-library.v4",
        [compiler.0.as_slice(), target.as_bytes(), bytes],
    )
}

fn path(root: &Path, digest: ContentHash) -> PathBuf {
    root.join("core-packages")
        .join("prepared")
        .join(digest.to_string())
}

fn object_store(root: &Path) -> CodeStore {
    CodeStore::new(root.join("core-packages/prepared/objects"))
}

/// One installed prepared library's verified index buffer. Lookup borrows
/// the same buffer charged to the admission attempt.
struct PreparedIndex {
    index: Vec<u8>,
    body_offset: usize,
    annex_offset: usize,
    pair_offset: usize,
    engine_offset: usize,
    projection_offset: usize,
    member_offset: usize,
}

impl PreparedIndex {
    fn projected(&self, group: ContentHash) -> Option<impl Iterator<Item = ContentHash> + '_> {
        let hashes = self.index[56..self.body_offset].as_chunks::<32>().0;
        let at = hashes.binary_search(&group.0).ok()?;
        let offsets = self.index[self.projection_offset..self.member_offset]
            .as_chunks::<8>()
            .0;
        let members = self.index[self.member_offset..].as_chunks::<4>().0;
        // The install record's digest authenticates the producer's offsets and ordinals.
        let start = u64::from_le_bytes(offsets[at]) as usize;
        let end = u64::from_le_bytes(offsets[at + 1]) as usize;
        Some(
            members[start..end]
                .iter()
                .map(|n| ContentHash(hashes[u32::from_le_bytes(*n) as usize])),
        )
    }

    fn engine_row(&self, body: ContentHash) -> Option<&[u8]> {
        let hashes = self.index[self.body_offset..self.annex_offset]
            .as_chunks::<32>()
            .0;
        let i = hashes.binary_search(&body.0).ok()?;
        let start = self.engine_offset + i * engine::ROW;
        Some(&self.index[start..start + engine::ROW])
    }

    fn covers_pair(&self, pair: &BodyRef) -> bool {
        let bodies = self.index[self.body_offset..self.annex_offset]
            .as_chunks::<32>()
            .0;
        bodies.binary_search(&pair.body.hash.0).is_ok_and(|i| {
            self.index[self.pair_offset..self.engine_offset]
                .as_chunks::<32>()
                .0[i]
                == pair.annex.hash.0
        })
    }

    fn covers(&self, body: &BodyRef) -> bool {
        self.contains(ObjectKind::Body, body.body.hash)
    }

    fn contains(&self, kind: ObjectKind, hash: ContentHash) -> bool {
        let rows = match kind {
            ObjectKind::Group => &self.index[56..self.body_offset],
            ObjectKind::Body => &self.index[self.body_offset..self.annex_offset],
            ObjectKind::Annex => &self.index[self.annex_offset..self.pair_offset],
            _ => return false,
        };
        rows.as_chunks::<32>().0.binary_search(&hash.0).is_ok()
    }
}

/// One or more installed prepared libraries resolved for an admission attempt.
/// All prepared packages in an installation share `objects: CodeStore`.
pub(crate) struct PreparedObjects {
    libraries: Vec<PreparedIndex>,
    pub(crate) objects: CodeStore,
}

impl PreparedObjects {
    pub(crate) fn library_count(&self) -> usize {
        self.libraries.len()
    }

    pub(crate) fn library_covers(&self, index: usize, body: &BodyRef) -> bool {
        self.libraries[index].covers(body)
    }

    pub(crate) fn projected(
        &self,
        group: ContentHash,
    ) -> Option<impl Iterator<Item = ContentHash> + '_> {
        self.libraries
            .iter()
            .find_map(|library| library.projected(group))
    }

    pub(crate) fn engine_row(&self, body: ContentHash) -> Option<&[u8]> {
        self.libraries
            .iter()
            .find_map(|library| library.engine_row(body))
    }

    pub(crate) fn covers_pair(&self, pair: &BodyRef) -> bool {
        self.libraries
            .iter()
            .any(|library| library.covers_pair(pair))
    }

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
        let selection = self
            .registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
            .find(|selection| selection.record == expected)
            .ok_or(AdmissionError::Binding("prepared library digest"))?;
        let mut file = std::fs::File::open(path(&self.root, expected))?;
        let raw_len = file.metadata()?.len();
        let len = usize::try_from(raw_len).map_err(|_| {
            AdmissionError::limit_with(
                crate::code_admission::Limit::DecodeBytes,
                crate::code_admission::LimitContext {
                    hash: Some(expected),
                    used: Some(raw_len),
                    limit: Some(budget.limit_bytes() as u64),
                    ..Default::default()
                },
            )
        })?;
        if len < 64 || !len.is_multiple_of(4) {
            return Err(AdmissionError::Binding("prepared library length"));
        }
        let mut bytes = Vec::new();
        budget.reserve(&mut bytes, len)?;
        bytes.resize(len, 0);
        file.read_exact(&mut bytes)?;
        if file.read(&mut [0])? != 0
            || bytes[..32] != selection.image.0
            || digest(compiler.0, target, &bytes) != expected
        {
            return Err(AdmissionError::Binding("prepared library digest"));
        }
        let invalid = || AdmissionError::Binding("prepared library length");
        let groups = usize::try_from(u64::from_le_bytes(bytes[32..40].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let bodies = usize::try_from(u64::from_le_bytes(bytes[40..48].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let annexes = usize::try_from(u64::from_le_bytes(bytes[48..56].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let end = |start: usize, count: usize, width: usize| {
            count
                .checked_mul(width)
                .and_then(|bytes| start.checked_add(bytes))
                .filter(|&end| end <= len)
                .ok_or_else(invalid)
        };
        let body_offset = end(56, groups, 32)?;
        let annex_offset = end(body_offset, bodies, 32)?;
        let pair_offset = end(annex_offset, annexes, 32)?;
        let engine_offset = end(pair_offset, bodies, 32)?;
        let projection_offset = end(engine_offset, bodies, engine::ROW)?;
        let member_offset = end(
            projection_offset,
            groups.checked_add(1).ok_or_else(invalid)?,
            8,
        )?;
        budget.check()?;
        Ok(PreparedIndex {
            index: bytes,
            body_offset,
            annex_offset,
            pair_offset,
            engine_offset,
            projection_offset,
            member_offset,
        })
    }
}
