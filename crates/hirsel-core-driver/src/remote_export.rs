//! Export the current scope of a file depot's write namespace through a
//! sibling staging directory.
//! Only a catalog's own signer can rewrite it when packs are merged.
use super::{Builder, Remote, Root, Signer, depot, upload};
use crate::store::{hpack, kind};
use hirsel_core_ids::{CompilerIdentity, ContentHash};
use hirsel_pkg::package_store::Transport;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, SystemTime};

struct Catalog {
    builder: Builder,
    bytes: Vec<u8>,
    selected: Vec<depot::Listing>,
}

pub fn export(
    compiler: CompilerIdentity,
    config: super::Config,
    destination: &Path,
    max_bytes: u64,
    max_age: Option<Duration>,
) -> Result<(), Box<dyn std::error::Error>> {
    let source = depot::directory(config.url.trim_end_matches('/'))
        .ok_or("cache export requires a configured file:// depot")?
        .canonicalize()?;
    let remote = Remote::new(
        config,
        &Transport::online(),
        Default::default(),
        compiler,
        &source,
    )?
    .ok_or("cache export requires a signer or trusted builder")?;
    let destination = std::path::absolute(destination)?;
    if destination.exists() && fs::read_dir(&destination)?.next().is_some() {
        return Err("cache export destination must be absent or empty".into());
    }
    let stage = tempfile::tempdir_in(destination.parent().ok_or("invalid export directory")?)?;
    let root = remote.root();
    fs::create_dir_all(stage.path().join(&root.prefix).join("p"))?;
    let mut catalogs = BTreeMap::new();
    let mut candidates = Vec::new();
    let now = SystemTime::now();
    for builder in remote
        .trusted
        .iter()
        .chain(&remote.checkers)
        .chain(&remote.testers)
        .chain(remote.signer.iter().map(|s| &s.builder))
    {
        if catalogs.contains_key(&builder.id) {
            continue;
        }
        let path = source.join(depot::catalog_path(&remote, root, builder));
        let mut file = match depot::open_file(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let mut bytes = Vec::new();
        (&mut file)
            .take(remote.policy.work_bytes.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > remote.policy.work_bytes {
            return Err("catalog exceeds work_bytes".into());
        }
        let listings =
            depot::read_catalog(bytes.clone(), builder).ok_or("invalid signed catalog")?;
        for listing in listings {
            let path = source.join(depot::pack_path(root, listing.0));
            let file = match depot::open_file(&path) {
                Ok(f) => f,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
            };
            let metadata = file.metadata()?;
            if metadata.len() != listing.1 {
                return Err("depot pack length mismatch".into());
            }
            let used = metadata.modified()?;
            if max_age.is_none_or(|age| now.duration_since(used).unwrap_or_default() <= age) {
                candidates.push((used, builder.id, listing));
            }
        }
        catalogs.insert(
            builder.id,
            Catalog {
                builder: *builder,
                bytes,
                selected: Vec::new(),
            },
        );
    }
    candidates.sort_unstable_by(|a, b| b.cmp(a));
    let mut remaining = max_bytes;
    let mut copied = BTreeSet::new();
    for (used, id, listing) in candidates {
        let catalog = catalogs.get_mut(&id).unwrap();
        let catalog_cost = if catalog.selected.is_empty() {
            catalog.bytes.len() as u64
        } else {
            0
        };
        let pack_cost = if copied.contains(&listing.0) {
            0
        } else {
            listing.1
        };
        let Some(left) = remaining
            .checked_sub(catalog_cost)
            .and_then(|n| n.checked_sub(pack_cost))
        else {
            continue;
        };
        if copied.insert(listing.0) {
            let path = depot::pack_path(root, listing.0);
            let mut input = depot::open_file(&source.join(&path))?;
            let mut output = fs::File::create(stage.path().join(&path))?;
            let mut hash = Sha256::new();
            let mut buffer = [0; 65536];
            let mut left = listing.1;
            while left != 0 {
                let take = left.min(buffer.len() as u64) as usize;
                input.read_exact(&mut buffer[..take])?;
                std::io::Write::write_all(&mut output, &buffer[..take])?;
                hash.update(&buffer[..take]);
                left -= take as u64;
            }
            if <[u8; 32]>::from(hash.finalize()) != listing.0 {
                return Err("depot pack digest mismatch".into());
            }
            output.set_modified(used)?;
        }
        remaining = left;
        catalog.selected.push(listing);
    }
    for catalog in catalogs.into_values().filter(|c| !c.selected.is_empty()) {
        let bytes = match &remote.signer {
            Some(s) if s.builder.id == catalog.builder.id => {
                let rows = merge_small(
                    stage.path(),
                    root,
                    s,
                    catalog.selected,
                    remote.policy.blob_bytes,
                )?;
                s.catalog_pack(&rows)?
            }
            _ => catalog.bytes,
        };
        let path = stage
            .path()
            .join(depot::catalog_path(&remote, root, &catalog.builder));
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, bytes)?;
    }
    hirsel_durable_publish::durable_publish(stage.path(), &destination)?;
    Ok(())
}

fn merge_small(
    dir: &Path,
    root: &Root,
    signer: &Signer,
    selected: Vec<depot::Listing>,
    bound: u64,
) -> io::Result<Vec<depot::Listing>> {
    let mut output = Vec::new();
    let mut group = Vec::new();
    let mut bytes = 0u64;
    let flush =
        |group: &mut Vec<depot::Listing>, output: &mut Vec<depot::Listing>| -> io::Result<()> {
            if group.len() <= 1 {
                output.append(group);
                return Ok(());
            }
            let mut entries = Vec::new();
            let mut used = SystemTime::UNIX_EPOCH;
            for &(name, _, _) in group.iter() {
                let path = dir.join(depot::pack_path(root, name));
                used = used.max(fs::metadata(&path)?.modified()?);
                let pack = hpack::Pack::signed(
                    fs::read(path)?,
                    &[hpack::Verifier::Ed25519(&signer.builder.public)],
                )
                .ok_or_else(|| io::Error::other("invalid signed pack"))?;
                if !depot::valid_entries(&pack) {
                    return Err(io::Error::other("invalid travel kind in depot pack"));
                }
                for at in 0..pack.rows() {
                    let row = pack.row(at);
                    let body = pack
                        .entry(at)
                        .ok_or_else(|| io::Error::other("invalid pack entry"))?;
                    entries.push(upload::put(
                        row.kind,
                        ContentHash(row.name),
                        pack.origin(at),
                        hirsel_store::packs::Entry::Packed(body),
                    ));
                }
            }
            let (bytes, merged) = signer.pack(entries)?;
            if merged.1 > group.iter().map(|r| r.1).sum::<u64>() {
                output.append(group);
                return Ok(());
            }
            let path = dir.join(depot::pack_path(root, merged.0));
            fs::write(&path, bytes)?;
            fs::File::open(&path)?.set_modified(used)?;
            for (name, _, _) in group.drain(..) {
                if name != merged.0 {
                    fs::remove_file(dir.join(depot::pack_path(root, name)))?;
                }
            }
            output.push(merged);
            Ok(())
        };
    for row in selected {
        if bytes.saturating_add(row.1) > bound {
            flush(&mut group, &mut output)?;
            bytes = 0;
        }
        bytes = bytes.saturating_add(row.1);
        group.push(row);
    }
    flush(&mut group, &mut output)?;
    Ok(output)
}

impl Signer {
    pub(super) fn catalog_pack(&self, rows: &[depot::Listing]) -> io::Result<Vec<u8>> {
        let puts = rows
            .iter()
            .map(|&(name, len, at)| {
                let body = [len.to_le_bytes(), at.to_le_bytes()].concat();
                upload::put(
                    kind::DEPOT,
                    ContentHash(name),
                    hpack::LOCAL,
                    upload::owned(body),
                )
            })
            .collect();
        self.pack(puts).map(|p| p.0)
    }
}
