//! Verified offline reader for the signed `share/hirsel/docs/manifest.v1` sidecar.
//!
//! Verifies the Ed25519 signature, release tag, and physical compiler binary SHA-256
//! BEFORE reading or decompressing any `.zst` blob. Enforces `O_NOFOLLOW`, exact
//! compressed size, SHA-256 digest, and bounded zstd decompression (`hirsel_zstd`).

use super::{DOCS_CORPUS_SCHEMA, DocsIndex, DocsSectionData};
use hirsel_core_driver::installation::Installed;
use hirsel_distribution::{
    Code, Digest, Tag,
    statements::{DocsBlob, DocsManifest, ENVELOPE_LIMIT, Trust},
};
use sha2::{Digest as _, Sha256};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

/// Distinct offline failure categories for sidecar lookup and verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocsError {
    /// Sidecar manifest or installed prefix is absent.
    Missing(String),
    /// Sidecar is validly signed, but belongs to a different release tag or compiler binary.
    Mismatch(String),
    /// Sidecar signature, trust scope, hash, bounds, symlink policy, or zstd stream is invalid.
    Integrity(String),
    /// Requested document ID or section anchor does not exist in the verified sidecar.
    NotFound(String),
    /// Invalid CLI arguments or unsafe destination path.
    Invalid(String),
    /// Local filesystem I/O failure.
    Io(String),
}

impl DocsError {
    pub fn refusal_code(&self) -> hirsel_envelope::RefusalCode {
        use hirsel_envelope::RefusalCode as R;
        match self {
            Self::Missing(_) => R::MissingFile,
            Self::Mismatch(_) => R::ReleaseMismatch,
            Self::Integrity(_) => R::IntegrityFailure,
            Self::NotFound(_) | Self::Invalid(_) => R::InvalidInput,
            Self::Io(_) => R::Filesystem,
        }
    }

    pub fn exit_class(&self) -> hirsel_envelope::ExitClass {
        use hirsel_envelope::ExitClass as E;
        match self {
            Self::Missing(_) => E::Missing,
            Self::Mismatch(_) | Self::NotFound(_) => E::Negative,
            Self::Integrity(_) => E::Trust,
            Self::Invalid(_) => E::Invalid,
            Self::Io(_) => E::Blocked,
        }
    }
}

impl fmt::Display for DocsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(msg)
            | Self::Mismatch(msg)
            | Self::Integrity(msg)
            | Self::NotFound(msg)
            | Self::Invalid(msg)
            | Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for DocsError {}

/// An authenticated, version-matched offline docs sidecar directory.
pub struct VerifiedSidecar {
    pub docs_dir: PathBuf,
    pub manifest: DocsManifest,
    pub manifest_digest: Digest,
}

impl VerifiedSidecar {
    /// Discover the running compiler's `Installed.root` (resolving Homebrew and launcher
    /// symlinks through the kernel executable path) and verify `share/hirsel/docs/manifest.v1`
    /// under the compiled-in release trust anchor.
    pub fn open_current() -> Result<Self, DocsError> {
        let executable = hirsel_host_tools::compiler_executable()
            .map_err(|e| DocsError::Io(format!("locate running compiler: {e}")))?;
        let installed = Installed::discover(&executable)
            .map_err(|e| DocsError::Io(format!("discover installation root: {e}")))?
            .ok_or_else(|| {
                DocsError::Missing(format!(
                    "offline docs sidecar requires an installed Hirsel prefix (no installation found for {})",
                    executable.display()
                ))
            })?;
        let version = hirsel_core_driver::installation::version()
            .map_err(|e| DocsError::Io(format!("read compiler version: {e}")))?;
        let tag = Tag::try_from(format!("v{version}")).map_err(|e| {
            DocsError::Integrity(format!("invalid running compiler tag v{version}: {e}"))
        })?;
        let compiler_sha256 = sha256_file(&executable)?;
        let trust = hirsel_distribution::launcher::embedded_release_trust()
            .map_err(|e| DocsError::Integrity(format!("load release trust anchor: {e}")))?;
        Self::open_verified(&installed.docs_dir(), &tag, compiler_sha256, &trust)
    }

    /// Open and verify `docs_dir/manifest.v1` against caller-supplied trust and compiler identity.
    pub fn open_verified(
        docs_dir: &Path,
        expected_tag: &Tag,
        expected_compiler_sha256: Digest,
        trust: &Trust,
    ) -> Result<Self, DocsError> {
        let manifest_path = docs_dir.join("manifest.v1");
        let manifest_bytes =
            read_regular_nofollow(&manifest_path, ENVELOPE_LIMIT as u64, "manifest.v1")?;
        let (manifest, manifest_digest) = trust
            .verify_docs_manifest(&manifest_bytes, expected_tag, expected_compiler_sha256)
            .map_err(|failure| match failure.code {
                Code::ReleaseMismatch => DocsError::Mismatch(failure.detail),
                Code::IntegrityFailure => DocsError::Integrity(failure.detail),
                _ => DocsError::Io(failure.detail),
            })?;
        Ok(Self {
            docs_dir: docs_dir.to_owned(),
            manifest,
            manifest_digest,
        })
    }

    /// Verify exact compressed size and SHA-256 of `blob` BEFORE bounded zstd decompression.
    pub fn read_blob(&self, blob: &DocsBlob) -> Result<Vec<u8>, DocsError> {
        let path = self.contained_path(&blob.path)?;
        let compressed = read_regular_nofollow(&path, blob.compressed_bytes, &blob.path)?;
        if compressed.len() as u64 != blob.compressed_bytes {
            return Err(DocsError::Integrity(format!(
                "docs blob {} size {} differs from signed manifest ({})",
                blob.path,
                compressed.len(),
                blob.compressed_bytes
            )));
        }
        let actual = Digest::of(&compressed);
        if actual != blob.sha256 {
            return Err(DocsError::Integrity(format!(
                "docs blob {} SHA-256 {} differs from signed manifest ({})",
                blob.path, actual, blob.sha256
            )));
        }
        let limit = usize::try_from(blob.uncompressed_bytes).map_err(|_| {
            DocsError::Integrity(format!(
                "docs blob {} uncompressed limit overflow",
                blob.path
            ))
        })?;
        let decoded = hirsel_zstd::decode_bounded(&compressed, limit).map_err(|err| {
            DocsError::Integrity(format!(
                "docs blob {} zstd decode refused: {err}",
                blob.path
            ))
        })?;
        if decoded.len() as u64 != blob.uncompressed_bytes {
            return Err(DocsError::Integrity(format!(
                "docs blob {} decompressed size {} differs from signed manifest ({})",
                blob.path,
                decoded.len(),
                blob.uncompressed_bytes
            )));
        }
        Ok(decoded)
    }

    /// Verify, decompress, and decode `index.zst`.
    pub fn load_index(&self) -> Result<DocsIndex, DocsError> {
        let raw = self.read_blob(&self.manifest.index)?;
        let index: DocsIndex = serde_json::from_slice(&raw)
            .map_err(|e| DocsError::Integrity(format!("corrupt docs index JSON: {e}")))?;
        if index.schema != DOCS_CORPUS_SCHEMA {
            return Err(DocsError::Integrity(format!(
                "unsupported docs index schema {}",
                index.schema
            )));
        }
        Ok(index)
    }

    /// Verify, decompress, and decode one named section bundle (`guides`, `specs`, `rules`, `symbols`).
    pub fn load_section(&self, section_id: &str) -> Result<DocsSectionData, DocsError> {
        let section = self
            .manifest
            .sections
            .iter()
            .find(|s| s.id == section_id)
            .ok_or_else(|| DocsError::NotFound(format!("unknown docs section `{section_id}`")))?;
        let raw = self.read_blob(&section.blob)?;
        let data: DocsSectionData = serde_json::from_slice(&raw).map_err(|e| {
            DocsError::Integrity(format!("corrupt docs section `{section_id}` JSON: {e}"))
        })?;
        if data.schema != DOCS_CORPUS_SCHEMA || data.section != section_id {
            return Err(DocsError::Integrity(format!(
                "docs section `{section_id}` header disagrees with manifest"
            )));
        }
        Ok(data)
    }

    fn contained_path(&self, relative: &str) -> Result<PathBuf, DocsError> {
        let rel = Path::new(relative);
        if rel.is_absolute() || !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(DocsError::Integrity(format!(
                "docs blob path escapes sidecar root: {relative}"
            )));
        }
        // Reject symlinked intermediate directories under docs_dir (e.g. `sections`).
        let mut cursor = self.docs_dir.clone();
        let parts: Vec<_> = rel.components().collect();
        for part in &parts[..parts.len().saturating_sub(1)] {
            cursor.push(part);
            let meta = std::fs::symlink_metadata(&cursor).map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    DocsError::Integrity(format!(
                        "signed docs blob directory missing: {}",
                        cursor.display()
                    ))
                } else {
                    DocsError::Io(format!("stat {}: {e}", cursor.display()))
                }
            })?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(DocsError::Integrity(format!(
                    "docs sidecar directory is not a regular directory: {}",
                    cursor.display()
                )));
            }
        }
        Ok(self.docs_dir.join(rel))
    }
}

pub(crate) fn sha256_file(path: &Path) -> Result<Digest, DocsError> {
    let mut file = File::open(path)
        .map_err(|e| DocsError::Io(format!("open {} for digest: {e}", path.display())))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| DocsError::Io(format!("read {} for digest: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let bytes: [u8; 32] = hasher.finalize().into();
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex.parse()
        .map_err(|e| DocsError::Integrity(format!("format digest: {e}")))
}

fn read_regular_nofollow(path: &Path, limit: u64, label: &str) -> Result<Vec<u8>, DocsError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => {
                if label == "manifest.v1" {
                    DocsError::Missing(format!(
                        "offline docs sidecar is missing ({})",
                        path.display()
                    ))
                } else {
                    DocsError::Integrity(format!(
                        "signed docs blob {label} is missing ({})",
                        path.display()
                    ))
                }
            }
            _ if e.raw_os_error() == Some(libc::ELOOP) => DocsError::Integrity(format!(
                "refusing symlinked docs sidecar file {label} ({})",
                path.display()
            )),
            _ => DocsError::Io(format!("open {label} ({}): {e}", path.display())),
        })?;
    let meta = file
        .metadata()
        .map_err(|e| DocsError::Io(format!("stat {label}: {e}")))?;
    if !meta.is_file() {
        return Err(DocsError::Integrity(format!(
            "docs sidecar entry {label} is not a regular file"
        )));
    }
    if meta.len() > limit {
        return Err(DocsError::Integrity(format!(
            "docs sidecar entry {label} ({} bytes) exceeds signed limit ({limit} bytes)",
            meta.len()
        )));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| DocsError::Io(format!("read {label}: {e}")))?;
    if bytes.len() as u64 > limit {
        return Err(DocsError::Integrity(format!(
            "docs sidecar entry {label} exceeds signed limit ({limit} bytes)"
        )));
    }
    Ok(bytes)
}
