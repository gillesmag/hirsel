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

pub(crate) struct PreparedLibrary {
    compiler: ContentHash,
    image: ContentHash,
    target: String,
    bodies: BTreeMap<ContentHash, (Arc<[u8]>, [u8; engine::ROW])>,
    contracts: BTreeMap<Identity, contracts::Contract>,
}

impl PreparedLibrary {
    pub(crate) fn new(compiler: ContentHash, image: ContentHash, target: &str) -> Self {
        Self {
            compiler,
            image,
            target: target.to_owned(),
            bodies: BTreeMap::new(),
            contracts: BTreeMap::new(),
        }
    }

    pub(crate) fn verify_body(&mut self, code: &Arc<[u8]>) -> Result<(), AdmissionError> {
        let budget = Debit::unlimited();
        let mut decoded = normal::decode(code, &budget)?;
        if decoded.constant_slots.is_empty() {
            hirsel_core_ir::wf::metering_with_budget(&decoded.module, &budget)?;
            let hash = ObjectKind::Body.hash(code);
            let identity = decoded.identity(FuncId(0), &budget)?;
            self.contracts.insert(
                identity,
                contracts::Contract::read(&mut decoded, hash, &budget)?,
            );
            let mut requirements = [0; engine::ROW];
            engine::visit(&decoded.module, |r| {
                r.insert(&mut requirements);
                Ok(())
            })?;
            self.bodies.insert(hash, (Arc::clone(code), requirements));
        }
        Ok(())
    }

    pub(super) fn publish(&self, root: &Path) -> io::Result<ContentHash> {
        let mut bytes = self.image.0.to_vec();
        let store = object_store(root);
        let groups = contracts::groups(&self.contracts)?;
        bytes.extend_from_slice(&(groups.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&(self.bodies.len() as u64).to_le_bytes());
        for (hash, group) in groups
            .iter()
            .map(|(hash, bytes)| (hash, bytes))
            .collect::<BTreeMap<_, _>>()
        {
            install_file(group, &store.path(ObjectKind::Group, *hash), 0o444)?;
            bytes.extend_from_slice(&hash.0);
        }
        for (&body, (code, _)) in &self.bodies {
            install_file(code, &store.path(ObjectKind::Body, body), 0o444)?;
            bytes.extend_from_slice(&body.0);
        }
        for (_, requirements) in self.bodies.values() {
            bytes.extend_from_slice(requirements);
        }
        projections::write(&groups, &mut bytes)?;
        let digest = digest(self.compiler, &self.target, &bytes);
        install_file(&bytes, &path(root, digest), 0o444)?;
        Ok(digest)
    }
}

fn digest(compiler: ContentHash, target: &str, bytes: &[u8]) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.prepared-library.v3",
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

/// The installed image identity and the sorted group and body tables. Lookup borrows
/// the same buffer charged to the admission attempt.
pub(crate) struct PreparedObjects {
    index: Vec<u8>,
    body_offset: usize,
    engine_offset: usize,
    projection_offset: usize,
    member_offset: usize,
    pub(crate) objects: CodeStore,
}

impl PreparedObjects {
    pub(crate) fn projected(
        &self,
        group: ContentHash,
    ) -> Option<impl Iterator<Item = ContentHash> + '_> {
        let hashes = self.index[48..self.body_offset].as_chunks::<32>().0;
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

    pub(crate) fn engine_row(&self, body: ContentHash) -> Option<&[u8]> {
        let hashes = self.index[self.body_offset..self.engine_offset]
            .as_chunks::<32>()
            .0;
        let i = hashes.binary_search(&body.0).ok()?;
        let start = self.engine_offset + i * engine::ROW;
        Some(&self.index[start..start + engine::ROW])
    }

    pub(crate) fn covers(&self, body: &BodyRef) -> bool {
        self.contains(ObjectKind::Body, body.body.hash)
    }

    pub(crate) fn contains(&self, kind: ObjectKind, hash: ContentHash) -> bool {
        let rows = match kind {
            ObjectKind::Group => &self.index[48..self.body_offset],
            ObjectKind::Body => &self.index[self.body_offset..self.engine_offset],
            _ => return false,
        };
        rows.as_chunks::<32>().0.binary_search(&hash.0).is_ok()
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

    pub(crate) fn prepared_objects(
        &self,
        target: &str,
        expected: ContentHash,
        budget: &Debit<'_>,
    ) -> Result<PreparedObjects, AdmissionError> {
        let selection = self
            .registration
            .prepared
            .get(target)
            .into_iter()
            .flatten()
            .find(|selection| selection.record == expected)
            .ok_or(AdmissionError::Binding("prepared library digest"))?;
        let mut file = std::fs::File::open(path(&self.root, expected))?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| AdmissionError::Limit(crate::code_admission::Limit::DecodeBytes))?;
        if len < 56 || !len.is_multiple_of(4) {
            return Err(AdmissionError::Binding("prepared library length"));
        }
        let mut bytes = Vec::new();
        budget.reserve(&mut bytes, len)?;
        bytes.resize(len, 0);
        file.read_exact(&mut bytes)?;
        if file.read(&mut [0])? != 0
            || bytes[..32] != selection.image.0
            || digest(hirsel_compiler_id::IDENTITY.0, target, &bytes) != expected
        {
            return Err(AdmissionError::Binding("prepared library digest"));
        }
        let invalid = || AdmissionError::Binding("prepared library length");
        let groups = usize::try_from(u64::from_le_bytes(bytes[32..40].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let bodies = usize::try_from(u64::from_le_bytes(bytes[40..48].try_into().unwrap()))
            .map_err(|_| invalid())?;
        let end = |start: usize, count: usize, width: usize| {
            count
                .checked_mul(width)
                .and_then(|bytes| start.checked_add(bytes))
                .filter(|&end| end <= len)
                .ok_or_else(invalid)
        };
        let body_offset = end(48, groups, 32)?;
        let engine_offset = end(body_offset, bodies, 32)?;
        let projection_offset = end(engine_offset, bodies, engine::ROW)?;
        let member_offset = end(
            projection_offset,
            groups.checked_add(1).ok_or_else(invalid)?,
            8,
        )?;
        budget.check()?;
        Ok(PreparedObjects {
            index: bytes,
            body_offset,
            engine_offset,
            projection_offset,
            member_offset,
            objects: object_store(&self.root),
        })
    }
}
