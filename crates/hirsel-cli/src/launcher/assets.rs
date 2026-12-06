//! Static-asset staging for `deploy.assets` (`B10`).
//!
//! Blobs are stored content-addressed under `STATE/assets/blobs/<sha256>` and materialized
//! read-only (`0o444` files, `0o555` directories) at `<workdir>/<to>` via sibling temp
//! directory swap. Every path component is validated against traversal and symlink escapes.
use super::session::{Attempt, Event, Group, ManifestFile};
use hirsel_core_ids::hex;
use hirsel_host_tools::durable_publish;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// Maximum number of missing blob digests in one `AssetsNeed` frame.
const NEED_PART: usize = 4096;

/// Maximum total asset bytes staged in one deploy (decoupled from `source_bytes`).
pub(crate) const MAX_ASSET_BYTES: u64 = 512 << 20;

/// Maximum file count in one asset manifest.
pub(crate) const MAX_ASSET_FILES: usize = 65_536;

const EMPTY_SHA256: [u8; 32] = [
    0xe3, 0xb0, 0xc4, 0x42, 0x98, 0xfc, 0x1c, 0x14, 0x9a, 0xfb, 0xf4, 0xc8, 0x99, 0x6f, 0xb9, 0x24,
    0x27, 0xae, 0x41, 0xe4, 0x64, 0x9b, 0x93, 0x4c, 0xa4, 0x95, 0x99, 0x1b, 0x78, 0x52, 0xb8, 0x55,
];

struct MissingBlob {
    path: String,
    digest: [u8; 32],
    len: u64,
}

struct ActiveWrite {
    tmp_path: PathBuf,
    file: File,
    hasher: Sha256,
    written: u64,
}

struct PendingStage {
    workdir: PathBuf,
    roots: Vec<String>,
    files: Vec<(String, [u8; 32], u64)>,
    missing: Vec<MissingBlob>,
    at: usize,
    active: Option<ActiveWrite>,
}

pub(crate) struct AssetStager {
    blobs_dir: PathBuf,
    pending: HashMap<Attempt, PendingStage>,
}

impl AssetStager {
    pub(crate) fn new(state: &Path) -> Self {
        Self {
            blobs_dir: state.join("assets").join("blobs"),
            pending: HashMap::new(),
        }
    }

    pub(crate) fn clear(&mut self) {
        let keys: Vec<Attempt> = self.pending.keys().copied().collect();
        for a in keys {
            self.cancel(a);
        }
    }

    pub(crate) fn cancel(&mut self, attempt: Attempt) {
        if let Some(mut p) = self.pending.remove(&attempt) {
            if let Some(active) = p.active.take() {
                drop(active.file);
                let _ = fs::remove_file(&active.tmp_path);
            }
        }
    }

    pub(crate) fn start(
        &mut self,
        _group: Group,
        attempt: Attempt,
        workdir: String,
        roots: Vec<String>,
        files: Vec<ManifestFile>,
        _deadline_ms: u64,
    ) -> Vec<Event> {
        self.cancel(attempt);
        match self.start_inner(attempt, &workdir, roots, files) {
            Ok(events) => events,
            Err(why) => vec![Event::AssetsFailed(attempt, why)],
        }
    }

    fn start_inner(
        &mut self,
        attempt: Attempt,
        workdir: &str,
        roots: Vec<String>,
        files: Vec<ManifestFile>,
    ) -> Result<Vec<Event>, String> {
        let workdir_path = validate_workdir(workdir)?;
        validate_roots(&roots)?;
        if files.len() > MAX_ASSET_FILES {
            return Err(format!(
                "asset manifest exceeds maximum file count ({MAX_ASSET_FILES})"
            ));
        }
        let mut parsed_files = Vec::with_capacity(files.len());
        let mut seen_paths = BTreeSet::new();
        let mut total_bytes: u64 = 0;
        let mut missing = Vec::new();
        let mut missing_digests = BTreeSet::new();

        fs::create_dir_all(&self.blobs_dir).map_err(|e| format!("create asset blob cache: {e}"))?;

        for (idx, f) in files.iter().enumerate() {
            if !plain_rel_path(&f.path) {
                return Err(format!(
                    "asset file `{}` is not a plain relative path",
                    f.path
                ));
            }
            if !roots.iter().any(|r| under_root(&f.path, r)) {
                return Err(format!(
                    "asset file `{}` lies outside every declared target directory",
                    f.path
                ));
            }
            if idx > 0 && files[idx - 1].path >= f.path {
                return Err("asset manifest files must be sorted and unique".into());
            }
            let digest: [u8; 32] = f
                .digest
                .as_slice()
                .try_into()
                .map_err(|_| format!("asset file `{}` digest must be 32 bytes", f.path))?;
            if f.len == 0 && digest != EMPTY_SHA256 {
                return Err(format!("empty asset file `{}` has invalid digest", f.path));
            }
            total_bytes = total_bytes
                .checked_add(f.len)
                .filter(|&n| n <= MAX_ASSET_BYTES)
                .ok_or_else(|| {
                    format!("asset bundle exceeds maximum size ({MAX_ASSET_BYTES} bytes)")
                })?;
            seen_paths.insert(f.path.as_str());
            if f.len > 0 && missing_digests.insert(digest) {
                if !cached_blob_intact(&self.blob_path(&digest), &digest, f.len) {
                    missing.push(MissingBlob {
                        path: f.path.clone(),
                        digest,
                        len: f.len,
                    });
                }
            }
            parsed_files.push((f.path.clone(), digest, f.len));
        }

        for f in &files {
            for (pos, _) in f.path.match_indices('/') {
                if seen_paths.contains(&f.path[..pos]) {
                    return Err(format!(
                        "asset file `{}` conflicts with directory prefix",
                        f.path
                    ));
                }
            }
        }

        if missing.is_empty() {
            materialize(
                &self.blobs_dir,
                &workdir_path,
                attempt,
                &roots,
                &parsed_files,
            )?;
            return Ok(vec![Event::AssetsStaged(attempt)]);
        }

        let mut events = Vec::new();
        let total_missing = missing.len();
        let mut at = 0;
        while at < total_missing {
            let end = (at + NEED_PART).min(total_missing);
            let digests = missing[at..end].iter().map(|m| m.digest.to_vec()).collect();
            at = end;
            events.push(Event::AssetsNeed(attempt, digests, at == total_missing));
        }
        self.pending.insert(
            attempt,
            PendingStage {
                workdir: workdir_path,
                roots,
                files: parsed_files,
                missing,
                at: 0,
                active: None,
            },
        );
        Ok(events)
    }

    pub(crate) fn data(&mut self, attempt: Attempt, chunk: &[u8]) -> Vec<Event> {
        let res = self.data_inner(attempt, chunk);
        if let Err(why) = res {
            self.cancel(attempt);
            vec![Event::AssetsFailed(attempt, why)]
        } else {
            Vec::new()
        }
    }

    fn data_inner(&mut self, attempt: Attempt, chunk: &[u8]) -> Result<(), String> {
        let blobs_dir = self.blobs_dir.clone();
        let pending = self
            .pending
            .get_mut(&attempt)
            .ok_or_else(|| "unknown asset staging attempt".to_string())?;
        let mut pos = 0usize;
        while pos < chunk.len() {
            if pending.at >= pending.missing.len() {
                return Err("trailing bytes past the last needed asset blob".into());
            }
            let target = &pending.missing[pending.at];
            if pending.active.is_none() {
                let tmp_path = blobs_dir.join(format!(
                    ".part-{:016x}{:016x}-{}",
                    attempt.hi, attempt.lo, pending.at
                ));
                let file = OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp_path)
                    .map_err(|e| format!("create asset blob temp file: {e}"))?;
                pending.active = Some(ActiveWrite {
                    tmp_path,
                    file,
                    hasher: Sha256::new(),
                    written: 0,
                });
            }
            let active = pending.active.as_mut().expect("active write initialized");
            let remaining = (target.len - active.written) as usize;
            let take = remaining.min(chunk.len() - pos);
            let slice = &chunk[pos..pos + take];
            active
                .file
                .write_all(slice)
                .map_err(|e| format!("write asset blob {}: {e}", target.path))?;
            active.hasher.update(slice);
            active.written += take as u64;
            pos += take;

            if active.written == target.len {
                let finished = pending.active.take().expect("active write present");
                let digest: [u8; 32] = finished.hasher.finalize().into();
                if digest != target.digest {
                    drop(finished.file);
                    let _ = fs::remove_file(&finished.tmp_path);
                    return Err(format!(
                        "asset blob for `{}` does not match its declared SHA-256 digest",
                        target.path
                    ));
                }
                drop(finished.file);
                let _ = fs::set_permissions(&finished.tmp_path, fs::Permissions::from_mode(0o444));
                let dest = blobs_dir.join(hex::encode(&digest));
                durable_publish(&finished.tmp_path, &dest)
                    .map_err(|e| format!("commit asset blob {}: {e}", target.path))?;
                pending.at += 1;
            }
        }
        Ok(())
    }

    pub(crate) fn end(&mut self, attempt: Attempt) -> Vec<Event> {
        let Some(pending) = self.pending.remove(&attempt) else {
            return vec![Event::AssetsFailed(
                attempt,
                "unknown asset staging attempt".into(),
            )];
        };
        if let Some(active) = pending.active {
            drop(active.file);
            let _ = fs::remove_file(&active.tmp_path);
            return vec![Event::AssetsFailed(
                attempt,
                format!(
                    "asset stream ended prematurely within `{}`",
                    pending.missing[pending.at].path
                ),
            )];
        }
        if pending.at < pending.missing.len() {
            return vec![Event::AssetsFailed(
                attempt,
                format!(
                    "asset stream ended before `{}`",
                    pending.missing[pending.at].path
                ),
            )];
        }
        match materialize(
            &self.blobs_dir,
            &pending.workdir,
            attempt,
            &pending.roots,
            &pending.files,
        ) {
            Ok(()) => vec![Event::AssetsStaged(attempt)],
            Err(why) => vec![Event::AssetsFailed(attempt, why)],
        }
    }

    fn blob_path(&self, digest: &[u8; 32]) -> PathBuf {
        self.blobs_dir.join(hex::encode(digest))
    }
}

pub(crate) fn plain_rel_path(path: &str) -> bool {
    if path.is_empty() || path.contains('\0') || path.contains('\\') {
        return false;
    }
    for comp in path.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return false;
        }
    }
    true
}

fn under_root(path: &str, root: &str) -> bool {
    path.strip_prefix(root)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn validate_roots(roots: &[String]) -> Result<(), String> {
    if roots.is_empty() {
        return Err("asset manifest declares no target directories".into());
    }
    for (i, root) in roots.iter().enumerate() {
        if !plain_rel_path(root) {
            return Err(format!(
                "asset target directory `{root}` is not a plain relative path"
            ));
        }
        for prior in &roots[..i] {
            if prior == root || under_root(root, prior) || under_root(prior, root) {
                return Err(format!(
                    "duplicate or overlapping asset target directory `{root}`"
                ));
            }
        }
    }
    Ok(())
}

fn validate_workdir(workdir: &str) -> Result<PathBuf, String> {
    let path = Path::new(workdir);
    if !path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(format!("invalid workdir `{workdir}` for asset staging"));
    }
    // Reject any symlink at `workdir` itself.
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(format!(
                    "workdir `{workdir}` must be a real directory, not a symlink"
                ));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(path)
                .map_err(|err| format!("create workdir `{workdir}`: {err}"))?;
        }
        Err(e) => return Err(format!("inspect workdir `{workdir}`: {e}")),
    }
    Ok(path.to_path_buf())
}

fn reject_symlinks_under(base: &Path, rel: &str) -> Result<(), String> {
    let mut cur = base.to_path_buf();
    for comp in rel.split('/') {
        cur.push(comp);
        match fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "asset target `{}` traverses a symbolic link",
                    cur.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(format!("inspect `{}`: {e}", cur.display())),
        }
    }
    Ok(())
}

fn make_tree_writable(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return;
        }
        if meta.is_dir() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
            if let Ok(entries) = fs::read_dir(path) {
                for entry in entries.flatten() {
                    make_tree_writable(&entry.path());
                }
            }
        } else {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
    }
}

fn make_tree_readonly(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            make_tree_readonly(&entry.path())?;
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o555))?;
    } else if meta.is_file() {
        fs::set_permissions(path, fs::Permissions::from_mode(0o444))?;
    }
    Ok(())
}

/// Whether the cached blob at `path` holds exactly the `len` bytes `digest` names. A blob
/// that does not is removed, so the caller fetches it again.
fn cached_blob_intact(path: &Path, digest: &[u8; 32], len: u64) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    let intact = meta.is_file()
        && meta.len() == len
        && File::open(path)
            .and_then(|mut file| copy_hashed(&mut file, &mut io::sink()))
            .is_ok_and(|copied| copied == (len, *digest));
    if !intact {
        let _ = fs::remove_file(path);
    }
    intact
}

/// Copy `reader` to `writer`, answering the byte count and the SHA-256 of what was copied.
fn copy_hashed(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<(u64, [u8; 32])> {
    let mut hasher = Sha256::new();
    let mut copied = 0u64;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = match reader.read(&mut buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            n => n?,
        };
        if n == 0 {
            return Ok((copied, hasher.finalize().into()));
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
        copied += n as u64;
    }
}

fn materialize(
    blobs_dir: &Path,
    workdir: &Path,
    attempt: Attempt,
    roots: &[String],
    files: &[(String, [u8; 32], u64)],
) -> Result<(), String> {
    let mut by_root: BTreeMap<&str, Vec<(&str, [u8; 32], u64)>> = BTreeMap::new();
    for root in roots {
        by_root.insert(root.as_str(), Vec::new());
    }
    for (path, digest, len) in files {
        let root = roots
            .iter()
            .find(|r| under_root(path, r))
            .expect("validated file belongs to a root");
        let rel = &path[root.len() + 1..];
        by_root
            .get_mut(root.as_str())
            .expect("root entry present")
            .push((rel, *digest, *len));
    }

    for (idx, root) in roots.iter().enumerate() {
        reject_symlinks_under(workdir, root)?;
        let target = workdir.join(root);
        let parent = target
            .parent()
            .ok_or_else(|| format!("asset target `{root}` has no parent"))?;
        fs::create_dir_all(parent).map_err(|e| format!("create parent for `{root}`: {e}"))?;
        // Re-verify no symlink was introduced along `parent`.
        if let Some(parent_rel) = Path::new(root).parent().and_then(Path::to_str)
            && !parent_rel.is_empty()
        {
            reject_symlinks_under(workdir, parent_rel)?;
        }

        let stage_dir = parent.join(format!(
            ".hirsel-assets-stage-{:016x}{:016x}-{idx}",
            attempt.hi, attempt.lo
        ));
        if stage_dir.exists() {
            make_tree_writable(&stage_dir);
            let _ = fs::remove_dir_all(&stage_dir);
        }
        fs::DirBuilder::new()
            .mode(0o755)
            .create(&stage_dir)
            .map_err(|e| format!("create staging dir for `{root}`: {e}"))?;

        let entries = by_root.get(root.as_str()).map(Vec::as_slice).unwrap_or(&[]);
        for (rel, digest, len) in entries {
            let dest = stage_dir.join(rel);
            if let Some(dir) = dest.parent() {
                fs::create_dir_all(dir)
                    .map_err(|e| format!("create subdir for `{root}/{rel}`: {e}"))?;
            }
            if *len == 0 {
                let f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o444)
                    .open(&dest)
                    .map_err(|e| format!("create empty asset `{root}/{rel}`: {e}"))?;
                f.sync_all()
                    .map_err(|e| format!("sync empty asset `{root}/{rel}`: {e}"))?;
            } else {
                let src = blobs_dir.join(hex::encode(digest));
                // Prefer copy (so chmod/ownership on staged tree never mutates shared blob cache).
                let mut reader = File::open(&src)
                    .map_err(|e| format!("open cached blob for `{root}/{rel}`: {e}"))?;
                let mut writer = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o644)
                    .open(&dest)
                    .map_err(|e| format!("create staged asset `{root}/{rel}`: {e}"))?;
                let copied = copy_hashed(&mut reader, &mut writer)
                    .map_err(|e| format!("copy asset `{root}/{rel}`: {e}"))?;
                if copied != (*len, *digest) {
                    // A corrupt blob is never served: removing it makes the next staging
                    // attempt fetch it again.
                    let _ = fs::remove_file(&src);
                    return Err(format!(
                        "cached blob for `{root}/{rel}` does not match its SHA-256 digest"
                    ));
                }
                writer
                    .sync_all()
                    .map_err(|e| format!("sync staged asset `{root}/{rel}`: {e}"))?;
            }
        }

        // Apply read-only permissions (0o444 files, 0o555 directories) bottom-up before swap.
        make_tree_readonly(&stage_dir).map_err(|e| format!("chmod read-only on `{root}`: {e}"))?;

        let backup_dir = parent.join(format!(
            ".hirsel-assets-old-{:016x}{:016x}-{idx}",
            attempt.hi, attempt.lo
        ));
        if backup_dir.exists() {
            make_tree_writable(&backup_dir);
            let _ = fs::remove_dir_all(&backup_dir);
        }
        let had_existing = match fs::symlink_metadata(&target) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    make_tree_writable(&stage_dir);
                    let _ = fs::remove_dir_all(&stage_dir);
                    return Err(format!("asset target `{root}` is a symbolic link"));
                }
                true
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => {
                make_tree_writable(&stage_dir);
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(format!("inspect existing `{root}`: {e}"));
            }
        };
        if had_existing {
            fs::rename(&target, &backup_dir)
                .map_err(|e| format!("rotate prior asset dir `{root}`: {e}"))?;
        }
        if let Err(e) = fs::rename(&stage_dir, &target) {
            if had_existing {
                let _ = fs::rename(&backup_dir, &target);
            }
            make_tree_writable(&stage_dir);
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(format!("swap staged asset dir `{root}`: {e}"));
        }
        if had_existing {
            make_tree_writable(&backup_dir);
            let _ = fs::remove_dir_all(&backup_dir);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A cached blob whose bytes no longer match its digest is never served: staging asks
    /// for it again and serves the fetched bytes.
    #[test]
    fn a_corrupt_cached_blob_is_refetched_not_served() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let workdir = tmp.path().join("work");
        let mut stager = AssetStager::new(&state);
        let body = b"<h1>served</h1>";
        let digest: [u8; 32] = Sha256::digest(body).into();
        let files = vec![ManifestFile {
            path: "web/index.html".into(),
            digest: digest.to_vec(),
            len: body.len() as u64,
        }];
        let group = Group {
            name: "hub".into(),
            incarnation: 1,
        };
        let workdir_arg: String = workdir.to_str().unwrap().into();
        let stage = |stager: &mut AssetStager, attempt: Attempt| {
            stager.start(
                group.clone(),
                attempt,
                workdir_arg.clone(),
                vec!["web".into()],
                files.clone(),
                10_000,
            )
        };
        let a1 = Attempt { hi: 0, lo: 1 };
        assert_eq!(
            stage(&mut stager, a1),
            [Event::AssetsNeed(a1, vec![digest.to_vec()], true)]
        );
        assert!(stager.data(a1, body).is_empty());
        assert_eq!(stager.end(a1), [Event::AssetsStaged(a1)]);

        // Same length, other bytes: a length check alone would serve it.
        let blob = state.join("assets/blobs").join(hex::encode(&digest));
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&blob, b"<h1>corrupt</h1>"[..body.len()].to_vec()).unwrap();
        let a2 = Attempt { hi: 0, lo: 2 };
        assert_eq!(
            stage(&mut stager, a2),
            [Event::AssetsNeed(a2, vec![digest.to_vec()], true)]
        );
        assert!(stager.data(a2, body).is_empty());
        assert_eq!(stager.end(a2), [Event::AssetsStaged(a2)]);
        assert_eq!(fs::read(workdir.join("web/index.html")).unwrap(), body);
        make_tree_writable(&workdir);
    }

    #[test]
    fn launcher_stages_dotfiles_readonly_and_caches_blobs() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let workdir = tmp.path().join("work");
        let mut stager = AssetStager::new(&state);

        let body1 = b"export const app = 'svelte-kit';";
        let h1: [u8; 32] = Sha256::digest(body1).into();
        let body2 = b"<h1>Hello</h1>";
        let h2: [u8; 32] = Sha256::digest(body2).into();
        let files = vec![
            ManifestFile {
                path: "web/.svelte-kit/immutable/entry.js".into(),
                digest: h1.to_vec(),
                len: body1.len() as u64,
            },
            ManifestFile {
                path: "web/empty.txt".into(),
                digest: EMPTY_SHA256.to_vec(),
                len: 0,
            },
            ManifestFile {
                path: "web/index.html".into(),
                digest: h2.to_vec(),
                len: body2.len() as u64,
            },
        ];

        let group = Group {
            name: "hub".into(),
            incarnation: 1,
        };
        let a1 = Attempt { hi: 0, lo: 1 };
        let events = stager.start(
            group.clone(),
            a1,
            workdir.to_str().unwrap().into(),
            vec!["web".into()],
            files.clone(),
            10_000,
        );
        assert_eq!(
            events,
            vec![Event::AssetsNeed(a1, vec![h1.to_vec(), h2.to_vec()], true)]
        );
        // Stream across chunk boundary.
        let mut stream = Vec::new();
        stream.extend_from_slice(body1);
        stream.extend_from_slice(body2);
        assert!(stager.data(a1, &stream[..10]).is_empty());
        assert!(stager.data(a1, &stream[10..]).is_empty());
        assert_eq!(stager.end(a1), vec![Event::AssetsStaged(a1)]);

        // Verify dotfile preserved, contents exact, and permissions read-only (0o444 / 0o555).
        let dotfile = workdir.join("web/.svelte-kit/immutable/entry.js");
        assert_eq!(fs::read(&dotfile).unwrap(), body1);
        assert_eq!(
            fs::metadata(&dotfile).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(
            fs::metadata(workdir.join("web/.svelte-kit"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
        assert_eq!(fs::read(workdir.join("web/index.html")).unwrap(), body2);
        assert_eq!(fs::read(workdir.join("web/empty.txt")).unwrap(), b"");

        // Second deploy with same blobs hits cache and completes immediately with 0 AssetsNeed.
        let a2 = Attempt { hi: 0, lo: 2 };
        let events2 = stager.start(
            group.clone(),
            a2,
            workdir.to_str().unwrap().into(),
            vec!["web".into()],
            files,
            20_000,
        );
        assert_eq!(events2, vec![Event::AssetsStaged(a2)]);

        // Negative control: symlink at workdir/<to> is refused.
        let workdir2 = tmp.path().join("work-symlink");
        fs::create_dir_all(&workdir2).unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        symlink(&outside, workdir2.join("web")).unwrap();
        let a3 = Attempt { hi: 0, lo: 3 };
        let events3 = stager.start(
            group.clone(),
            a3,
            workdir2.to_str().unwrap().into(),
            vec!["web".into()],
            vec![ManifestFile {
                path: "web/index.html".into(),
                digest: h2.to_vec(),
                len: body2.len() as u64,
            }],
            30_000,
        );
        assert!(
            matches!(events3.as_slice(), [Event::AssetsFailed(a, why)] if *a == a3 && why.contains("symbolic link")),
            "expected symlink refusal, got {events3:?}"
        );

        // Negative control: path traversal refused.
        let a4 = Attempt { hi: 0, lo: 4 };
        let events4 = stager.start(
            group,
            a4,
            workdir.to_str().unwrap().into(),
            vec!["../escape".into()],
            vec![],
            40_000,
        );
        assert!(
            matches!(events4.as_slice(), [Event::AssetsFailed(a, _)] if *a == a4),
            "expected traversal refusal, got {events4:?}"
        );

        // Clean up read-only dirs so tempdir drops cleanly.
        make_tree_writable(&workdir);
    }
}
