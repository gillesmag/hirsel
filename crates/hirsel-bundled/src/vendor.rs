//! The toolchain's vendored store, `core/vendor`: the canonical content `C` of each
//! published package a toolchain or helper package pins, and of everything those bind,
//! each in `<2 hex>/<62 hex>` named by its library root (packages section 1), with the
//! commit record `git/<64 hex>` of each git source an in-tree binding declares (packages
//! section 7). The build script reads it through [`read`], so a copy that fails its name
//! never enters a toolchain.

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// The library root of canonical content `C`: `H("hirsel.library-root.v1", C)`.
pub fn root(content: &[u8]) -> [u8; 32] {
    const DOMAIN: &[u8] = b"hirsel.library-root.v1";
    let mut hash = Sha256::new();
    hash.update((DOMAIN.len() as u64).to_le_bytes());
    hash.update(DOMAIN);
    hash.update((content.len() as u64).to_le_bytes());
    hash.update(content);
    hash.finalize().into()
}

pub fn spelling(root: &[u8; 32]) -> String {
    let hex: String = root.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

fn hex_name(name: &str, length: usize) -> bool {
    name.len() == length
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn unhex(text: &str) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).expect("hex digits");
    }
    bytes
}

/// A vendored store: library entries by root, and commit records, each the root a git
/// source's verified fetch packed to, by the digest of the source's spelling.
#[derive(Debug, Default)]
pub struct Vendored {
    pub entries: BTreeMap<[u8; 32], Vec<u8>>,
    pub records: BTreeMap<[u8; 32], [u8; 32]>,
}

/// Every entry and commit record of the store at `directory`, each entry checked against its
/// name. Anything else in it is refused, and so are an entry whose content does not hash to
/// its name and a record naming a root the store does not hold.
pub fn read(directory: &Path) -> Result<Vendored, String> {
    let mut vendored = Vendored::default();
    let listing = match fs::read_dir(directory) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(vendored),
        Err(error) => return Err(format!("{}: {error}", directory.display())),
    };
    let io = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    let mut records = None;
    for shard in listing {
        let shard = shard.map_err(|error| io(directory, error))?;
        let path = shard.path();
        let prefix = shard.file_name().into_string().unwrap_or_default();
        if prefix == "git" && path.is_dir() {
            records = Some(path);
            continue;
        }
        if !hex_name(&prefix, 2) || !path.is_dir() {
            return Err(format!("{}: not a store shard", path.display()));
        }
        for entry in fs::read_dir(&path).map_err(|error| io(&path, error))? {
            let entry = entry.map_err(|error| io(&path, error))?;
            let path = entry.path();
            let rest = entry.file_name().into_string().unwrap_or_default();
            if !hex_name(&rest, 62) || !path.is_file() {
                return Err(format!("{}: not a store entry", path.display()));
            }
            let named = unhex(&format!("{prefix}{rest}"));
            let content = fs::read(&path).map_err(|error| io(&path, error))?;
            if root(&content) != named {
                return Err(format!(
                    "{}: the vendored copy of {} does not hash to its pin; refresh it with core/tools/toolchain_pins.py",
                    path.display(),
                    spelling(&named)
                ));
            }
            vendored.entries.insert(named, content);
        }
    }
    let Some(path) = records else {
        return Ok(vendored);
    };
    for record in fs::read_dir(&path).map_err(|error| io(&path, error))? {
        let record = record.map_err(|error| io(&path, error))?;
        let path = record.path();
        let name = record.file_name().into_string().unwrap_or_default();
        if !hex_name(&name, 64) || !path.is_file() {
            return Err(format!("{}: not a commit record", path.display()));
        }
        let root: [u8; 32] = fs::read(&path)
            .map_err(|error| io(&path, error))?
            .try_into()
            .map_err(|_| format!("{}: a commit record holds one root", path.display()))?;
        if !vendored.entries.contains_key(&root) {
            return Err(format!(
                "{}: records {}, which the vendored store does not hold; refresh it with core/tools/toolchain_pins.py",
                path.display(),
                spelling(&root)
            ));
        }
        vendored.records.insert(unhex(&name), root);
    }
    Ok(vendored)
}
