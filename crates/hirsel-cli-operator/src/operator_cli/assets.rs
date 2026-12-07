//! Local capture and on-demand streaming for `deploy.assets: [Asset { from, to }]` (`B10`).
//!
//! Unlike `--source`, asset capture preserves dot-prefixed directories and files (such as
//! `.svelte-kit/` and `.well-known/`), is completely decoupled from `host.operator.source_bytes`,
//! and streams blobs directly from disk in bounded chunks without buffering the entire tree in RAM.
use super::CHUNK;
use super::finite::Failure;
use crate::launcher::assets::{MAX_ASSET_BYTES, MAX_ASSET_FILES, plain_rel_path};
use crate::operator::{AssetFile, AssetManifest};
use hirsel_config_schema::pkg_v1;
use hirsel_core_ids::hex;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

pub(crate) struct AssetBundle {
    pub manifest: AssetManifest,
    blobs: HashMap<[u8; 32], (PathBuf, u64)>,
}

impl AssetBundle {
    /// Capture every declared `Asset { from, to }` directory relative to `base_dir`.
    pub fn capture(base_dir: &Path, declared: &[pkg_v1::Asset]) -> Result<Self, Failure> {
        let mut roots = Vec::with_capacity(declared.len());
        let mut files = Vec::new();
        let mut blobs: HashMap<[u8; 32], (PathBuf, u64)> = HashMap::new();
        let mut total_bytes: u64 = 0;

        for entry in declared {
            if !plain_rel_path(&entry.to) {
                return Err(Failure::input(
                    "assets",
                    format!("asset target `{}` is not a plain relative path", entry.to),
                ));
            }
            let src = if Path::new(&entry.from).is_absolute() {
                PathBuf::from(&entry.from)
            } else {
                base_dir.join(&entry.from)
            };
            let meta = fs::symlink_metadata(&src).map_err(|e| {
                Failure::input(
                    "assets",
                    format!("asset source `{}` ({}): {e}", entry.from, src.display()),
                )
            })?;
            if meta.file_type().is_symlink() {
                return Err(Failure::input(
                    "assets",
                    format!("asset source `{}` must not be a symbolic link", entry.from),
                ));
            }
            if !meta.is_dir() {
                return Err(Failure::input(
                    "assets",
                    format!("asset source `{}` must be a directory", entry.from),
                ));
            }
            roots.push(entry.to.clone());
            walk_dir(&src, &entry.to, &mut files, &mut blobs, &mut total_bytes)?;
        }

        roots.sort();
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Self {
            manifest: AssetManifest { roots, files },
            blobs,
        })
    }

    /// Stream the requested asset blobs in `wanted` order using bounded `CHUNK`-sized frames.
    pub(crate) fn stream_to(
        &self,
        wanted: &[[u8; 32]],
        mut send: impl FnMut(Vec<u8>) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        let mut buf = vec![0u8; CHUNK];
        for digest in wanted {
            let (path, expected_len) = self.blobs.get(digest).ok_or_else(|| {
                Failure::damaged(format!(
                    "the host asked for an asset blob {} not present in this bundle",
                    hex::encode(digest)
                ))
            })?;
            let mut file = File::open(path).map_err(Failure::io)?;
            let mut hasher = Sha256::new();
            let mut sent: u64 = 0;
            loop {
                let n = file.read(&mut buf).map_err(Failure::io)?;
                if n == 0 {
                    break;
                }
                sent += n as u64;
                if sent > *expected_len {
                    return Err(Failure::input(
                        "assets",
                        format!("asset file {} grew during upload", path.display()),
                    ));
                }
                hasher.update(&buf[..n]);
                send(buf[..n].to_vec())?;
            }
            let actual: [u8; 32] = hasher.finalize().into();
            if sent != *expected_len || actual != *digest {
                return Err(Failure::input(
                    "assets",
                    format!("asset file {} changed during upload", path.display()),
                ));
            }
        }
        Ok(())
    }
}

fn walk_dir(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<AssetFile>,
    blobs: &mut HashMap<[u8; 32], (PathBuf, u64)>,
    total_bytes: &mut u64,
) -> Result<(), Failure> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)
        .map_err(|e| Failure::input("assets", format!("{}: {e}", dir.display())))?
    {
        let entry = entry.map_err(Failure::io)?;
        entries.push(entry);
    }
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name().into_string().map_err(|raw| {
            Failure::input(
                "assets",
                format!("asset path {} is not valid UTF-8", raw.display()),
            )
        })?;
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
            || name.contains('\0')
        {
            return Err(Failure::input(
                "assets",
                format!("invalid asset path component `{name}`"),
            ));
        }
        // Preserve dotfiles and dotdirs (e.g. `.svelte-kit`, `.well-known`)!
        let rel = format!("{prefix}/{name}");
        let kind = entry.file_type().map_err(Failure::io)?;
        if kind.is_symlink() {
            return Err(Failure::input(
                "assets",
                format!("asset `{rel}` must not be a symbolic link"),
            ));
        }
        if kind.is_dir() {
            walk_dir(&entry.path(), &rel, files, blobs, total_bytes)?;
        } else if kind.is_file() {
            if files.len() >= MAX_ASSET_FILES {
                return Err(Failure::budget(
                    "assets",
                    format!(
                        "asset bundle exceeds maximum file count ({MAX_ASSET_FILES}). Stage fewer files"
                    ),
                    None,
                    files.len() as u128 + 1,
                    MAX_ASSET_FILES as u64,
                    "files",
                ));
            }
            let path = entry.path();
            let mut file = File::open(&path).map_err(Failure::io)?;
            let mut hasher = Sha256::new();
            let mut len: u64 = 0;
            let mut buf = [0u8; 65_536];
            loop {
                let n = file.read(&mut buf).map_err(Failure::io)?;
                if n == 0 {
                    break;
                }
                len += n as u64;
                let amount = u128::from(*total_bytes) + n as u128;
                if amount > u128::from(MAX_ASSET_BYTES) {
                    return Err(Failure::budget(
                        "assets",
                        format!(
                            "asset bundle exceeds maximum size ({MAX_ASSET_BYTES} bytes). Stage fewer files or smaller files"
                        ),
                        None,
                        amount,
                        MAX_ASSET_BYTES,
                        "bytes",
                    ));
                }
                *total_bytes = amount as u64;
                hasher.update(&buf[..n]);
            }
            let digest: [u8; 32] = hasher.finalize().into();
            if len > 0 {
                blobs.entry(digest).or_insert((path, len));
            }
            files.push(AssetFile {
                path: rel,
                digest: digest.to_vec(),
                len,
            });
        } else {
            return Err(Failure::input(
                "assets",
                format!("asset `{rel}` is not a regular file or directory"),
            ));
        }
    }
    Ok(())
}
