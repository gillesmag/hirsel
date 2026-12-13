use super::{Class, Envelope, Role, Trust, commit, objects, parse, require, seal, valid_tag};
use crate::{Code, Digest, Failure, Result, Tag};
use ring::signature::Ed25519KeyPair;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const DOCS_MANIFEST_DOMAIN: &[u8] = b"hirsel.docs.manifest.v1\0";
pub const DOCS_MAX_SECTIONS: usize = 32;
pub const DOCS_MAX_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
pub const DOCS_MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocsBlob {
    pub path: String,
    pub sha256: Digest,
    pub compressed_bytes: u64,
    pub uncompressed_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocsSection {
    pub id: String,
    pub title: String,
    pub blob: DocsBlob,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocsManifest {
    pub schema: u8,
    pub tag: Tag,
    pub commit: String,
    pub compiler_sha256: Digest,
    pub index: DocsBlob,
    #[serde(deserialize_with = "objects")]
    pub sections: Vec<DocsSection>,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

fn valid_section_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn valid_blob_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 128
        && !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains('\\')
        && path.ends_with(".zst")
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
                })
        })
}

impl DocsBlob {
    fn validate(&self, max_entry_bytes: u64) -> Result<()> {
        require(valid_blob_path(&self.path), "invalid docs blob path")?;
        require(
            self.compressed_bytes > 0
                && self.uncompressed_bytes > 0
                && self.compressed_bytes <= max_entry_bytes
                && self.uncompressed_bytes <= max_entry_bytes,
            "docs blob size outside manifest bounds",
        )
    }
}

impl DocsManifest {
    pub fn validate(&self) -> Result<()> {
        require(self.schema == 1, "unsupported docs manifest schema")?;
        require(valid_tag(&self.tag), "invalid docs manifest tag")?;
        require(commit(&self.commit), "invalid docs manifest commit")?;
        require(
            self.max_entry_bytes > 0 && self.max_entry_bytes <= DOCS_MAX_ENTRY_BYTES,
            "docs manifest max_entry_bytes outside hard limit",
        )?;
        require(
            self.max_total_bytes >= self.max_entry_bytes
                && self.max_total_bytes <= DOCS_MAX_TOTAL_BYTES,
            "docs manifest max_total_bytes outside hard limit",
        )?;
        require(
            !self.sections.is_empty() && self.sections.len() <= DOCS_MAX_SECTIONS,
            "docs manifest section count outside bounds",
        )?;
        require(
            self.index.path == "index.zst",
            "docs manifest index must be at index.zst",
        )?;
        self.index.validate(self.max_entry_bytes)?;
        let mut total = self.index.uncompressed_bytes;
        let mut seen_ids = BTreeSet::new();
        let mut seen_paths = BTreeSet::from([self.index.path.as_str()]);
        for section in &self.sections {
            require(
                valid_section_id(&section.id) && seen_ids.insert(section.id.as_str()),
                "invalid or duplicate docs section id",
            )?;
            require(
                !section.title.trim().is_empty() && section.title.len() <= 128,
                "invalid docs section title",
            )?;
            require(
                section.blob.path == format!("sections/{}.zst", section.id)
                    && seen_paths.insert(section.blob.path.as_str()),
                "invalid or duplicate docs section blob path",
            )?;
            section.blob.validate(self.max_entry_bytes)?;
            total = total
                .checked_add(section.blob.uncompressed_bytes)
                .ok_or_else(|| Failure::integrity("docs manifest total size overflow"))?;
        }
        require(
            total <= self.max_total_bytes,
            "docs manifest total uncompressed bytes exceed max_total_bytes",
        )?;
        Ok(())
    }
}

impl Trust {
    pub fn docs_manifest(&self, bytes: &[u8]) -> Result<(DocsManifest, Digest)> {
        let envelope = Envelope::read(bytes)?;
        let signer = self
            .grants
            .iter()
            .find(|grant| {
                grant.role == Role::Record && envelope.key_id == Digest::of(&grant.public)
            })
            .ok_or_else(|| Failure::integrity("unauthorized signer for docs manifest"))?;
        let public = signer.public;
        let raw = envelope.open(DOCS_MANIFEST_DOMAIN, &public)?;
        let digest = Digest::of(&raw);
        let manifest: DocsManifest = parse(&raw)?;
        manifest.validate()?;
        let canonical = manifest.tag.canonical();
        let class = Class::of_tag(&manifest.tag).name();
        let authorized = self.grants.iter().any(|grant| {
            grant.role == Role::Record
                && grant.public == public
                && (grant.scope == "*" || grant.scope == canonical || grant.scope == class)
        });
        require(authorized, "signer scope does not cover docs manifest tag")?;
        Ok((manifest, digest))
    }

    pub fn verify_docs_manifest(
        &self,
        bytes: &[u8],
        expected_tag: &Tag,
        expected_compiler_sha256: Digest,
    ) -> Result<(DocsManifest, Digest)> {
        let (manifest, digest) = self.docs_manifest(bytes)?;
        if manifest.tag != *expected_tag {
            return Err(Failure::new(
                Code::ReleaseMismatch,
                format!(
                    "docs sidecar is for {}, but this compiler is {}",
                    manifest.tag.canonical(),
                    expected_tag.canonical()
                ),
            ));
        }
        if manifest.compiler_sha256 != expected_compiler_sha256 {
            return Err(Failure::new(
                Code::ReleaseMismatch,
                format!(
                    "docs sidecar compiler digest {} does not match running compiler {}",
                    manifest.compiler_sha256, expected_compiler_sha256
                ),
            ));
        }
        Ok((manifest, digest))
    }
}

pub fn sign_docs_manifest(trust: &Trust, key: &Ed25519KeyPair, bytes: &[u8]) -> Result<Vec<u8>> {
    let manifest: DocsManifest = parse(bytes)?;
    manifest.validate()?;
    let envelope = seal(DOCS_MANIFEST_DOMAIN, key, bytes)?;
    trust.verify_docs_manifest(&envelope, &manifest.tag, manifest.compiler_sha256)?;
    Ok(envelope)
}

#[cfg(test)]
#[path = "docs_tests.rs"]
mod tests;
