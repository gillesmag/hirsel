//! Explicit, quiesced removal. Hold the generation locks while withdrawing
//! the public name and deleting inventoried members. Leave unknown files.
use super::{generations, ownership};
use crate::{
    Code, Failure, Locked, Owner, Result, fsx,
    install::{RECEIPT, valid_hex},
    inventory, tree,
};
use rustix::fs::Mode;
use std::path::{Path, PathBuf};

pub(crate) struct Removed {
    /// Entries left in place because the installer did not put them there.
    pub kept: Vec<PathBuf>,
    pub notes: Vec<String>,
}

/// `keep_startup` leaves the shell startup files as they are.
pub(crate) fn remove_managed(locked: &Locked, keep_startup: bool) -> Result<Option<Removed>> {
    let state = locked.state();
    if fsx::read_record::<Owner>(state, "owner.json")?.is_none_or(|o| o.v != 2) {
        return Ok(None);
    }
    let owner = generations::owned_id(state)?;
    let generations = generations::list(state)?;
    let mut leases = Vec::new();
    for g in &generations {
        leases.push(
            generations::acquire(state, g.archive, true, false)?.ok_or_else(|| {
                Failure::new(Code::Busy, format!("{} is leased", g.tag.canonical()))
            })?,
        );
    }
    let home = locked.prefix();
    let dir =
        rustix::fs::open(home, fsx::DIR, Mode::empty()).map_err(fsx::fs("open install prefix"))?;
    let mut kept = Vec::new();
    if let Some(bin) = fsx::owned_dir(&dir, "bin", None)?
        && fsx::exists(&bin, "hirsel")?
    {
        ownership::verify(home, &home.join("bin/hirsel"))?;
        fsx::remove(&bin, "hirsel")?;
        fsx::sync(&bin).map_err(fsx::fs("withdraw public launcher"))?;
    }
    fsx::remove_dir(&dir, "bin").map_err(fsx::fs("remove launcher bin"))?;
    super::adopt::remove_versions(locked)?;
    for g in &generations {
        let Some(parent) = generations::parent(home, &g.tag, false)? else {
            continue;
        };
        let name = g.archive.to_string();
        let Some(tree) = fsx::owned_dir(&parent, &name, None)? else {
            continue;
        };
        let base = g.path(home);
        if generations::receipt(&tree, &owner, home, &g.tag, g.archive).is_err() {
            kept.push(base);
            continue;
        }
        let members = inventory::read(state, g.archive, g.inventory)?;
        tree::remove_inventory(&tree, &base, &members, &mut kept)?;
        fsx::remove(&tree, RECEIPT)?;
        fsx::remove_dir(&parent, &name).map_err(fsx::fs("remove toolchain generation"))?;
        fsx::sync(&parent).map_err(fsx::fs("sync removed generation"))?;
    }
    if let Some(trees) = fsx::owned_dir(&dir, "toolchains", None)? {
        for g in &generations {
            let tag = g.tag.canonical();
            if let Some(parent) = fsx::owned_dir(&trees, &tag, None)? {
                fsx::remove_dir(&parent, crate::host::HOST).map_err(fsx::fs("remove host tree"))?;
                fsx::remove_dir(&trees, &tag).map_err(fsx::fs("remove tag tree"))?;
            }
        }
        fsx::remove_dir(&dir, "toolchains").map_err(fsx::fs("remove generation directory"))?;
    }
    // Retire generation records before lease files so a retry can acquire
    // every lease still named by history.
    for g in &generations {
        fsx::remove(
            state,
            format!(
                "generation-{}.json",
                crate::Digest::of(g.tag.canonical().as_bytes())
            ),
        )?;
    }
    fsx::sync(state).map_err(fsx::fs("retire generation history"))?;
    let notes = crate::path::remove(&dir, state, home, keep_startup)?;
    clean_records(state, home, &mut kept)?;
    fsx::remove(state, "owner.json")?;
    fsx::sync(state)
        .and_then(|()| fsx::sync(&dir))
        .map_err(fsx::fs("sync removed installation"))?;
    Ok(Some(Removed { kept, notes }))
}

fn clean_records(state: &rustix::fd::OwnedFd, home: &Path, kept: &mut Vec<PathBuf>) -> Result<()> {
    for (dir, suffix) in [("archives", ""), (inventory::DIRECTORY, ".json")] {
        if let Some(files) = fsx::owned_dir(state, dir, None)? {
            for (name, _) in fsx::entries(&files)? {
                if name
                    .to_str()
                    .and_then(|n| n.strip_suffix(suffix))
                    .is_some_and(|n| valid_hex(n, 64))
                {
                    fsx::remove(&files, &name)?;
                }
            }
            fsx::remove_dir(state, dir).map_err(fsx::fs("remove manager cache directory"))?;
        }
    }
    for (name, _) in fsx::entries(state)? {
        let text = name.to_str().unwrap_or("");
        let hashed = [
            ("tag-", ".json"),
            ("record-", ".tag"),
            ("record-", ".json"),
            ("pointer-", ".json"),
            ("override-", ".json"),
            ("lease-", ""),
            ("keep-", ""),
            ("launcher-", ""),
        ]
        .into_iter()
        .any(|(prefix, suffix)| {
            text.strip_prefix(prefix)
                .and_then(|t| t.strip_suffix(suffix))
                .is_some_and(|t| valid_hex(t, 64))
        });
        if matches!(text, "collecting-generation" | "staging-generation") {
            fsx::remove_tree(state, &name)?;
        } else if hashed || matches!(text, "default.json" | "release-keys.json") {
            fsx::remove(state, &name)?;
        } else if !matches!(text, "owner.json" | "lock") {
            kept.push(home.join(crate::install::STATE).join(name));
        }
    }
    Ok(())
}
