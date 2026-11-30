//! The prefix writer: lock, journal, stage, verify, publish and recover.
//!
//! Commit is one same-filesystem `renameat` of `current`. Everything before it
//! is discarded by recovery and everything after it is completed by recovery,
//! decided by comparing the durable intent with the actual `current` link.
use crate::{
    ArchiveLimits, Code, Digest, Effect, Failure, Member, MemberKind, Plan, Result, Tag,
    fsx::{self, fs},
    install::{
        Active, History, Owner, PathPolicy, PathStatus, RECEIPT, Receipt, ReceiptPath, STATE,
        display_path, forbidden_prefix, unknown, valid_hex, validate_receipt,
    },
    inventory::{self, DIRECTORY as INVENTORIES},
    path,
    tree::{check_contents, remove_inventory, smoke, walk},
};
use rustix::{
    fd::{AsFd, OwnedFd},
    fs::{
        AtFlags, FileType, FlockOperation, Mode, OFlags, RenameFlags, flock, openat, renameat_with,
        statat, symlinkat,
    },
    io::Errno,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::File,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

const PENDING: &str = "pending.json";
const OWNER: &str = "owner.json";
const HISTORY: &str = "history.json";
const PUBLIC: &str = "../current/hirsel";

/// A named point in the transaction. Tests stop or fail the writer here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barrier {
    Journal,
    Extract,
    Receipt,
    Publish,
    Commit,
    Sync,
    History,
    Path,
}

impl Barrier {
    pub const ALL: [Self; 8] = [
        Self::Journal,
        Self::Extract,
        Self::Receipt,
        Self::Publish,
        Self::Commit,
        Self::Sync,
        Self::History,
        Self::Path,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Journal => "journal",
            Self::Extract => "extract",
            Self::Receipt => "receipt",
            Self::Publish => "publish",
            Self::Commit => "commit",
            Self::Sync => "sync",
            Self::History => "history",
            Self::Path => "path",
        }
    }
}

/// Observation points of one transaction. `before` failing stands for the
/// step's own operation failing with that error.
pub trait Hooks {
    fn before(&self, _barrier: Barrier) -> io::Result<()> {
        Ok(())
    }
    fn after(&self, _barrier: Barrier) {}
}

impl Hooks for () {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Operation {
    Install,
    Upgrade,
    Uninstall,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pending {
    v: u8,
    install_id: String,
    operation: Operation,
    target: String,
    version: Option<String>,
    archive_sha256: Option<Digest>,
    old: Option<String>,
    new: Option<String>,
    stage: Option<String>,
    link: Option<String>,
    reuse: bool,
    inventory_sha256: Option<Digest>,
    path: Option<PathPolicy>,
}

pub struct Request<'a> {
    pub plan: &'a Plan,
    pub archive: &'a mut File,
    pub installed_by: &'static str,
    /// PATH policy of a fresh install. Upgrades inherit the ledger.
    pub path: PathPolicy,
    /// The active receipt the plan was made against; `None` plans a fresh install.
    pub expect: Option<&'a Receipt>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Current,
    Installed,
    Upgraded(Tag),
    Downgraded(Tag),
}

pub struct Applied {
    pub change: Change,
    pub recovered: Option<Recovery>,
    pub notes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Recovery {
    RolledBack,
    Completed(Tag),
}

pub struct Removed {
    pub kept: Vec<PathBuf>,
    pub notes: Vec<String>,
}

enum Occupancy {
    Fresh(Option<String>),
    Active(Active),
}

/// An exclusively locked installation prefix.
pub struct Locked {
    prefix: PathBuf,
    dir: OwnedFd,
    state: OwnedFd,
    _lock: Option<OwnedFd>,
    target: String,
}

impl Locked {
    /// Open and lock `prefix`. `create` admits an absent or empty prefix for
    /// a fresh install; otherwise an absent prefix returns `None`.
    pub fn open(prefix: &Path, target: &str, create: bool) -> Result<Option<Self>> {
        let (prefix, parent) = physical(prefix)?;
        let name = prefix
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| Failure::input("prefix", "install prefix must be UTF-8"))?;
        let dir = match fsx::owned_dir(&parent, name, create.then_some(0o755))? {
            Some(dir) => dir,
            None => return Ok(None),
        };
        let state = match fsx::owned_dir(&dir, STATE, None)? {
            Some(state) => state,
            None if !fsx::entries(&dir)?.is_empty() => return Err(nonempty(&prefix)),
            None if !create => return Ok(None),
            None => fsx::owned_dir(&dir, STATE, Some(0o700))?.expect("created state"),
        };
        let lock = openat(
            &state,
            "lock",
            OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )
        .map_err(fs("open install lock"))?;
        match flock(&lock, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(Errno::WOULDBLOCK) => {
                return Err(Failure::new(
                    Code::Busy,
                    format!("another installer is changing {}", display_path(&prefix)),
                ));
            }
            Err(error) => return Err(Failure::filesystem("lock install prefix", error.into())),
        }
        Ok(Some(Self {
            prefix,
            dir,
            state,
            _lock: Some(lock),
            target: target.into(),
        }))
    }

    pub fn prefix(&self) -> &Path {
        &self.prefix
    }

    /// Classify `prefix` without locking, recovering or writing. `Ok(None)`
    /// means a fresh install is admissible there.
    pub fn inspect(prefix: &Path, target: &str) -> Result<(PathBuf, Option<Active>)> {
        let (physical, parent) = physical(prefix)?;
        let name = physical
            .file_name()
            .and_then(OsStr::to_str)
            .ok_or_else(|| Failure::input("prefix", "install prefix must be UTF-8"))?;
        let Some(dir) = fsx::owned_dir(&parent, name, None)? else {
            return Ok((physical, None));
        };
        let Some(state) = fsx::owned_dir(&dir, STATE, None)? else {
            if !fsx::entries(&dir)?.is_empty() {
                return Err(nonempty(&physical));
            }
            return Ok((physical, None));
        };
        let view = Self {
            prefix: physical,
            dir,
            state,
            _lock: None,
            target: target.into(),
        };
        let active = view.active()?;
        Ok((view.prefix, active))
    }

    /// Complete or roll back an interrupted transaction.
    pub fn recover(&self, hooks: &dyn Hooks) -> Result<Option<Recovery>> {
        let Some(pending) = fsx::read_record::<Pending>(&self.state, PENDING)? else {
            return Ok(None);
        };
        if pending.v != 1 || pending.target != self.target {
            return Err(Failure::new(
                Code::StaleInstall,
                "unrecognized installer journal",
            ));
        }
        if pending.operation == Operation::Uninstall {
            self.remove_all(
                &pending.install_id,
                pending.path == Some(PathPolicy::NoModify),
                hooks,
            )?;
            return Ok(Some(Recovery::RolledBack));
        }
        let current = fsx::link(&self.dir, "current")?;
        let as_path = |value: &Option<String>| value.as_ref().map(PathBuf::from);
        if current == as_path(&pending.old) {
            self.discard(&pending)?;
            Ok(Some(Recovery::RolledBack))
        } else if current == as_path(&pending.new) {
            self.finish(&pending, hooks)?;
            let version = pending.version.as_deref().expect("journaled version");
            Ok(Some(Recovery::Completed(version.parse()?)))
        } else {
            Err(Failure::new(
                Code::StaleInstall,
                "the active generation changed outside the installer journal",
            ))
        }
    }

    /// The active managed installation, or `None` for an admissible fresh prefix.
    pub fn active(&self) -> Result<Option<Active>> {
        Ok(match self.classify()? {
            Occupancy::Fresh(_) => None,
            Occupancy::Active(active) => Some(active),
        })
    }

    fn classify(&self) -> Result<Occupancy> {
        let owner = fsx::read_record::<Owner>(&self.state, OWNER)?;
        let current = fsx::link(&self.dir, "current")?;
        let Some(owner) = owner else {
            if fsx::entries(&self.dir)?
                .iter()
                .any(|(name, _)| name != STATE)
                || fsx::entries(&self.state)?
                    .iter()
                    .any(|(name, _)| name != "lock")
            {
                return Err(nonempty(&self.prefix));
            }
            return Ok(Occupancy::Fresh(None));
        };
        if owner.v != 1 || !valid_hex(&owner.install_id, 32) {
            return Err(unknown(
                &self.prefix,
                "invalid installer owner record".into(),
            ));
        }
        let Some(current) = current else {
            const MANAGED: [&str; 5] = [STATE, "versions", "bin", "env", "env.fish"];
            if fsx::entries(&self.dir)?
                .iter()
                .any(|(name, _)| !MANAGED.iter().any(|managed| name == *managed))
            {
                return Err(nonempty(&self.prefix));
            }
            return Ok(Occupancy::Fresh(Some(owner.install_id)));
        };
        let bad = |detail: &str| unknown(&self.prefix, detail.into());
        let version = current
            .strip_prefix("versions")
            .ok()
            .and_then(Path::to_str)
            .filter(|name| !name.contains('/'))
            .ok_or_else(|| bad("current is not one relative versions/<version> link"))?;
        let tag: Tag = version
            .parse()
            .map_err(|_| bad("current names an invalid version"))?;
        if tag.version().to_string() != version {
            return Err(bad("current names a noncanonical version"));
        }
        if fsx::link(&self.dir, "bin/hirsel")?.as_deref() != Some(Path::new(PUBLIC)) {
            return Err(bad("public link is not ../current/hirsel"));
        }
        let tree = self
            .generation(version)?
            .ok_or_else(|| bad("active generation is missing"))?;
        let receipt = fsx::read_record::<Receipt>(&tree, RECEIPT)?
            .ok_or_else(|| bad("active generation has no receipt"))?;
        validate_receipt(
            &receipt,
            &owner.install_id,
            &self.prefix,
            version,
            &self.target,
        )
        .map_err(|detail| unknown(&self.prefix, detail))?;
        let history = self.history(&owner.install_id)?;
        if history
            .tags
            .get(&tag.canonical())
            .is_some_and(|seen| *seen != receipt.archive_sha256)
        {
            return Err(Failure::integrity(
                "active receipt disagrees with install tag history",
            ));
        }
        Ok(Occupancy::Active(Active {
            prefix: self.prefix.clone(),
            receipt,
            tag,
            history: history.tags,
        }))
    }

    fn generation(&self, version: &str) -> Result<Option<OwnedFd>> {
        let Some(versions) = fsx::owned_dir(&self.dir, "versions", None)? else {
            return Ok(None);
        };
        fsx::owned_dir(&versions, version, None)
    }

    fn history(&self, install_id: &str) -> Result<History> {
        let history = fsx::read_record::<History>(&self.state, HISTORY)?.unwrap_or(History {
            v: 1,
            install_id: install_id.into(),
            previous: None,
            tags: BTreeMap::new(),
            inventory_sha256: BTreeMap::new(),
        });
        if history.v != 1
            || history.install_id != install_id
            || history.tags.keys().ne(history.inventory_sha256.keys())
            || history
                .previous
                .as_ref()
                .is_some_and(|tag| Tag::try_from(tag.clone()).is_err())
            || history
                .tags
                .keys()
                .any(|key| Tag::try_from(key.clone()).is_err())
        {
            return Err(Failure::integrity("invalid install tag history"));
        }
        Ok(history)
    }

    /// Install `plan` as the active generation.
    pub fn apply(&self, request: Request<'_>, hooks: &dyn Hooks) -> Result<Applied> {
        let recovered = self.recover(hooks)?;
        let plan = request.plan;
        if plan.target != self.target {
            return Err(Failure::input("target", "plan is for a different host"));
        }
        let occupancy = self.classify()?;
        let stale = || {
            Failure::new(
                Code::StaleInstall,
                format!(
                    "{} changed since the upgrade was planned",
                    display_path(&self.prefix)
                ),
            )
        };
        // A recovered commit can already be the planned result.
        let recovered_plan = |active: &Active| {
            recovered.is_some()
                && active.tag == plan.selected
                && active.receipt.archive_sha256 == plan.sha256
        };
        let (install_id, old, receipt_path, operation) = match (&occupancy, request.expect) {
            (Occupancy::Active(active), expected)
                if expected == Some(&active.receipt) || recovered_plan(active) =>
            {
                (
                    active.receipt.install_id.clone(),
                    Some(active.tag.clone()),
                    active.receipt.path,
                    Operation::Upgrade,
                )
            }
            (Occupancy::Fresh(owner), None) => {
                let status = match request.path {
                    PathPolicy::Manage => PathStatus::Pending,
                    PathPolicy::NoModify => PathStatus::Skipped,
                    PathPolicy::Preserve => PathStatus::Preexisting,
                };
                let id = match owner {
                    Some(id) => id.clone(),
                    None => {
                        let id = fsx::random_hex()?;
                        fsx::write_record(
                            &self.state,
                            OWNER,
                            &Owner {
                                v: 1,
                                install_id: id.clone(),
                            },
                        )?;
                        id
                    }
                };
                (
                    id,
                    None,
                    ReceiptPath {
                        policy: request.path,
                        status,
                    },
                    Operation::Install,
                )
            }
            _ => return Err(stale()),
        };
        if old.as_ref() == Some(&plan.selected) {
            return Ok(Applied {
                change: Change::Current,
                recovered,
                notes: Vec::new(),
            });
        }
        let history = self.history(&install_id)?;
        if history
            .tags
            .get(&plan.selected.canonical())
            .is_some_and(|seen| *seen != plan.sha256)
        {
            return Err(Failure::integrity(format!(
                "archive checksum changed for {}",
                plan.selected.canonical()
            )));
        }
        let version = plan.selected.version().to_string();
        let reuse = self.generation(&version)?.is_some();
        let nonce = fsx::random_hex()?;
        let mut pending = Pending {
            v: 1,
            install_id: install_id.clone(),
            operation,
            target: self.target.clone(),
            version: Some(version.clone()),
            archive_sha256: Some(plan.sha256),
            old: old
                .as_ref()
                .map(|tag| format!("versions/{}", tag.version())),
            new: Some(format!("versions/{version}")),
            stage: Some(format!("stage-{nonce}")),
            link: Some(format!("current-{nonce}")),
            reuse,
            inventory_sha256: None,
            path: (operation == Operation::Install).then_some(request.path),
        };
        let receipt = Receipt {
            v: 1,
            product: "hirsel".into(),
            install_id,
            method: "standalone".into(),
            installed_by: request.installed_by.into(),
            version: version.clone(),
            target: self.target.clone(),
            archive_sha256: plan.sha256,
            prefix: self.prefix.clone(),
            path: receipt_path,
        };
        step(hooks, Barrier::Journal, || {
            fsx::write_record(&self.state, PENDING, &pending)
        })?;
        if let Err(error) = self.stage_and_publish(&mut pending, &receipt, request.archive, hooks) {
            let _ = self.discard(&pending);
            return Err(error);
        }
        let link = pending.link.as_deref().expect("journaled link");
        let committed = step(hooks, Barrier::Commit, || {
            symlinkat(pending.new.as_deref().expect("journaled"), &self.dir, link)
                .map_err(fs("create current link"))?;
            renameat_with(&self.dir, link, &self.dir, "current", RenameFlags::empty())
                .map_err(fs("activate generation"))
        });
        if let Err(error) = committed {
            return Err(match fsx::link(&self.dir, "current") {
                Ok(current) if current.as_deref() == pending.new.as_deref().map(Path::new) => {
                    error.with_effect(Effect::Committed)
                }
                Ok(_) => {
                    let _ = self.discard(&pending);
                    error
                }
                Err(_) => error.with_effect(Effect::Unknown),
            });
        }
        let after = step(hooks, Barrier::Sync, || {
            fsx::sync(&self.dir).map_err(fs("sync install prefix"))
        })
        .and_then(|()| self.finish(&pending, hooks));
        let notes = after.map_err(|error| error.with_effect(Effect::Committed))?;
        let change = match old {
            None => Change::Installed,
            Some(old) if plan.selected.cmp_precedence(&old).is_lt() => Change::Downgraded(old),
            Some(old) => Change::Upgraded(old),
        };
        Ok(Applied {
            change,
            recovered,
            notes,
        })
    }

    fn stage_and_publish(
        &self,
        pending: &mut Pending,
        receipt: &Receipt,
        archive: &mut File,
        hooks: &dyn Hooks,
    ) -> Result<()> {
        let version = pending.version.clone().expect("journaled version");
        if pending.reuse {
            let tree = self
                .generation(&version)?
                .expect("checked retained generation");
            self.verify_retained(&tree, receipt, pending, archive, hooks)?;
            return smoke(
                &self.prefix.join("versions").join(&version),
                &version,
                &self.target,
            );
        }
        let stage = pending.stage.clone().expect("journaled stage");
        let (tree, members) = self.extract_stage(pending, archive, hooks)?;
        let mut bytes = serde_json::to_vec(receipt).expect("receipt serializes");
        bytes.push(b'\n');
        create_exclusive(&tree, RECEIPT, &bytes)?;
        let staged = self.prefix.join(STATE).join(&stage);
        smoke(&staged, &version, &self.target)?;
        step(hooks, Barrier::Receipt, || fsx::sync_tree(&tree))?;
        self.record_inventory(pending, &members)?;
        let versions =
            fsx::owned_dir(&self.dir, "versions", Some(0o755))?.expect("created versions");
        step(hooks, Barrier::Publish, || {
            renameat_with(
                &self.state,
                stage.as_str(),
                &versions,
                version.as_str(),
                RenameFlags::NOREPLACE,
            )
            .map_err(|error| match error {
                Errno::EXIST | Errno::NOTEMPTY => Failure::new(
                    Code::StaleInstall,
                    format!("versions/{version} appeared during installation"),
                ),
                error => Failure::filesystem("publish generation", error.into()),
            })
        })?;
        fsx::sync(&versions).map_err(fs("sync versions directory"))?;
        fsx::sync(&self.state).map_err(fs("sync installer state"))
    }

    fn extract_stage(
        &self,
        pending: &Pending,
        archive: &mut File,
        hooks: &dyn Hooks,
    ) -> Result<(OwnedFd, Vec<Member>)> {
        let stage = pending.stage.as_deref().expect("journaled stage");
        let digest = pending.archive_sha256.expect("journaled archive");
        let members = step(hooks, Barrier::Extract, || {
            crate::extract(
                archive,
                digest,
                &self.state,
                OsStr::new(stage),
                ArchiveLimits::default(),
            )
        })?;
        let tree = fsx::open_dir(&self.state, stage).map_err(fs("open extraction stage"))?;
        check_contents(&tree, &members)?;
        Ok((tree, members))
    }

    /// Bind the admitted bytes in the journal before publishing a generation.
    fn record_inventory(&self, pending: &mut Pending, members: &[Member]) -> Result<()> {
        let archive = pending.archive_sha256.expect("journaled archive");
        pending.inventory_sha256 = Some(inventory::write(&self.state, archive, members)?);
        fsx::write_record(&self.state, PENDING, &*pending)
    }

    fn remember_inventory(&self, pending: &Pending, tag: &Tag) -> Result<()> {
        let archive = pending.archive_sha256.expect("journaled archive");
        let digest = pending
            .inventory_sha256
            .ok_or_else(|| Failure::integrity("installer journal has no inventory digest"))?;
        let mut history = self.history(&pending.install_id)?;
        let key = tag.canonical();
        if history
            .tags
            .get(&key)
            .is_some_and(|known| *known != archive)
            || history
                .inventory_sha256
                .get(&key)
                .is_some_and(|known| *known != digest)
        {
            return Err(Failure::integrity(format!(
                "recorded archive or inventory changed for {key}"
            )));
        }
        inventory::read(&self.state, archive, digest)?;
        history.tags.insert(key.clone(), archive);
        history.inventory_sha256.insert(key, digest);
        if pending.operation == Operation::Upgrade
            && let Some(old) = &pending.old
        {
            let old: Tag = old.trim_start_matches("versions/").parse()?;
            history.previous = Some(old.canonical());
        }
        fsx::write_record(&self.state, HISTORY, &history)
    }

    fn verify_retained(
        &self,
        tree: &OwnedFd,
        receipt: &Receipt,
        pending: &mut Pending,
        archive: &mut File,
        hooks: &dyn Hooks,
    ) -> Result<()> {
        let version = &receipt.version;
        let foreign = || {
            Failure::integrity(format!(
                "versions/{version} is not an intact generation of this installation"
            ))
        };
        let found = fsx::read_record::<Receipt>(tree, RECEIPT)
            .map_err(|_| foreign())?
            .ok_or_else(foreign)?;
        validate_receipt(
            &found,
            &receipt.install_id,
            &self.prefix,
            version,
            &self.target,
        )
        .map_err(|_| foreign())?;
        if found.archive_sha256 != receipt.archive_sha256 {
            return Err(Failure::integrity(format!(
                "archive checksum changed for v{version}"
            )));
        }
        let history = self.history(&receipt.install_id)?;
        let inventory = if let Some(digest) = inventory_digest(&history, &found) {
            crate::verify_archive(archive, receipt.archive_sha256, ArchiveLimits::default())?;
            pending.inventory_sha256 = Some(digest);
            fsx::write_record(&self.state, PENDING, &*pending)?;
            inventory::read(&self.state, found.archive_sha256, digest)?
        } else {
            // A verified directory can survive an interruption before activation.
            // No tag history attests to it yet, so verify it against the archive.
            let (_, inventory) = self.extract_stage(pending, archive, hooks)?;
            self.record_inventory(pending, &inventory)?;
            inventory
        };
        let mut expected: BTreeMap<&Path, &MemberKind> = inventory
            .iter()
            .map(|member| (member.path.as_path(), &member.kind))
            .collect();
        if expected.len() != inventory.len() || expected.contains_key(Path::new(RECEIPT)) {
            return Err(foreign());
        }
        let mut seen = Vec::new();
        walk(tree, Path::new(""), &mut seen)?;
        for (path, kind) in seen {
            if path == Path::new(RECEIPT) {
                continue;
            }
            if expected.remove(path.as_path()) != Some(&kind) {
                return Err(foreign());
            }
        }
        if !expected.is_empty() {
            return Err(foreign());
        }
        Ok(())
    }

    /// Finish bookkeeping after commit. Idempotent.
    fn finish(&self, pending: &Pending, hooks: &dyn Hooks) -> Result<Vec<String>> {
        let new = pending.new.as_deref().expect("journaled generation");
        if pending.operation == Operation::Install {
            let bin = fsx::owned_dir(&self.dir, "bin", Some(0o755))?.expect("created bin");
            match fsx::link(&bin, "hirsel") {
                Ok(None) => {
                    symlinkat(PUBLIC, &bin, "hirsel").map_err(fs("create public link"))?;
                    fsx::sync(&bin).map_err(fs("sync public link"))?;
                }
                Ok(Some(target)) if target == Path::new(PUBLIC) => {}
                _ => {
                    return Err(unknown(
                        &self.prefix,
                        "bin/hirsel is not the managed link".into(),
                    ));
                }
            }
        }
        let public = statat(&self.dir, "bin/hirsel", AtFlags::empty())
            .map_err(fs("read back public link"))?;
        let staged = statat(
            &self.dir,
            format!("{new}/hirsel").as_str(),
            AtFlags::empty(),
        )
        .map_err(fs("read back active executable"))?;
        if (public.st_dev, public.st_ino) != (staged.st_dev, staged.st_ino) {
            return Err(Failure::new(
                Code::Filesystem,
                "the public link does not name the installed executable",
            ));
        }
        step(hooks, Barrier::History, || {
            let version = pending.version.as_deref().expect("journaled version");
            self.remember_inventory(pending, &version.parse()?)
        })?;
        let notes = step(hooks, Barrier::Path, || {
            path::reconcile(&self.dir, &self.state, &self.prefix, pending.path)
        })?;
        self.discard(pending)?;
        Ok(notes)
    }

    /// Remove this transaction's own partial outputs and its journal.
    fn discard(&self, pending: &Pending) -> Result<()> {
        if let Some(stage) = &pending.stage {
            fsx::remove_tree(&self.state, OsStr::new(stage))?;
        }
        if let Some(link) = &pending.link {
            if fsx::link(&self.dir, link)?.is_some() {
                fsx::remove(&self.dir, link)?;
            }
        }
        fsx::remove(&self.state, PENDING)?;
        fsx::sync(&self.state).map_err(fs("sync installer state"))
    }

    /// Remove the installation: public link, `current`, owned generations,
    /// owned PATH edits and records. Changed or unknown files stay.
    /// `None` means nothing was installed. A rerun completes an interrupted removal.
    pub fn uninstall(&self, keep_startup: bool, hooks: &dyn Hooks) -> Result<Option<Removed>> {
        if let Some(pending) = fsx::read_record::<Pending>(&self.state, PENDING)?
            .filter(|pending| pending.operation == Operation::Uninstall)
        {
            let keep = pending.path == Some(PathPolicy::NoModify);
            return self.remove_all(&pending.install_id, keep, hooks).map(Some);
        }
        self.recover(hooks)?;
        let install_id = match self.classify()? {
            Occupancy::Active(active) => active.receipt.install_id,
            Occupancy::Fresh(Some(id)) => id,
            Occupancy::Fresh(None) => return Ok(None),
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
            path: keep_startup.then_some(PathPolicy::NoModify),
        };
        step(hooks, Barrier::Journal, || {
            fsx::write_record(&self.state, PENDING, &pending)
        })?;
        self.remove_all(&install_id, keep_startup, hooks).map(Some)
    }

    fn remove_all(
        &self,
        install_id: &str,
        keep_startup: bool,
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
            for (name, kind) in fsx::entries(&versions)? {
                let path = Path::new("versions").join(&name);
                let owned = (kind == FileType::Directory)
                    .then(|| fsx::open_dir(&versions, &name).ok())
                    .flatten()
                    .and_then(|tree| fsx::read_record::<Receipt>(&tree, RECEIPT).ok().flatten())
                    .filter(|receipt| receipt.install_id == install_id);
                let Some(receipt) = owned else {
                    kept.push(path);
                    continue;
                };
                let Some(digest) = inventory_digest(&history, &receipt) else {
                    kept.push(path);
                    continue;
                };
                let inventory = inventory::read(&self.state, receipt.archive_sha256, digest)?;
                let tree = fsx::open_dir(&versions, &name).map_err(fs("open generation"))?;
                remove_inventory(&tree, &path, &inventory, &mut kept)?;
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
            path::remove(&self.dir, &self.state, keep_startup)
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

fn inventory_digest(history: &History, receipt: &Receipt) -> Option<Digest> {
    inventory_digest_for(
        history,
        &format!("v{}", receipt.version),
        receipt.archive_sha256,
    )
}

fn inventory_digest_for(history: &History, tag: &str, archive: Digest) -> Option<Digest> {
    if history.tags.get(tag) != Some(&archive) {
        return None;
    }
    history.inventory_sha256.get(tag).copied()
}

fn step<T>(hooks: &dyn Hooks, barrier: Barrier, run: impl FnOnce() -> Result<T>) -> Result<T> {
    hooks
        .before(barrier)
        .map_err(|error| Failure::filesystem(barrier.name(), error))?;
    let value = run()?;
    hooks.after(barrier);
    Ok(value)
}

fn nonempty(prefix: &Path) -> Failure {
    Failure {
        next: vec![format!(
            "curl -fsSL https://hirsel.ai/install.sh | env HIRSEL_INSTALL_DIR={} sh",
            crate::install::shell_quote(&display_path(&prefix.with_file_name(format!(
                "{}-hirsel",
                prefix.file_name().and_then(OsStr::to_str).unwrap_or("new")
            ))))
        )],
        ..Failure::new(
            Code::UnownedPrefix,
            format!(
                "{} is not empty and has no Hirsel installer records",
                display_path(prefix)
            ),
        )
    }
}

/// Resolve the trusted parent once and bind the physical prefix below it.
fn physical(prefix: &Path) -> Result<(PathBuf, OwnedFd)> {
    let invalid = |detail: &str| Failure::input("prefix", detail.to_owned());
    if !prefix.is_absolute()
        || prefix
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(invalid(
            "install prefix must be an absolute path without . or ..",
        ));
    }
    let name = prefix
        .file_name()
        .ok_or_else(|| invalid("install prefix has no name"))?;
    let parent = prefix
        .parent()
        .ok_or_else(|| invalid("install prefix has no parent"))?
        .canonicalize()
        .map_err(|error| Failure::filesystem("resolve install prefix parent", error))?;
    let physical = parent.join(name);
    if forbidden_prefix(&physical) {
        return Err(invalid(
            "install prefix is reserved, contains a colon or control byte, or is HOME",
        ));
    }
    let fd = rustix::fs::open(&parent, fsx::DIR, Mode::empty())
        .map_err(fs("open install prefix parent"))?;
    Ok((physical, fd))
}

fn create_exclusive(dir: &impl AsFd, name: &str, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let fd = openat(
        dir,
        name,
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o644),
    )
    .map_err(fs("create install receipt"))?;
    File::from(fd)
        .write_all(bytes)
        .map_err(|error| Failure::filesystem("write install receipt", error))
}
