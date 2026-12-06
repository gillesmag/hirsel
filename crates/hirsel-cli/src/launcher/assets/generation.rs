//! Immutable asset generations and the tree a start is handed (see [`super`]).
use super::{copy_hashed, generations_dir, make_tree_readonly, make_tree_writable};
use crate::host::spawn::open_beneath;
use crate::launcher::session::Attempt;
use hirsel_core_ids::hex;
use hirsel_host_tools::durable_publish_new;
use rustix::fs::{AtFlags, FileType, Mode, OFlags};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

/// A well-formed generation manifest: its target directories and its files.
struct GenerationManifest {
    roots: Vec<String>,
    files: Vec<(String, [u8; 32], u64)>,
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
    let name = hex::encode(&digest);
    let generation = generations_dir.join(&name);
    fs::create_dir_all(generations_dir)
        .map_err(|e| format!("create asset generations directory: {e}"))?;
    if fs::symlink_metadata(&generation).is_ok() {
        let whole = open_dir(generations_dir)
            .map_err(|e| e.to_string())
            .and_then(|dir| open_whole(dir.as_fd(), &digest));
        if whole.is_ok() {
            return Ok(digest.to_vec());
        }
        // Something left under this name is not the whole generation: never serve it, build
        // it again.
        remove_generation(generations_dir, &name)
            .map_err(|e| format!("remove partial asset generation {name}: {e}"))?;
    }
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

/// Remove the generation `name` under `generations_dir`. It is first renamed to a stage
/// name, so a removal cut short leaves a `.stage-` entry the next collection removes, never
/// a partial tree under a generation's name.
pub(super) fn remove_generation(generations_dir: &Path, name: &str) -> io::Result<()> {
    let doomed = generations_dir.join(format!(".stage-gone-{name}"));
    remove_tree_checked(&doomed)?;
    // Published under the stage name, with `generations/` synced, before any of it goes.
    match durable_publish_new(&generations_dir.join(name), &doomed) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        moved => moved?,
    }
    remove_tree_checked(&doomed)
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

/// Open the read-only `tree` of the generation `assets` names, once [`open_whole`] finds it
/// whole. The launcher hands this descriptor to each start of the release it was staged
/// for; a read-only Dir grant opens in it first, so every child reads its own generation
/// and nothing in the group's directory changes per start.
pub(crate) fn open_tree(state: &Path, assets: &[u8]) -> Result<OwnedFd, String> {
    let name = hex::encode(assets);
    let digest: [u8; 32] = assets
        .try_into()
        .map_err(|_| format!("asset generation {name} is not a SHA-256 digest"))?;
    let dir = open_dir(&generations_dir(state))
        .map_err(|e| format!("asset generation {name} is not staged on this host: {e}"))?;
    open_whole(dir.as_fd(), &digest)
}

/// Open the generation `digest` names beneath `generations`, reaching its manifest and tree
/// from that one descriptor and following no link, and answer its tree once it is whole: the
/// manifest hashes to `digest`, each target directory is a directory and each file a regular
/// file of the manifest's length. Contents are not hashed; they were when the generation
/// was built, and the tree is read-only since.
fn open_whole(generations: BorrowedFd<'_>, digest: &[u8; 32]) -> Result<OwnedFd, String> {
    let name = hex::encode(digest);
    let generation = open_beneath(generations, &name)
        .map_err(|e| format!("asset generation {name} is not staged on this host: {e}"))?;
    let mut manifest = Vec::new();
    rustix::fs::openat(
        generation.as_fd(),
        "manifest",
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(io::Error::from)
    .and_then(|fd| File::from(fd).read_to_end(&mut manifest))
    .map_err(|e| format!("asset generation {name} has no manifest: {e}"))?;
    let parsed = decode_manifest(&manifest)
        .filter(|_| Sha256::digest(&manifest).as_slice() == digest)
        .ok_or_else(|| format!("asset generation {name} does not match its digest"))?;
    let tree = open_beneath(generation.as_fd(), "tree")
        .map_err(|e| format!("open asset generation {name}: {e}"))?;
    let partial =
        |path: &str, why: String| format!("asset generation {name} is partial: `{path}` {why}");
    for root in &parsed.roots {
        drop(open_beneath(tree.as_fd(), root).map_err(|e| partial(root, e.to_string()))?);
    }
    // Files are sorted by path, so siblings share one open of their directory.
    let mut parent: Option<(&str, OwnedFd)> = None;
    for (path, _, len) in &parsed.files {
        let (dir, leaf) = path.rsplit_once('/').unwrap_or(("", path));
        if parent.as_ref().is_none_or(|(open, _)| *open != dir) {
            let opened = if dir.is_empty() {
                open_beneath(tree.as_fd(), ".")
            } else {
                open_beneath(tree.as_fd(), dir)
            };
            parent = Some((dir, opened.map_err(|e| partial(path, e.to_string()))?));
        }
        let Some((_, at)) = &parent else {
            unreachable!("the parent was just opened")
        };
        let stat = rustix::fs::statat(at.as_fd(), leaf, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| partial(path, e.to_string()))?;
        if FileType::from_raw_mode(stat.st_mode as _) != FileType::RegularFile {
            return Err(partial(path, "is not a regular file".into()));
        }
        if stat.st_size as u64 != *len {
            return Err(partial(
                path,
                format!("holds {} of its {len} bytes", stat.st_size),
            ));
        }
    }
    Ok(tree)
}

/// The directory at `path`, opened to reach what is beneath it.
fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// The blobs the generation at `generation` was copied from, or `None` when its manifest
/// is not one [`materialize`] wrote under that generation's digest.
pub(super) fn blobs_of(generation: &Path, digest: &[u8; 32]) -> Option<Vec<[u8; 32]>> {
    let manifest = fs::read(generation.join("manifest")).ok()?;
    let parsed = (Sha256::digest(&manifest).as_slice() == digest)
        .then(|| decode_manifest(&manifest))
        .flatten()?;
    Some(
        parsed
            .files
            .into_iter()
            .filter(|(_, _, len)| *len > 0)
            .map(|(_, blob, _)| blob)
            .collect(),
    )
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
    let roots = (0..r.count()?)
        .map(|_| r.string())
        .collect::<Option<Vec<_>>>()?;
    let mut files = Vec::new();
    for _ in 0..r.count()? {
        let path = r.string()?;
        let digest: [u8; 32] = r.take(32)?.try_into().ok()?;
        let len = u64::from_le_bytes(r.take(8)?.try_into().ok()?);
        files.push((path, digest, len));
    }
    r.0.is_empty()
        .then_some(GenerationManifest { roots, files })
}
