//! The toolchain's vendored store, `core/vendor`: the canonical content `C` of each
//! published package a toolchain or helper package pins, and of everything those bind,
//! each in `<2 hex>/<62 hex>` named by its library root (packages section 1). The build
//! script reads it through [`read`], so a copy that fails its name never enters a
//! toolchain.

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

/// Every entry of the store at `directory`, each checked against its name. Anything else
/// in it is refused, and so is an entry whose content does not hash to its name.
pub fn read(directory: &Path) -> Result<BTreeMap<[u8; 32], Vec<u8>>, String> {
    let mut entries = BTreeMap::new();
    let listing = match fs::read_dir(directory) {
        Ok(listing) => listing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(entries),
        Err(error) => return Err(format!("{}: {error}", directory.display())),
    };
    let io = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    for shard in listing {
        let shard = shard.map_err(|error| io(directory, error))?;
        let path = shard.path();
        let prefix = shard.file_name().into_string().unwrap_or_default();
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
            let text = format!("{prefix}{rest}");
            let mut named = [0u8; 32];
            for (i, byte) in named.iter_mut().enumerate() {
                *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).expect("hex digits");
            }
            let content = fs::read(&path).map_err(|error| io(&path, error))?;
            if root(&content) != named {
                return Err(format!(
                    "{}: the vendored copy of {} does not hash to its pin; refresh it with core/tools/toolchain_pins.py",
                    path.display(),
                    spelling(&named)
                ));
            }
            entries.insert(named, content);
        }
    }
    Ok(entries)
}
