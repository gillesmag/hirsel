//! Install-time Core verification for canonical bodies with no app-bound constants.
use super::*;
use crate::code_admission::{AdmissionError, ObjectKind};
use crate::code_store::CodeStore;
use hirsel_core_ir::{decode::Debit, normal, release_recipe::BodyRef};
use std::collections::BTreeMap;
use std::io::Read;
use std::sync::Arc;

pub(crate) struct PreparedLibrary {
    compiler: ContentHash,
    image: ContentHash,
    target: String,
    bodies: BTreeMap<ContentHash, Arc<[u8]>>,
}

impl PreparedLibrary {
    pub(crate) fn new(compiler: ContentHash, image: ContentHash, target: &str) -> Self {
        Self {
            compiler,
            image,
            target: target.to_owned(),
            bodies: BTreeMap::new(),
        }
    }

    pub(crate) fn verify_body(&mut self, code: &Arc<[u8]>) -> Result<(), AdmissionError> {
        let budget = Debit::unlimited();
        let decoded = normal::decode(code, &budget)?;
        if decoded.constant_slots.is_empty() {
            hirsel_core_ir::wf::metering_with_budget(&decoded.module, &budget)?;
            self.bodies
                .insert(ObjectKind::Body.hash(code), Arc::clone(code));
        }
        Ok(())
    }

    pub(super) fn publish(&self, root: &Path) -> io::Result<ContentHash> {
        let mut bytes = self.image.0.to_vec();
        let store = body_store(root);
        for (&body, code) in &self.bodies {
            // Repairs a damaged install before publishing its selection.
            install_file(code, &store.path(ObjectKind::Body, body), 0o444)?;
            bytes.extend_from_slice(&body.0);
        }
        let digest = digest(self.compiler, &self.target, &bytes);
        install_file(&bytes, &path(root, digest), 0o444)?;
        Ok(digest)
    }
}

fn digest(compiler: ContentHash, target: &str, bytes: &[u8]) -> ContentHash {
    ContentHash::of_parts(
        "hirsel.prepared-library.v1",
        [compiler.0.as_slice(), target.as_bytes(), bytes],
    )
}

fn path(root: &Path, digest: ContentHash) -> PathBuf {
    root.join("core-packages")
        .join("prepared")
        .join(digest.to_string())
}

fn body_store(root: &Path) -> CodeStore {
    CodeStore::new(root.join("core-packages/prepared/objects"))
}

/// The installed image identity followed by sorted body hashes. Lookup borrows
/// the same buffer charged to the admission attempt.
pub(crate) struct PreparedBodies {
    index: Vec<u8>,
    pub(crate) objects: CodeStore,
}

impl PreparedBodies {
    pub(crate) fn covers(&self, body: &BodyRef) -> bool {
        self.contains(body.body.hash)
    }

    pub(crate) fn contains(&self, hash: ContentHash) -> bool {
        self.index[32..]
            .as_chunks::<32>()
            .0
            .binary_search(&hash.0)
            .is_ok()
    }
}

impl Installed {
    pub(crate) fn prepared_digest(&self, target: &str, image: ContentHash) -> Option<ContentHash> {
        self.registration
            .prepared
            .get(target)
            .filter(|s| s.image == image)
            .map(|selection| selection.record)
    }

    pub(crate) fn prepared_bodies(
        &self,
        target: &str,
        expected: ContentHash,
        budget: &Debit<'_>,
    ) -> Result<PreparedBodies, AdmissionError> {
        let selection = self
            .registration
            .prepared
            .get(target)
            .filter(|selection| selection.record == expected)
            .ok_or(AdmissionError::Binding("prepared library digest"))?;
        let mut file = std::fs::File::open(path(&self.root, expected))?;
        let len = usize::try_from(file.metadata()?.len())
            .map_err(|_| AdmissionError::Limit(crate::code_admission::Limit::DecodeBytes))?;
        if len < 32 || !len.is_multiple_of(32) {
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
        budget.check()?;
        Ok(PreparedBodies {
            index: bytes,
            objects: body_store(&self.root),
        })
    }
}
