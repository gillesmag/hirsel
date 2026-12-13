use super::Hash;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path};

pub struct Submission<'a> {
    pub(super) tree: Hash,
    pub package: &'a str,
    files: BTreeMap<&'a str, &'a [u8]>,
    supplied: &'a [[u8; 32]],
}

impl<'a> Submission<'a> {
    pub fn parse(body: &'a [u8]) -> Result<Self, &'static str> {
        fn count(bytes: &mut &[u8]) -> Result<usize, &'static str> {
            let word = bytes.split_off(..8).ok_or("truncated publish count")?;
            u64::from_le_bytes(word.try_into().unwrap())
                .try_into()
                .map_err(|_| "publish field too long")
        }
        fn field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8], &'static str> {
            let n = count(bytes)?;
            bytes.split_off(..n).ok_or("truncated publish field")
        }
        fn text<'a>(bytes: &mut &'a [u8]) -> Result<&'a str, &'static str> {
            std::str::from_utf8(field(bytes)?).map_err(|_| "invalid publish text")
        }
        let mut bytes = body;
        let package = text(&mut bytes)?;
        for _ in 0..count(&mut bytes)? {
            text(&mut bytes)?;
        }
        let mut files = BTreeMap::new();
        for _ in 0..count(&mut bytes)? {
            let path = text(&mut bytes)?;
            if path == "vendor/packages" || path.starts_with("vendor/packages/") {
                return Err("inline vendor/packages is unsupported; stage package roots");
            }
            if path.is_empty()
                || path
                    .split('/')
                    .any(|p| p.is_empty() || p == "." || p == "..")
                || Path::new(path)
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
                || files.insert(path, field(&mut bytes)?).is_some()
            {
                return Err("invalid or duplicate publish path");
            }
        }
        if !bytes.is_empty()
            || !files.contains_key("hirsel.lock")
            || !files.contains_key("hirsel.hcfg")
        {
            return Err("incomplete or trailing publish body");
        }
        Ok(Self {
            tree: Sha256::digest(body).into(),
            package,
            files,
            supplied: &[],
        })
    }

    pub fn tree(&self) -> Hash {
        self.tree
    }
    pub fn file(&self, path: &str) -> Option<&'a [u8]> {
        self.files.get(path).copied()
    }
    pub fn lock(&self) -> &'a [u8] {
        self.files["hirsel.lock"]
    }

    pub fn with_supplied(mut self, supplied: &'a [[u8; 32]]) -> Self {
        self.supplied = supplied;
        self
    }

    pub fn supplies(&self, root: crate::package_content::Root) -> bool {
        self.supplied.contains(&root.0)
    }
}
