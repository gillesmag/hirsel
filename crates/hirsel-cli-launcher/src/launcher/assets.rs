//! Static-asset staging for `deploy.assets` (`B10`).
//!
//! Blobs are stored content-addressed under `STATE/assets/blobs/<sha256>`. A staged manifest
//! becomes an immutable generation `STATE/assets/generations/<digest>/`: `manifest` holds the
//! canonical bytes `digest` is the SHA-256 of, and `tree/<root>/...` the read-only files
//! (`0o444` files, `0o555` directories). A generation is built in a sibling `.stage-*`
//! directory and published whole by one no-replace rename, so a generation name never
//! names a partial tree; a collection renames one to a `.stage-` name before removing it.
//! A start and a restaging each check a generation is whole before trusting it, reaching
//! its manifest and tree from one descriptor without following a link. Nothing touches the
//! group's directory: the launcher opens the tree of the
//! generation a start names ([`open_tree`]) and hands that descriptor to the child, whose
//! read-only Dir grants open in it first. Each child so reads the generation it was started
//! with, and a failed or abandoned staging attempt leaves what serves untouched. Every path
//! component is validated against traversal.
//!
//! A collection (`collect`) removes each generation that neither the host's root set, a
//! child the launcher holds, nor a staging since the collection fence names, and each blob
//! no kept generation or pending staging names. It deletes beneath the open `generations/`
//! and `blobs/` directories without following a link, and an entry of any kind under a
//! digest's name goes like a generation or blob would.
use super::session::{Attempt, Event, Group, ManifestFile};
use hirsel_core_ids::hex;
use hirsel_durable_publish::durable_publish;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

mod collect;
mod generation;
use generation::materialize;
pub use generation::open_tree;

/// Maximum number of missing blob digests in one `AssetsNeed` frame.
const NEED_PART: usize = 4096;

/// Maximum total asset bytes staged in one deploy (decoupled from `source_bytes`).
pub const MAX_ASSET_BYTES: u64 = 512 << 20;

/// Maximum file count in one asset manifest.
pub const MAX_ASSET_FILES: usize = 65_536;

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
    roots: Vec<String>,
    files: Vec<(String, [u8; 32], u64)>,
    missing: Vec<MissingBlob>,
    at: usize,
    active: Option<ActiveWrite>,
}

pub struct AssetStager {
    blobs_dir: PathBuf,
    generations_dir: PathBuf,
    pending: HashMap<Attempt, PendingStage>,
    /// The generations staged since the last collection fence. The host's root set cannot
    /// name them yet, so the next collection keeps them.
    fresh: BTreeSet<[u8; 32]>,
}

/// The directory that holds every staged generation on this host.
pub(crate) fn generations_dir(state: &Path) -> PathBuf {
    state.join("assets").join("generations")
}

impl AssetStager {
    pub fn new(state: &Path) -> Self {
        Self {
            blobs_dir: state.join("assets").join("blobs"),
            generations_dir: generations_dir(state),
            pending: HashMap::new(),
            fresh: BTreeSet::new(),
        }
    }

    pub fn clear(&mut self) {
        let keys: Vec<Attempt> = self.pending.keys().copied().collect();
        for a in keys {
            self.cancel(a);
        }
    }

    pub fn cancel(&mut self, attempt: Attempt) {
        if let Some(mut p) = self.pending.remove(&attempt)
            && let Some(active) = p.active.take()
        {
            drop(active.file);
            let _ = fs::remove_file(&active.tmp_path);
        }
    }

    pub fn start(
        &mut self,
        _group: Group,
        attempt: Attempt,
        roots: Vec<String>,
        files: Vec<ManifestFile>,
        _deadline_ms: u64,
    ) -> Vec<Event> {
        self.cancel(attempt);
        match self.start_inner(attempt, roots, files) {
            Ok(events) => events,
            Err(why) => vec![Event::AssetsFailed(attempt, why)],
        }
    }

    fn start_inner(
        &mut self,
        attempt: Attempt,
        roots: Vec<String>,
        files: Vec<ManifestFile>,
    ) -> Result<Vec<Event>, String> {
        validate_roots(&roots)?;
        if files.len() > MAX_ASSET_FILES {
            return Err(format!(
                "asset manifest exceeds maximum file count ({MAX_ASSET_FILES}), requested {} files",
                files.len()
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
            let amount = u128::from(total_bytes) + u128::from(f.len);
            if amount > u128::from(MAX_ASSET_BYTES) {
                return Err(format!(
                    "asset bundle exceeds maximum size ({MAX_ASSET_BYTES} bytes), requested {amount} bytes"
                ));
            }
            total_bytes = amount as u64;
            seen_paths.insert(f.path.as_str());
            if f.len > 0
                && missing_digests.insert(digest)
                && !cached_blob_intact(&self.blob_path(&digest), &digest, f.len)
            {
                missing.push(MissingBlob {
                    path: f.path.clone(),
                    digest,
                    len: f.len,
                });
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
            let digest = self.materialize(attempt, &roots, &parsed_files)?;
            return Ok(vec![Event::AssetsStaged(attempt, digest)]);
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
                roots,
                files: parsed_files,
                missing,
                at: 0,
                active: None,
            },
        );
        Ok(events)
    }

    pub fn data(&mut self, attempt: Attempt, chunk: &[u8]) -> Vec<Event> {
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

    pub fn end(&mut self, attempt: Attempt) -> Vec<Event> {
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
        match self.materialize(attempt, &pending.roots, &pending.files) {
            Ok(digest) => vec![Event::AssetsStaged(attempt, digest)],
            Err(why) => vec![Event::AssetsFailed(attempt, why)],
        }
    }

    /// [`materialize`] the generation, kept as fresh until the next collection fence.
    fn materialize(
        &mut self,
        attempt: Attempt,
        roots: &[String],
        files: &[(String, [u8; 32], u64)],
    ) -> Result<Vec<u8>, String> {
        let digest = materialize(
            &self.blobs_dir,
            &self.generations_dir,
            attempt,
            roots,
            files,
        )?;
        self.fresh
            .insert(digest.as_slice().try_into().expect("a SHA-256 digest"));
        Ok(digest)
    }

    fn blob_path(&self, digest: &[u8; 32]) -> PathBuf {
        self.blobs_dir.join(hex::encode(digest))
    }
}

pub fn plain_rel_path(path: &str) -> bool {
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

/// Make a published generation writable again, so a law can damage or move it.
#[cfg(test)]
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

#[cfg(test)]
mod tests {
    use super::generation::FAIL_AT;
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn oversized_asset_manifest_reports_requested_bytes_and_limit() {
        let directory = tempfile::tempdir().unwrap();
        let mut stager = AssetStager::new(directory.path());
        let attempt = Attempt { hi: 0, lo: 1 };
        let group = Group {
            name: "test".into(),
            incarnation: 1,
        };
        let amount = MAX_ASSET_BYTES + 9;
        let events = stager.start(
            group,
            attempt,
            vec!["web".into()],
            vec![ManifestFile {
                path: "web/big.bin".into(),
                digest: vec![1; 32],
                len: amount,
            }],
            10_000,
        );
        assert_eq!(
            events,
            vec![Event::AssetsFailed(
                attempt,
                format!(
                    "asset bundle exceeds maximum size ({MAX_ASSET_BYTES} bytes), requested {amount} bytes"
                )
            )]
        );
        assert!(stager.pending.is_empty());
    }

    /// The tree of the generation `digest` names, once [`open_tree`] accepts it.
    fn tree_of(state: &Path, digest: &[u8]) -> PathBuf {
        drop(open_tree(state, digest).unwrap());
        generations_dir(state)
            .join(hex::encode(digest))
            .join("tree")
    }

    /// A cached blob whose bytes no longer match its digest is never served: staging asks
    /// for it again and serves the fetched bytes.
    #[test]
    fn a_corrupt_cached_blob_is_refetched_not_served() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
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
        let stage = |stager: &mut AssetStager, attempt: Attempt| {
            stager.start(
                group.clone(),
                attempt,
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
        let staged = stager.end(a1);
        assert!(matches!(staged.as_slice(), [Event::AssetsStaged(a, _)] if *a == a1));

        // Same length, other bytes: a length check alone would serve it.
        let blob = state.join("assets/blobs").join(hex::encode(&digest));
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&blob, &b"<h1>corrupt</h1>"[..body.len()]).unwrap();
        let a2 = Attempt { hi: 0, lo: 2 };
        assert_eq!(
            stage(&mut stager, a2),
            [Event::AssetsNeed(a2, vec![digest.to_vec()], true)]
        );
        assert!(stager.data(a2, body).is_empty());
        let digest = staged_digest(stager.end(a2), a2);
        let tree = tree_of(&state, &digest);
        assert_eq!(fs::read(tree.join("web/index.html")).unwrap(), body);
        make_tree_writable(&state);
    }

    /// A generation left half-removed, or one its name reaches through a link, is never
    /// handed to a start or taken as staged: restaging its manifest builds it again.
    #[test]
    fn a_half_removed_or_linked_generation_is_rebuilt_not_served() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let mut stager = AssetStager::new(&state);
        let body = b"<h1>whole</h1>";
        let files = manifest_of(&[("web/index.html", body)]);
        let group = Group {
            name: "hub".into(),
            incarnation: 1,
        };
        let a1 = Attempt { hi: 0, lo: 1 };
        stager.start(group.clone(), a1, vec!["web".into()], files.clone(), 10_000);
        assert!(stager.data(a1, body).is_empty());
        let digest = staged_digest(stager.end(a1), a1);
        let generation = generations_dir(&state).join(hex::encode(&digest));

        // A removal cut short: the file the manifest names is gone, then the manifest.
        make_tree_writable(&generation);
        fs::remove_file(generation.join("tree/web/index.html")).unwrap();
        assert!(open_tree(&state, &digest).unwrap_err().contains("partial"));
        fs::remove_file(generation.join("manifest")).unwrap();
        assert!(
            open_tree(&state, &digest).is_err(),
            "a half-removed generation was handed out"
        );
        let a2 = Attempt { hi: 0, lo: 2 };
        let restaged = stager.start(group.clone(), a2, vec!["web".into()], files.clone(), 10_000);
        assert_eq!(restaged, [Event::AssetsStaged(a2, digest.clone())]);
        assert_eq!(
            fs::read(tree_of(&state, &digest).join("web/index.html")).unwrap(),
            body
        );

        // The generation's name a link to that same whole generation elsewhere.
        let elsewhere = tmp.path().join("elsewhere");
        make_tree_writable(&generation);
        fs::rename(&generation, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &generation).unwrap();
        assert!(
            open_tree(&state, &digest).is_err(),
            "a linked generation was handed out"
        );
        let a3 = Attempt { hi: 0, lo: 3 };
        let restaged = stager.start(group, a3, vec!["web".into()], files, 10_000);
        assert_eq!(restaged, [Event::AssetsStaged(a3, digest.clone())]);
        assert!(
            !fs::symlink_metadata(&generation)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read(tree_of(&state, &digest).join("web/index.html")).unwrap(),
            body
        );
        make_tree_writable(tmp.path());
    }

    fn staged_digest(events: Vec<Event>, attempt: Attempt) -> Vec<u8> {
        match events.as_slice() {
            [Event::AssetsStaged(a, digest)] if *a == attempt => digest.clone(),
            other => panic!("expected AssetsStaged({attempt:?}), got {other:?}"),
        }
    }

    /// Every file a generation's tree serves under `web`, by path.
    fn served(tree: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, rel: &str, out: &mut BTreeMap<String, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let name = format!("{rel}/{}", entry.file_name().to_str().unwrap());
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), &name, out);
                } else {
                    out.insert(name, fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(&tree.join("web"), "web", &mut out);
        out
    }

    fn manifest_of(files: &[(&str, &[u8])]) -> Vec<ManifestFile> {
        files
            .iter()
            .map(|(path, body)| ManifestFile {
                path: (*path).into(),
                digest: Sha256::digest(body).to_vec(),
                len: body.len() as u64,
            })
            .collect()
    }

    /// Staging a new generation that fails at any step leaves the served tree byte for
    /// byte what the previous generation's manifest names and reports no `AssetsStaged`;
    /// an interrupted swap of the served directory could serve neither generation.
    #[test]
    fn a_failed_staging_leaves_the_served_generation_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        let mut stager = AssetStager::new(&state);
        let group = Group {
            name: "hub".into(),
            incarnation: 1,
        };
        let stage = |stager: &mut AssetStager, attempt: Attempt, files: &[(&str, &[u8])]| {
            let events = stager.start(
                group.clone(),
                attempt,
                vec!["web".into()],
                manifest_of(files),
                10_000,
            );
            let [Event::AssetsNeed(_, digests, true)] = events.as_slice() else {
                return events;
            };
            for digest in digests {
                let (_, body) = files
                    .iter()
                    .find(|(_, body)| Sha256::digest(body).as_slice() == digest.as_slice())
                    .unwrap();
                assert!(stager.data(attempt, body).is_empty());
            }
            stager.end(attempt)
        };
        let old: &[(&str, &[u8])] = &[("web/a/b.txt", b"x"), ("web/index.html", b"one")];
        let new: &[(&str, &[u8])] = &[("web/index.html", b"two"), ("web/new.txt", b"n")];
        let expect = |files: &[(&str, &[u8])]| -> BTreeMap<String, Vec<u8>> {
            files
                .iter()
                .map(|(path, body)| ((*path).to_owned(), body.to_vec()))
                .collect()
        };
        let a0 = Attempt { hi: 9, lo: 0 };
        let first = staged_digest(stage(&mut stager, a0, old), a0);
        assert_eq!(served(&tree_of(&state, &first)), expect(old));

        let generations = generations_dir(&state);
        let mut k = 0;
        let second = loop {
            let attempt = Attempt {
                hi: 9,
                lo: k as u64 + 1,
            };
            FAIL_AT.with(|at| at.set(Some(k)));
            let events = stage(&mut stager, attempt, new);
            if FAIL_AT.with(|at| at.replace(None)).is_some() {
                break staged_digest(events, attempt);
            }
            assert!(
                matches!(events.as_slice(), [Event::AssetsFailed(a, _)] if *a == attempt),
                "step {k}: {events:?}"
            );
            assert_eq!(served(&tree_of(&state, &first)), expect(old), "step {k}");
            let names: Vec<_> = fs::read_dir(&generations)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            assert_eq!(names, [hex::encode(&first)], "step {k}");
            k += 1;
        };
        // Every step through the publish failed once before staging succeeded.
        assert!(k > new.len() + 3, "only {k} failpoints");
        assert_eq!(served(&tree_of(&state, &second)), expect(new));
        assert_eq!(served(&tree_of(&state, &first)), expect(old));
        make_tree_writable(&state);
    }

    #[test]
    fn launcher_stages_dotfiles_readonly_and_caches_blobs() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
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
        let events = stager.start(group.clone(), a1, vec!["web".into()], files.clone(), 10_000);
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
        let digest = staged_digest(stager.end(a1), a1);
        let tree = tree_of(&state, &digest);

        // Verify dotfile preserved, contents exact, and permissions read-only (0o444 / 0o555).
        let dotfile = tree.join("web/.svelte-kit/immutable/entry.js");
        assert_eq!(fs::read(&dotfile).unwrap(), body1);
        assert_eq!(
            fs::metadata(&dotfile).unwrap().permissions().mode() & 0o777,
            0o444
        );
        assert_eq!(
            fs::metadata(tree.join("web/.svelte-kit"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o555
        );
        assert_eq!(fs::read(tree.join("web/index.html")).unwrap(), body2);
        assert_eq!(fs::read(tree.join("web/empty.txt")).unwrap(), b"");

        // Second deploy with same blobs hits cache and completes immediately with 0 AssetsNeed.
        let a2 = Attempt { hi: 0, lo: 2 };
        let events2 = stager.start(group.clone(), a2, vec!["web".into()], files, 20_000);
        assert_eq!(events2, vec![Event::AssetsStaged(a2, digest)]);

        // Negative control: path traversal refused.
        let a4 = Attempt { hi: 0, lo: 4 };
        let events4 = stager.start(group, a4, vec!["../escape".into()], vec![], 40_000);
        assert!(
            matches!(events4.as_slice(), [Event::AssetsFailed(a, _)] if *a == a4),
            "expected traversal refusal, got {events4:?}"
        );

        // Clean up read-only dirs so tempdir drops cleanly.
        make_tree_writable(&state);
    }
}
