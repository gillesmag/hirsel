//! Install-time Core verification for canonical bodies with no app-bound constants.
use super::*;
use crate::code_admission::{AdmissionError, ObjectKind};
use hirsel_core_ir::{decode::Debit, normal, release_recipe::BodyRef};
use std::collections::BTreeSet;

#[derive(Serialize, Deserialize)]
pub(crate) struct PreparedLibrary {
    compiler: ContentHash,
    image: ContentHash,
    target: String,
    bodies: BTreeSet<ContentHash>,
}

impl PreparedLibrary {
    pub(crate) fn new(compiler: ContentHash, image: ContentHash, target: &str) -> Self {
        Self {
            compiler,
            image,
            target: target.to_owned(),
            bodies: BTreeSet::new(),
        }
    }

    pub(crate) fn verify_body(&mut self, code: &[u8]) -> Result<(), AdmissionError> {
        let budget = Debit::unlimited();
        let decoded = normal::decode(code, &budget)?;
        if decoded.constant_slots.is_empty() {
            hirsel_core_ir::wf::metering_with_budget(&decoded.module, &budget)?;
            self.bodies.insert(ObjectKind::Body.hash(code));
        }
        Ok(())
    }

    pub(crate) fn covers(&self, body: &BodyRef) -> bool {
        self.bodies.contains(&body.body.hash)
    }

    fn digest(bytes: &[u8]) -> ContentHash {
        ContentHash::of_parts("hirsel.prepared-library.v1", [bytes])
    }

    fn path(root: &Path, digest: ContentHash) -> PathBuf {
        root.join("core-packages")
            .join("prepared")
            .join(digest.to_string())
    }

    pub(super) fn publish(&self, root: &Path) -> io::Result<ContentHash> {
        let bytes = crate::encode(self)?;
        let digest = Self::digest(&bytes);
        let path = Self::path(root, digest);
        std::fs::create_dir_all(path.parent().expect("prepared library directory"))?;
        install_file(&bytes, &path, 0o444)?;
        Ok(digest)
    }
}

impl Installed {
    pub(crate) fn prepared_library(
        &self,
        target: &str,
    ) -> io::Result<Option<(ContentHash, PreparedLibrary)>> {
        let Some(&digest) = self.registration.prepared.get(target) else {
            return Ok(None);
        };
        let bytes = std::fs::read(PreparedLibrary::path(&self.root, digest))?;
        if PreparedLibrary::digest(&bytes) != digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared library digest",
            ));
        }
        let library: PreparedLibrary = crate::decode(&bytes)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "prepared library record"))?;
        if library.compiler != hirsel_compiler_id::IDENTITY.0 || library.target != target {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "prepared library compiler or target",
            ));
        }
        Ok(Some((digest, library)))
    }
}
