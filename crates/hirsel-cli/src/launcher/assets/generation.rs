//! Immutable asset generations and the tree a start is handed (see [`super`]).
use super::{copy_hashed, generations_dir, make_tree_readonly, make_tree_writable};
use crate::launcher::session::Attempt;
use hirsel_core_ids::hex;
use hirsel_host_tools::durable_publish_new;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

/// A well-formed generation manifest: the blobs its files were copied from.
struct GenerationManifest {
    blobs: Vec<[u8; 32]>,
}

/// Build the generation `files` describes and publish it, answering its digest. A
/// generation already published under that digest is the same bytes, so it stands.
pub(super) fn materialize(
    blobs_dir: &Path,
    generations_dir: &Path,
    attempt: Attempt,
    roots: &[String],
    files: &[(String, [u8; 32], u64)],
) -> Result<Vec<u8>, String> {
    let manifest = encode_manifest(roots, files);
    let digest: [u8; 32] = Sha256::digest(&manifest).into();
    let generation = generations_dir.join(hex::encode(&digest));
    if fs::symlink_metadata(&generation).is_ok_and(|meta| meta.is_dir()) {
        return Ok(digest.to_vec());
    }
    fs::create_dir_all(generations_dir)
        .map_err(|e| format!("create asset generations directory: {e}"))?;
    let stage = generations_dir.join(format!(".stage-{:016x}{:016x}", attempt.hi, attempt.lo));
    remove_tree(&stage);
    let built = build_generation(blobs_dir, &stage, roots, files, &manifest).and_then(|()| {
        step("publish")?;
        match durable_publish_new(&stage, &generation) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => {
                Err(format!("publish asset generation: {e}"))
            }
            _ => Ok(()),
        }
    });
    // Published, the stage name is gone; otherwise this drops the partial tree.
    remove_tree(&stage);
    built.map(|()| digest.to_vec())
}

fn build_generation(
    blobs_dir: &Path,
    stage: &Path,
    roots: &[String],
    files: &[(String, [u8; 32], u64)],
    manifest: &[u8],
) -> Result<(), String> {
    step("create stage")?;
    fs::DirBuilder::new()
        .mode(0o755)
        .create(stage)
        .map_err(|e| format!("create asset generation stage: {e}"))?;
    let tree = stage.join("tree");
    for root in roots {
        step("create root")?;
        fs::create_dir_all(tree.join(root)).map_err(|e| format!("create `{root}`: {e}"))?;
    }
    for (path, digest, len) in files {
        let dest = tree.join(path);
        if let Some(dir) = dest.parent() {
            step("create subdirectory")?;
            fs::create_dir_all(dir).map_err(|e| format!("create subdir for `{path}`: {e}"))?;
        }
        step("create file")?;
        let mut writer = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&dest)
            .map_err(|e| format!("create staged asset `{path}`: {e}"))?;
        if *len == 0 {
            continue;
        }
        let src = blobs_dir.join(hex::encode(digest));
        let mut reader =
            File::open(&src).map_err(|e| format!("open cached blob for `{path}`: {e}"))?;
        step("copy file")?;
        let copied = copy_hashed(&mut reader, &mut writer)
            .map_err(|e| format!("copy asset `{path}`: {e}"))?;
        if copied != (*len, *digest) {
            // A corrupt blob is never served: removing it makes the next staging attempt
            // fetch it again.
            let _ = fs::remove_file(&src);
            return Err(format!(
                "cached blob for `{path}` does not match its SHA-256 digest"
            ));
        }
    }
    step("write manifest")?;
    fs::write(stage.join("manifest"), manifest)
        .map_err(|e| format!("write asset generation manifest: {e}"))?;
    step("make read-only")?;
    make_tree_readonly(stage).map_err(|e| format!("make asset generation read-only: {e}"))
}

/// Remove `path` and everything under it, read-only or not, if it exists.
fn remove_tree(path: &Path) {
    let _ = remove_tree_checked(path);
}

/// [`remove_tree`], answering why something stayed.
pub(super) fn remove_tree_checked(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => {
            make_tree_writable(path);
            match fs::remove_dir_all(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                removed => removed,
            }
        }
    }
}

/// Open the read-only `tree` of the generation `assets` names, after checking that its
/// manifest is the one the digest names. The launcher hands this descriptor to each start
/// of the release it was staged for; a read-only Dir grant opens in it first, so every
/// child reads its own generation and nothing in the workdir changes per start.
pub(crate) fn open_tree(state: &Path, assets: &[u8]) -> Result<OwnedFd, String> {
    let name = hex::encode(assets);
    let generation = generations_dir(state).join(&name);
    let manifest = fs::read(generation.join("manifest"))
        .map_err(|e| format!("asset generation {name} is not staged on this host: {e}"))?;
    decode_manifest(&manifest)
        .filter(|_| Sha256::digest(&manifest).as_slice() == assets)
        .ok_or_else(|| format!("asset generation {name} does not match its digest"))?;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(generation.join("tree"))
        .map(OwnedFd::from)
        .map_err(|e| format!("open asset generation {name}: {e}"))
}

/// The blobs the generation at `generation` was copied from, or `None` when its manifest
/// is not one [`materialize`] wrote under that generation's digest.
pub(super) fn blobs_of(generation: &Path, digest: &[u8; 32]) -> Option<Vec<[u8; 32]>> {
    let manifest = fs::read(generation.join("manifest")).ok()?;
    (Sha256::digest(&manifest).as_slice() == digest)
        .then(|| decode_manifest(&manifest))
        .flatten()
        .map(|parsed| parsed.blobs)
}

/// Count down to an injected failure: generation building calls this before every
/// mutation, so the failpoint law can stop it at each step in turn.
fn step(what: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        let fire = FAIL_AT.with(|at| match at.get() {
            Some(0) => {
                at.set(None);
                true
            }
            Some(k) => {
                at.set(Some(k - 1));
                false
            }
            None => false,
        });
        if fire {
            return Err(format!("failpoint before {what}"));
        }
    }
    let _ = what;
    Ok(())
}

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// Domain tag that opens every generation manifest.
const MANIFEST_TAG: &[u8] = b"hirsel.assets.generation\0";

/// The canonical bytes a generation's digest is the SHA-256 of.
fn encode_manifest(roots: &[String], files: &[(String, [u8; 32], u64)]) -> Vec<u8> {
    fn put(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
    }
    let mut out = MANIFEST_TAG.to_vec();
    out.extend_from_slice(&(roots.len() as u32).to_le_bytes());
    for root in roots {
        put(&mut out, root.as_bytes());
    }
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (path, digest, len) in files {
        put(&mut out, path.as_bytes());
        out.extend_from_slice(digest);
        out.extend_from_slice(&len.to_le_bytes());
    }
    out
}

/// Whether `bytes` is a manifest [`encode_manifest`] wrote.
fn decode_manifest(bytes: &[u8]) -> Option<GenerationManifest> {
    struct Bytes<'a>(&'a [u8]);
    impl<'a> Bytes<'a> {
        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, tail) = self.0.split_at_checked(n)?;
            self.0 = tail;
            Some(head)
        }
        fn count(&mut self) -> Option<usize> {
            Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?) as usize)
        }
        fn string(&mut self) -> Option<String> {
            let n = self.count()?;
            String::from_utf8(self.take(n)?.to_vec()).ok()
        }
    }
    let mut r = Bytes(bytes.strip_prefix(MANIFEST_TAG)?);
    for _ in 0..r.count()? {
        r.string()?;
    }
    let mut blobs = Vec::new();
    for _ in 0..r.count()? {
        r.string()?;
        let digest: [u8; 32] = r.take(32)?.try_into().ok()?;
        let len = u64::from_le_bytes(r.take(8)?.try_into().ok()?);
        if len > 0 {
            blobs.push(digest);
        }
    }
    r.0.is_empty().then_some(GenerationManifest { blobs })
}
