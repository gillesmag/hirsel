//! Enrollment of the receipt-less layout published by the original installer.
use super::{
    Barrier, Hooks, Locked, OWNER, Operation, PENDING, PUBLIC, Pending, RECEIPT, STATE, fs, fsx,
    path, physical, step,
};
use crate::{
    Code, Digest, Effect, Failure, Member, Owner, PathPolicy, PathStatus, Receipt, ReceiptPath,
    Result, Tag,
    install::{BuildRecord, display_path, install_command, valid_hex},
    tree::{InventoryMode, inventory_differences},
};
use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, FileType, RenameFlags, fstat, renameat_with, statat},
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const RECEIPT_TEMP: &str = "enrollment-receipt";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Legacy {
    pub tag: Tag,
    device: u64,
    inode: u64,
}

impl Legacy {
    fn current(&self) -> String {
        format!("versions/{}", self.tag.version())
    }

    pub fn verify(&self, prefix: &Path, members: &[Member]) -> Result<()> {
        let (physical, parent) = physical(prefix)?;
        if physical != prefix {
            return Err(stale());
        }
        let dir = fsx::owned_dir(&parent, &prefix_name(prefix)?, None)?.ok_or_else(stale)?;
        let (_, tree) = layout(&dir, Some(self), true)?;
        let has_receipt = fsx::exists(&tree, RECEIPT)?;
        verify_members(&tree, members, has_receipt)
    }
}

pub(super) fn probe(dir: &OwnedFd) -> Result<Legacy> {
    layout(dir, None, false).map(|(legacy, _)| legacy)
}

fn layout(
    dir: &OwnedFd,
    expected: Option<&Legacy>,
    receipt_allowed: bool,
) -> Result<(Legacy, OwnedFd)> {
    let invalid = |detail: &str| Failure::new(Code::UnownedPrefix, detail);
    let current =
        fsx::link(dir, "current")?.ok_or_else(|| invalid("legacy current link is missing"))?;
    let version = current
        .strip_prefix("versions")
        .ok()
        .and_then(Path::to_str)
        .ok_or_else(|| invalid("legacy current is not a versions/<version> link"))?;
    let tag: Tag = version
        .parse()
        .map_err(|_| invalid("legacy current has an invalid version"))?;
    let canonical = format!("versions/{}", tag.version());
    check_link(dir, "current", &canonical)?;
    let bin = fsx::owned_dir(dir, "bin", None)?.ok_or_else(|| invalid("legacy bin is missing"))?;
    for (name, _) in fsx::entries(&bin)? {
        if name != "hirsel" {
            return Err(Failure::new(
                Code::UnownedPrefix,
                format!(
                    "unexpected legacy entry bin/{}",
                    display_path(Path::new(&name))
                ),
            ));
        }
    }
    check_link(&bin, "hirsel", PUBLIC)?;
    let versions = fsx::owned_dir(dir, "versions", None)?
        .ok_or_else(|| invalid("legacy versions directory is missing"))?;
    let tree = fsx::owned_dir(&versions, version, None)?
        .ok_or_else(|| invalid("legacy active generation is missing"))?;
    let stat = fstat(&tree).map_err(fs("inspect legacy generation"))?;
    let legacy = Legacy {
        tag,
        device: stat.st_dev as u64,
        inode: stat.st_ino as u64,
    };
    if expected.is_some_and(|expected| expected != &legacy) {
        return Err(stale());
    }
    if !receipt_allowed && fsx::exists(&tree, RECEIPT)? {
        return Err(invalid("reserved install-receipt.json already exists"));
    }
    check_regular(&tree, "hirsel", true)?;
    check_regular(&tree, "hirsel-core-toolchain.json", false)?;
    let build = fsx::read_record::<BuildRecord>(&tree, "hirsel-build.json")?
        .filter(|build| valid_hex(&build.commit, 40));
    if build.is_none() {
        return Err(invalid(
            "legacy hirsel-build.json lacks release build metadata",
        ));
    }
    // The v0 installer always writes env, and writes env.fish for fish.
    // They remain user-owned. Enrollment never claims their bytes or rc edits.
    check_regular(dir, "env", false)?;
    if fsx::exists(dir, "env.fish")? {
        check_regular(dir, "env.fish", false)?;
    }
    for (name, kind) in fsx::entries(dir)? {
        if name != "current" && kind == FileType::Symlink {
            return Err(Failure::new(
                Code::UnownedPrefix,
                format!("unexpected legacy link {}", display_path(Path::new(&name))),
            ));
        }
    }
    Ok((legacy, tree))
}

fn check_link(dir: &OwnedFd, name: &str, target: &str) -> Result<()> {
    let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(fs("inspect legacy link"))?;
    if stat.st_uid != rustix::process::geteuid().as_raw()
        || fsx::link(dir, name)?.as_deref().map(Path::as_os_str)
            != Some(Path::new(target).as_os_str())
    {
        return Err(Failure::new(
            Code::UnownedPrefix,
            format!("unexpected legacy {name} link or owner"),
        ));
    }
    Ok(())
}

fn check_regular(dir: &OwnedFd, name: &str, executable: bool) -> Result<()> {
    let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(fs("inspect legacy file"))?;
    let mode = stat.st_mode as u32;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
        || stat.st_uid != rustix::process::geteuid().as_raw()
        || stat.st_nlink != 1
        || mode & 0o022 != 0
        || (executable && mode & 0o100 == 0)
    {
        return Err(Failure::new(
            Code::UnownedPrefix,
            format!("unexpected legacy {name} type, owner or permissions"),
        ));
    }
    Ok(())
}

fn prefix_name(prefix: &Path) -> Result<&str> {
    prefix
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Failure::input("prefix", "install prefix must be UTF-8"))
}

fn verify_members(tree: &OwnedFd, members: &[Member], has_receipt: bool) -> Result<()> {
    let differences = inventory_differences(tree, members, InventoryMode::Legacy, has_receipt)?;
    if let Some(path) = differences.first() {
        return Err(Failure::integrity(format!(
            "legacy generation differs from the verified release at {}",
            display_path(path)
        )));
    }
    Ok(())
}

impl Locked {
    /// Publish an initialized state directory with its already-held lock.
    /// A foreign directory appearing at the same name always wins.
    pub(crate) fn open_enrollment(
        prefix: &Path,
        target: &str,
        legacy: &Legacy,
        archive: Digest,
        hooks: &dyn Hooks,
    ) -> Result<Self> {
        let (prefix, parent) = physical(prefix)?;
        let dir = fsx::owned_dir(&parent, prefix_name(&prefix)?, None)?.ok_or_else(stale)?;
        if let Some(state) = fsx::owned_dir(&dir, STATE, None)? {
            let lock = Self::lock_state(&state, &prefix, false)?;
            return Ok(Self {
                prefix,
                dir,
                state,
                _lock: Some(lock),
                target: target.into(),
            });
        }
        layout(&dir, Some(legacy), false)?;
        let install_id = fsx::random_hex()?;
        let pending = Pending {
            v: 1,
            install_id: install_id.clone(),
            operation: Operation::Enroll,
            target: target.into(),
            version: Some(legacy.tag.version().to_string()),
            archive_sha256: Some(archive),
            old: Some(legacy.current()),
            new: None,
            stage: None,
            link: None,
            reuse: false,
            inventory_sha256: None,
            path: Some(PathPolicy::Preserve),
            legacy: Some(legacy.clone()),
        };
        let (state, lock) = step(hooks, Barrier::Journal, || {
            let scratch = tempfile::Builder::new()
                .prefix(".enroll-state-")
                .tempdir_in(&prefix)
                .map_err(fsx::io_failure("create private enrollment state"))?;
            let name = scratch.path().file_name().expect("named enrollment state");
            let state = fsx::open_dir(&dir, name).map_err(fs("open private enrollment state"))?;
            let lock = Self::lock_state(&state, &prefix, true)?;
            fsx::write_record(&state, OWNER, &Owner { v: 1, install_id })?;
            fsx::write_record(&state, PENDING, &pending)?;
            renameat_with(&dir, name, &dir, STATE, RenameFlags::NOREPLACE).map_err(|error| {
                match error {
                    rustix::io::Errno::EXIST | rustix::io::Errno::NOTEMPTY => stale(),
                    error => Failure::filesystem("publish enrollment state", error.into()),
                }
            })?;
            fsx::sync(&dir).map_err(fs("sync enrollment state publication"))?;
            Ok((state, lock))
        })?;
        Ok(Self {
            prefix,
            dir,
            state,
            _lock: Some(lock),
            target: target.into(),
        })
    }

    pub(crate) fn enroll(
        &self,
        legacy: &Legacy,
        archive: Digest,
        members: &[Member],
        hooks: &dyn Hooks,
    ) -> Result<Receipt> {
        let pending = fsx::read_record::<Pending>(&self.state, PENDING)?;
        let mut pending = match pending {
            Some(pending) if pending.operation == Operation::Enroll => pending,
            Some(_) => return Err(stale()),
            None => return self.enrolled_receipt(legacy, archive),
        };
        self.check_enrollment(&pending, legacy, archive)?;
        if self.recover_enrollment(&pending)?.is_some() {
            return self.enrolled_receipt(legacy, archive);
        }
        let (_, tree) = layout(&self.dir, Some(legacy), false)?;
        verify_members(&tree, members, false)?;
        self.record_inventory(&mut pending, members)?;
        let receipt = Receipt {
            v: 1,
            product: "hirsel".into(),
            install_id: pending.install_id.clone(),
            method: "standalone".into(),
            installed_by: "install.sh".into(),
            version: legacy.tag.version().to_string(),
            target: self.target.clone(),
            archive_sha256: archive,
            prefix: self.prefix.clone(),
            path: ReceiptPath {
                policy: PathPolicy::Preserve,
                status: PathStatus::Preexisting,
            },
        };
        step(hooks, Barrier::Receipt, || {
            fsx::write_record(&self.state, RECEIPT_TEMP, &receipt)
        })?;
        step(hooks, Barrier::Commit, || {
            renameat_with(
                &self.state,
                RECEIPT_TEMP,
                &tree,
                RECEIPT,
                RenameFlags::NOREPLACE,
            )
            .map_err(fs("publish legacy receipt"))
        })?;
        step(hooks, Barrier::Sync, || {
            fsx::sync(&tree).map_err(fs("sync legacy receipt"))?;
            fsx::sync(&self.state).map_err(fs("sync legacy receipt publication"))
        })
        .and_then(|()| self.finish_enrollment(&pending, &legacy.tag, &receipt))
        .map_err(|error| error.with_effect(Effect::Committed))?;
        Ok(receipt)
    }

    fn enrolled_receipt(&self, legacy: &Legacy, archive: Digest) -> Result<Receipt> {
        layout(&self.dir, Some(legacy), true)?;
        self.active()?
            .filter(|active| {
                active.tag == legacy.tag
                    && active.receipt.archive_sha256 == archive
                    && active.receipt.path.policy == PathPolicy::Preserve
            })
            .map(|active| active.receipt)
            .ok_or_else(stale)
    }

    pub(super) fn check_enrollment(
        &self,
        pending: &Pending,
        legacy: &Legacy,
        archive: Digest,
    ) -> Result<()> {
        let owner = fsx::read_record::<Owner>(&self.state, OWNER)?;
        if pending.v != 1
            || pending.target != self.target
            || pending.operation != Operation::Enroll
            || pending.legacy.as_ref() != Some(legacy)
            || pending.archive_sha256 != Some(archive)
            || pending.old.as_deref() != Some(legacy.current().as_str())
            || pending.version.as_deref() != Some(legacy.tag.version().to_string().as_str())
            || pending.new.is_some()
            || pending.stage.is_some()
            || pending.link.is_some()
            || pending.reuse
            || pending.path != Some(PathPolicy::Preserve)
            || !owner.is_some_and(|owner| {
                owner.v == 1
                    && valid_hex(&owner.install_id, 32)
                    && owner.install_id == pending.install_id
            })
        {
            return Err(stale());
        }
        Ok(())
    }

    pub(super) fn recover_enrollment(&self, pending: &Pending) -> Result<Option<Tag>> {
        let legacy = pending.legacy.as_ref().ok_or_else(stale)?;
        let archive = pending.archive_sha256.ok_or_else(stale)?;
        self.check_enrollment(pending, legacy, archive)?;
        let (_, tree) = layout(&self.dir, Some(legacy), true)?;
        let Some(receipt) = fsx::read_record::<Receipt>(&tree, RECEIPT)? else {
            return Ok(None);
        };
        self.finish_enrollment(pending, &legacy.tag, &receipt)
            .map_err(|error| error.with_effect(Effect::Committed))?;
        Ok(Some(legacy.tag.clone()))
    }

    fn finish_enrollment(&self, pending: &Pending, tag: &Tag, receipt: &Receipt) -> Result<()> {
        crate::install::validate_receipt(
            receipt,
            &pending.install_id,
            &self.prefix,
            &tag.version().to_string(),
            &self.target,
        )
        .map_err(Failure::integrity)?;
        if Some(receipt.archive_sha256) != pending.archive_sha256
            || receipt.path
                != (ReceiptPath {
                    policy: PathPolicy::Preserve,
                    status: PathStatus::Preexisting,
                })
        {
            return Err(stale());
        }
        self.remember_inventory(pending, tag)?;
        path::preserve_existing(&self.state)?;
        self.discard(pending)
    }
}

fn stale() -> Failure {
    Failure::new(
        Code::StaleInstall,
        "legacy installation changed since enrollment was planned",
    )
}

pub(crate) fn with_alternative(prefix: &Path, mut error: Failure) -> Failure {
    let name = prefix
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("new");
    let mut alternative = prefix.with_file_name(format!("{name}-hirsel"));
    for number in 1.. {
        match alternative.symlink_metadata() {
            Ok(_) => alternative = prefix.with_file_name(format!("{name}-hirsel-{number}")),
            Err(_) => break,
        }
    }
    error.next.push(install_command(&alternative));
    error
}
