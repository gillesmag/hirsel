use super::{
    Barrier, HISTORY, History, Hooks, INVENTORIES, Locked, OWNER, Occupancy, Operation, PENDING,
    PUBLIC, PathPolicy, Pending, RECEIPT, Receipt, STATE, fs, fsx, inventory_digest, path, step,
    validate_receipt,
};
use crate::{
    Code, Digest, Result, Tag, inventory,
    tree::{inventory_differences, remove_inventory},
};
use rustix::{fd::OwnedFd, fs::fstat};
use std::path::{Path, PathBuf};

pub struct Removed {
    pub kept: Vec<PathBuf>,
    pub notes: Vec<String>,
}

#[derive(Default)]
pub struct Pruned {
    pub removed: Vec<PathBuf>,
    pub kept: Vec<PathBuf>,
}

impl Locked {
    /// Remove intact older generations only. Keep the active and previous tags.
    pub fn prune(&self, hooks: &dyn Hooks) -> Result<Pruned> {
        self.recover(hooks)?;
        let mut result = Pruned::default();
        let Occupancy::Active(active) = self.classify()? else {
            return Ok(result);
        };
        let history = self.history(&active.receipt.install_id)?;
        let versions = fsx::owned_dir(&self.dir, "versions", None)?.expect("active versions");
        for (name, _) in fsx::entries(&versions)? {
            let base = Path::new("versions").join(&name);
            let Some(version) = name.to_str() else {
                result.kept.push(self.prefix.join(base));
                continue;
            };
            let tag = format!("v{version}");
            if version == active.receipt.version || history.previous.as_deref() == Some(&tag) {
                continue;
            }
            let Some((tree, receipt, digest)) = self.owned_generation(&versions, version, &history)
            else {
                result.kept.push(self.prefix.join(base));
                continue;
            };
            let inventory = match inventory::read(&self.state, receipt.archive_sha256, digest) {
                Ok(inventory) => inventory,
                Err(error)
                    if matches!(error.code, Code::IntegrityFailure | Code::UnownedPrefix) =>
                {
                    result.kept.push(
                        self.prefix
                            .join(STATE)
                            .join(INVENTORIES)
                            .join(format!("{}.json", receipt.archive_sha256)),
                    );
                    result.kept.push(self.prefix.join(base));
                    continue;
                }
                Err(error) => return Err(error),
            };
            let mode = history.inventory_mode(version);
            let differences = inventory_differences(&tree, &inventory, mode, true)?;
            if !differences.is_empty() {
                result.kept.extend(
                    differences
                        .into_iter()
                        .map(|path| self.prefix.join(&base).join(path)),
                );
                continue;
            }

            let mut kept = Vec::new();
            remove_inventory(&tree, &base, &inventory, mode, &mut kept)?;
            if kept.is_empty() {
                fsx::remove(&tree, RECEIPT)?;
                if fsx::remove_dir(&versions, &name).map_err(fs("remove generation"))? {
                    result.removed.push(self.prefix.join(&base));
                } else {
                    kept.push(base);
                }
            }
            result
                .kept
                .extend(kept.into_iter().map(|path| self.prefix.join(path)));
        }
        fsx::sync(&versions).map_err(fs("sync versions directory"))?;
        Ok(result)
    }

    fn owned_generation(
        &self,
        versions: &OwnedFd,
        version: &str,
        history: &History,
    ) -> Option<(OwnedFd, Receipt, Digest)> {
        let tag: Tag = version.parse().ok()?;
        if tag.version().to_string() != version {
            return None;
        }
        let tree = fsx::owned_dir(versions, version, None).ok()??;
        let device = fstat(&self.dir).ok()?.st_dev;
        if fstat(versions).ok()?.st_dev != device || fstat(&tree).ok()?.st_dev != device {
            return None;
        }
        let receipt = fsx::read_record::<Receipt>(&tree, RECEIPT).ok()??;
        validate_receipt(
            &receipt,
            &history.install_id,
            &self.prefix,
            version,
            &self.target,
        )
        .ok()?;
        let digest = inventory_digest(history, &receipt)?;
        Some((tree, receipt, digest))
    }

    /// Remove the installation: public link, `current`, owned generations,
    /// owned PATH edits and records. Changed or unknown files stay.
    /// `None` means nothing was installed. A rerun completes an interrupted removal.
    pub fn uninstall(&self, keep_startup: bool, hooks: &dyn Hooks) -> Result<Option<Removed>> {
        if let Some(pending) = fsx::read_record::<Pending>(&self.state, PENDING)?
            .filter(|pending| pending.operation == Operation::Uninstall)
        {
            return self
                .remove_all(&pending.install_id, pending.path, hooks)
                .map(Some);
        }
        self.recover(hooks)?;
        let (install_id, preserve_legacy) = match self.classify()? {
            Occupancy::Active(active) => (
                active.receipt.install_id,
                active.receipt.path.policy == PathPolicy::Preserve,
            ),
            Occupancy::Fresh(Some(id)) => (id, false),
            Occupancy::Fresh(None) => return Ok(None),
        };
        let path = if preserve_legacy {
            Some(PathPolicy::Preserve)
        } else {
            keep_startup.then_some(PathPolicy::NoModify)
        };
        let pending = Pending {
            v: 1,
            install_id: install_id.clone(),
            operation: Operation::Uninstall,
            target: self.target.clone(),
            version: None,
            archive_sha256: None,
            old: None,
            new: None,
            stage: None,
            link: None,
            reuse: false,
            inventory_sha256: None,
            path,
            legacy: None,
        };
        step(hooks, Barrier::Journal, || {
            fsx::write_record(&self.state, PENDING, &pending)
        })?;
        self.remove_all(&install_id, path, hooks).map(Some)
    }

    fn remove_all(
        &self,
        install_id: &str,
        policy: Option<PathPolicy>,
        hooks: &dyn Hooks,
    ) -> Result<Removed> {
        let mut kept = Vec::new();
        if let Some(bin) = fsx::owned_dir(&self.dir, "bin", None)? {
            if fsx::link(&bin, "hirsel")?.as_deref() == Some(Path::new(PUBLIC)) {
                fsx::remove(&bin, "hirsel")?;
            }
            drop(bin);
            if !fsx::remove_dir(&self.dir, "bin").map_err(fs("remove bin"))? {
                kept.push(PathBuf::from("bin"));
            }
        }
        if fsx::link(&self.dir, "current")?.is_some_and(|target| target.starts_with("versions")) {
            step(hooks, Barrier::Commit, || fsx::remove(&self.dir, "current"))?;
        }
        let history = self.history(install_id)?;
        if let Some(versions) = fsx::owned_dir(&self.dir, "versions", None)? {
            for (name, _) in fsx::entries(&versions)? {
                let path = Path::new("versions").join(&name);
                let Some((tree, receipt, digest)) = name
                    .to_str()
                    .and_then(|version| self.owned_generation(&versions, version, &history))
                else {
                    kept.push(path);
                    continue;
                };
                let inventory = match inventory::read(&self.state, receipt.archive_sha256, digest) {
                    Ok(inventory) => inventory,
                    Err(error)
                        if matches!(error.code, Code::IntegrityFailure | Code::UnownedPrefix) =>
                    {
                        kept.push(path);
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                let mode = history.inventory_mode(&receipt.version);
                remove_inventory(&tree, &path, &inventory, mode, &mut kept)?;
                fsx::remove(&tree, RECEIPT)?;
                drop(tree);
                if !fsx::remove_dir(&versions, &name).map_err(fs("remove generation"))? {
                    kept.push(path);
                }
            }
            drop(versions);
            fsx::remove_dir(&self.dir, "versions").map_err(fs("remove versions"))?;
        }
        let notes = step(hooks, Barrier::Path, || {
            path::remove(&self.dir, &self.state, &self.prefix, policy)
        })?;
        if let Some(inventories) = fsx::owned_dir(&self.state, INVENTORIES, None)? {
            for (name, _) in fsx::entries(&inventories)? {
                fsx::remove(&inventories, &name)?;
            }
            drop(inventories);
            fsx::remove_dir(&self.state, INVENTORIES).map_err(fs("remove inventories"))?;
        }
        for record in [HISTORY, OWNER, PENDING] {
            fsx::remove(&self.state, record)?;
        }
        fsx::sync(&self.state).map_err(fs("sync installer state"))?;
        kept.dedup();
        Ok(Removed {
            kept: kept
                .into_iter()
                .map(|path| self.prefix.join(path))
                .collect(),
            notes,
        })
    }
}
