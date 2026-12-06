//! Publish a complete generation before making it selectable. A directory
//! descriptor identifies the generation for both admission and collection.
use super::catalog;
use crate::{
    ArchiveLimits, Code, Digest, Failure, Locked, Owner, PathPolicy, PathStatus, Plan, Receipt,
    ReceiptPath, Result, Tag, fsx,
    host::HOST,
    install::{RECEIPT, STATE, valid_hex, validate_receipt},
    inventory,
    selection::Release,
    tree,
};
use rustix::{
    fd::OwnedFd,
    fs::{FlockOperation, Mode, OFlags, RenameFlags, flock, openat, renameat_with},
    io::Errno,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs::File,
    io::Seek,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Generation {
    pub tag: Tag,
    pub archive: Digest,
    pub record: Digest,
    pub inventory: Digest,
    compiler_leases: bool,
}

impl Generation {
    pub(super) fn path(&self, home: &Path) -> PathBuf {
        home.join("toolchains")
            .join(self.tag.canonical())
            .join(HOST)
            .join(self.archive.to_string())
    }
}

fn key(tag: &Tag) -> String {
    format!("generation-{}.json", Digest::of(tag.canonical().as_bytes()))
}

pub(super) fn owned_id(state: &OwnedFd) -> Result<String> {
    match fsx::read_record::<Owner>(state, "owner.json")? {
        Some(owner) if owner.v == 2 && valid_hex(&owner.install_id, 32) => Ok(owner.install_id),
        _ => Err(Failure::integrity("invalid manager owner record")),
    }
}

pub(super) fn parent(home: &Path, tag: &Tag, create: bool) -> Result<Option<OwnedFd>> {
    let mut dir =
        rustix::fs::open(home, fsx::DIR, Mode::empty()).map_err(fsx::fs("open manager home"))?;
    for name in ["toolchains", &tag.canonical(), HOST] {
        let Some(child) = fsx::owned_dir(&dir, name, create.then_some(0o755))? else {
            return Ok(None);
        };
        if create {
            fsx::sync(&dir).map_err(fsx::fs("sync generation ancestor"))?;
        }
        dir = child;
    }
    Ok(Some(dir))
}

/// A read-only empty file carries the lease through exec without granting a
/// directory handle to children. Its name and inode survive generation GC.
pub(super) fn acquire(
    state: &OwnedFd,
    archive: Digest,
    exclusive: bool,
    create: bool,
) -> Result<Option<OwnedFd>> {
    let name = format!("lease-{archive}");
    let mut flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    if create {
        flags |= OFlags::CREATE;
    }
    let fd = openat(state, name.as_str(), flags, Mode::from_raw_mode(0o400))
        .map_err(fsx::fs("open generation lease"))?;
    fsx::check_owned(&fd, "generation lease")?;
    let stat = rustix::fs::fstat(&fd).map_err(fsx::fs("inspect generation lease"))?;
    if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::RegularFile
        || stat.st_nlink != 1
        || stat.st_size != 0
    {
        return Err(Failure::integrity("invalid generation lease file"));
    }
    let how = if exclusive {
        FlockOperation::NonBlockingLockExclusive
    } else {
        FlockOperation::NonBlockingLockShared
    };
    match flock(&fd, how) {
        Ok(()) => Ok(Some(fd)),
        Err(Errno::WOULDBLOCK) => Ok(None),
        Err(error) => Err(Failure::filesystem("lock generation", error.into())),
    }
}

pub(super) fn receipt(
    dir: &OwnedFd,
    owner: &str,
    home: &Path,
    tag: &Tag,
    archive: Digest,
) -> Result<Receipt> {
    let receipt = fsx::read_record::<Receipt>(dir, RECEIPT)?
        .ok_or_else(|| Failure::integrity("generation has no receipt"))?;
    validate_receipt(&receipt, owner, home, &tag.version().to_string(), HOST)
        .map_err(Failure::integrity)?;
    if receipt.archive_sha256 != archive {
        return Err(Failure::integrity(
            "generation receipt differs from signed archive",
        ));
    }
    Ok(receipt)
}

pub(super) fn lease(
    home: &Path,
    state: Option<&OwnedFd>,
    release: &Release,
) -> Result<Option<OwnedFd>> {
    let Some(state) = state else { return Ok(None) };
    let Some(generation) = fsx::read_record::<Generation>(state, &key(&release.tag))? else {
        return Ok(None);
    };
    if generation.tag != release.tag
        || !catalog::same_release(state, release, generation.record)?
        || generation.archive != release.archive
    {
        return Err(Failure::integrity(
            "generation history differs from signed release",
        ));
    }
    let lease = acquire(state, release.archive, false, false)?
        .ok_or_else(|| Failure::new(Code::Busy, "generation is being collected"))?;
    let Some(parent) = parent(home, &release.tag, false)? else {
        return Ok(None);
    };
    let name = release.archive.to_string();
    let Some(dir) = fsx::owned_dir(&parent, &name, None)? else {
        return Ok(None);
    };
    receipt(&dir, &owned_id(state)?, home, &release.tag, release.archive)?;
    Ok(Some(lease))
}

fn managed(executable: &Path) -> Result<Option<(&Path, &Path, Generation, OwnedFd)>> {
    let Some(root) = executable.parent() else {
        return Ok(None);
    };
    let Some(host) = root.parent() else {
        return Ok(None);
    };
    let Some(tag_dir) = host.parent() else {
        return Ok(None);
    };
    let Some(generations) = tag_dir.parent() else {
        return Ok(None);
    };
    if executable.file_name() != Some(OsStr::new("hirsel"))
        || generations.file_name() != Some(OsStr::new("toolchains"))
        || host.file_name() != Some(OsStr::new(HOST))
    {
        return Ok(None);
    }
    let Some(home) = generations.parent() else {
        return Ok(None);
    };
    let Some(state) = super::state(home)? else {
        return Ok(None);
    };
    let tag: Tag = tag_dir
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| Failure::integrity("invalid generation tag"))?
        .parse()?;
    let generation = fsx::read_record::<Generation>(&state, &key(&tag))?
        .ok_or_else(|| Failure::integrity("missing generation history"))?;
    if generation.path(home) != root {
        return Err(Failure::integrity(
            "physical compiler differs from generation history",
        ));
    }
    Ok(Some((home, root, generation, state)))
}

pub(crate) fn observed(executable: &Path, version: &str, target: &str) -> Result<Option<Receipt>> {
    let Some((home, root, generation, state)) = managed(executable)? else {
        return Ok(None);
    };
    let dir = rustix::fs::open(root, fsx::DIR, Mode::empty())
        .map_err(fsx::fs("open managed compiler"))?;
    let r = receipt(
        &dir,
        &owned_id(&state)?,
        home,
        &generation.tag,
        generation.archive,
    )?;
    if r.version != version || r.target != target {
        return Err(Failure::integrity(
            "running build differs from generation receipt",
        ));
    }
    Ok(Some(r))
}

/// A managed compiler that starts through a physical path takes its own
/// lease. The public launcher covers the interval between selection and main.
pub fn compiler_lease(executable: &Path) -> Result<Option<OwnedFd>> {
    let Some((home, root, generation, state)) = managed(executable)? else {
        return Ok(None);
    };
    let lease = acquire(&state, generation.archive, false, false)?
        .ok_or_else(|| Failure::new(Code::Busy, "generation is being collected"))?;
    let dir = rustix::fs::open(root, fsx::DIR, Mode::empty())
        .map_err(fsx::fs("reopen leased generation"))?;
    receipt(
        &dir,
        &owned_id(&state)?,
        home,
        &generation.tag,
        generation.archive,
    )?;
    rustix::io::fcntl_setfd(&lease, rustix::io::FdFlags::empty())
        .map_err(fsx::fs("inherit compiler generation lease"))?;
    Ok(Some(lease))
}

fn missing(release: &Release) -> Failure {
    Failure::new(
        Code::ReleaseMissing,
        format!(
            "{} is unavailable for {HOST} in the verified local store; use hirsel toolchain install {}",
            release.tag.canonical(),
            release.tag.canonical()
        ),
    )
}

pub(super) fn plan(release: &Release) -> Plan {
    Plan {
        selected: release.tag.clone(),
        target: HOST.into(),
        asset: release.tag.asset(HOST),
        sha256: release.archive,
    }
}

/// Extra constraints and byte sources for one admission. Every source ends
/// in the same digest check, extraction and publication.
#[derive(Default)]
pub(super) struct Admission<'a> {
    pub offline: bool,
    /// An untrusted compressed archive supplied by the caller.
    pub archive: Option<&'a Path>,
    pub checksum: Option<Digest>,
    /// Require build provenance, with an optional credential for its lookup.
    pub provenance: Option<Option<&'a str>>,
    pub export: Option<&'a Path>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Reuse {
    Installed,
    Archive,
    Store,
    None,
}

impl Reuse {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Installed => "installed",
            Self::Archive => "archive",
            Self::Store => "store",
            Self::None => "none",
        }
    }
}

pub(super) fn ensure(
    home: &Path,
    release: &Release,
    offline: bool,
    authority: &super::Authority<'_>,
) -> Result<OwnedFd> {
    let admission = Admission {
        offline,
        ..Admission::default()
    };
    admit(home, release, &admission, authority).map(|(lease, _)| lease)
}

/// The caller's file is copied while it is hashed. Later steps read the copy.
fn supplied(path: &Path, release: &Release) -> Result<File> {
    let refused = |mut failure: Failure| {
        if failure.code == Code::IntegrityFailure {
            failure.field = Some("archive");
        }
        failure
    };
    let input = File::open(path).map_err(fsx::io_failure("open supplied archive"))?;
    let metadata = input
        .metadata()
        .map_err(fsx::io_failure("inspect supplied archive"))?;
    if !metadata.is_file() {
        return Err(Failure::input("archive", "expected a regular file"));
    }
    let name = release.tag.asset(HOST);
    if metadata.len() != release.size {
        return Err(refused(Failure::integrity(format!(
            "supplied {name} has {} bytes; the signed archive has {}",
            metadata.len(),
            release.size
        ))));
    }
    let mut copy =
        tempfile::tempfile().map_err(fsx::io_failure("create anonymous archive scratch"))?;
    let digest =
        crate::transport::stream(input, None, release.size, &name, &mut copy).map_err(refused)?;
    if digest != release.archive {
        return Err(refused(Failure::integrity(format!(
            "supplied {name} differs from the signed archive digest"
        ))));
    }
    Ok(copy)
}

pub(super) fn admit(
    home: &Path,
    release: &Release,
    admission: &Admission<'_>,
    authority: &super::Authority<'_>,
) -> Result<(OwnedFd, Reuse)> {
    if admission.checksum.is_some_and(|d| d != release.archive) {
        return Err(Failure {
            field: Some("checksum"),
            ..Failure::integrity(format!(
                "the signed {} has digest {}, not the required checksum",
                release.tag.asset(HOST),
                release.archive
            ))
        });
    }
    if admission
        .export
        .is_some_and(|p| p.symlink_metadata().is_ok())
    {
        return Err(Failure::input(
            "export-archive",
            "the export destination already exists",
        ));
    }
    // Provenance and export read the compressed bytes of an installed tree too.
    let bytes = admission.provenance.is_some() || admission.export.is_some();
    if !bytes && let Some(dir) = lease(home, super::state(home)?.as_ref(), release)? {
        return Ok((dir, Reuse::Installed));
    }
    let plan = plan(release);
    let state = super::state(home)?;
    let cache = state
        .as_ref()
        .map(|dir| fsx::owned_dir(dir, "archives", None))
        .transpose()?
        .flatten();
    let name = release.archive.to_string();
    let cached = cache
        .as_ref()
        .map(|dir| fsx::open_owned_file(dir, &name))
        .transpose()?
        .flatten();
    let (mut archive, source) = match (admission.archive, cached) {
        (Some(path), _) => (supplied(path, release)?, Reuse::Archive),
        (None, Some(mut file)) => {
            if bytes {
                // Extraction checks this digest only for a tree it publishes.
                let digest = crate::transport::stream(
                    &mut file,
                    None,
                    release.size,
                    &plan.asset,
                    std::io::sink(),
                )?;
                if digest != release.archive {
                    return Err(Failure::integrity(
                        "retained archive differs from the signed archive digest",
                    ));
                }
            }
            (file, Reuse::Store)
        }
        (None, None) if admission.offline => return Err(missing(release)),
        (None, None) => {
            let mut file = tempfile::tempfile()
                .map_err(fsx::io_failure("create anonymous archive scratch"))?;
            let mut limits = ArchiveLimits::default();
            limits.compressed = limits.compressed.min(release.size);
            authority.assets.download_to(&plan, limits, &mut file)?;
            (file, Reuse::None)
        }
    };
    if archive
        .metadata()
        .map_err(fsx::io_failure("inspect archive size"))?
        .len()
        != release.size
    {
        return Err(Failure::integrity(
            "archive length differs from signed host size",
        ));
    }
    let locked = super::lock(home, true)?.expect("created manager home");
    let installed = lease(home, Some(locked.state()), release)?;
    if !bytes && let Some(dir) = installed {
        return Ok((dir, Reuse::Installed));
    }
    catalog::recheck(&locked, authority, release)?;
    let cache =
        fsx::owned_dir(locked.state(), "archives", Some(0o700))?.expect("created archive cache");
    if source != Reuse::Store {
        archive
            .rewind()
            .map_err(fsx::io_failure("rewind verified archive"))?;
        fsx::write_file(&cache, &name, 0o600, |output| {
            std::io::copy(&mut archive, output).map_err(fsx::io_failure("retain verified archive"))
        })?;
        collect_archives(&cache)?;
    }
    if let Some(token) = admission.provenance {
        let retained = locked.prefix().join(STATE).join("archives").join(&name);
        authority.provenance.verify(&retained, release, token)?;
    }
    let reuse = if installed.is_some() {
        Reuse::Installed
    } else {
        source
    };
    let dir = match installed {
        Some(dir) => dir,
        None => {
            publish(&locked, release, &mut archive, authority.hooks)?;
            lease(home, Some(locked.state()), release)?.ok_or_else(|| missing(release))?
        }
    };
    if let Some(path) = admission.export {
        let mut retained = fsx::open_owned_file(&cache, &name)?.ok_or_else(|| missing(release))?;
        let mut output = File::options()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(fsx::io_failure("create exported archive"))?;
        std::io::copy(&mut retained, &mut output)
            .and_then(|_| output.sync_all())
            .map_err(fsx::io_failure("write exported archive"))?;
    }
    Ok((dir, reuse))
}

fn publish(
    locked: &Locked,
    release: &Release,
    archive: &mut File,
    hooks: &dyn crate::Hooks,
) -> Result<()> {
    let state = locked.state();
    let owner = owned_id(state)?;
    // This reserved stage is used only under the prefix writer lock. A dead
    // writer may have left it at any point before the publication rename.
    let stage = OsStr::new("staging-generation");
    fsx::remove_tree(state, stage)?;
    hooks
        .before(crate::Barrier::Extract)
        .map_err(fsx::io_failure("extract"))?;
    let members = crate::extract(
        archive,
        release.archive,
        state,
        stage,
        ArchiveLimits::default(),
    )?;
    let dir = fsx::open_dir(state, stage).map_err(fsx::fs("open staged generation"))?;
    tree::check_contents(&dir, &members)?;
    let build = fsx::read_record::<crate::install::BuildRecord>(&dir, "hirsel-build.json")?
        .ok_or_else(|| Failure::integrity("missing build identity"))?;
    if build.commit != release.commit {
        return Err(Failure::integrity(
            "build commit differs from signed release",
        ));
    }

    hooks.after(crate::Barrier::Extract);
    let version = release.tag.version().to_string();
    tree::smoke(&locked.prefix().join(STATE).join(stage), &version, HOST)?;
    let receipt = Receipt {
        v: 1,
        product: "hirsel".into(),
        install_id: owner,
        method: "standalone".into(),
        installed_by: "hirsel toolchain".into(),
        version,
        target: HOST.into(),
        archive_sha256: release.archive,
        prefix: locked.prefix().into(),
        path: ReceiptPath {
            policy: PathPolicy::NoModify,
            status: PathStatus::Skipped,
        },
    };
    fsx::write_record(&dir, RECEIPT, &receipt)?;
    fsx::sync_tree(&dir)?;
    let digest = inventory::write(state, release.archive, &members)?;
    #[derive(Deserialize)]
    struct Capabilities {
        generation_lease: Option<u8>,
    }
    let compiler_leases = fsx::read_record::<Capabilities>(&dir, "hirsel-build.json")?
        .is_some_and(|c| c.generation_lease == Some(1));
    let generation = Generation {
        compiler_leases,
        tag: release.tag.clone(),
        archive: release.archive,
        record: release.record,
        inventory: digest,
    };
    catalog::remember(locked, &release.tag, release.record, &release.envelope)?;
    let _lease = acquire(state, release.archive, false, true)?
        .ok_or_else(|| Failure::new(Code::Busy, "generation is being collected"))?;
    fsx::write_record(state, &key(&release.tag), &generation)?;
    let parent = parent(locked.prefix(), &release.tag, true)?.expect("created host directory");
    hooks
        .before(crate::Barrier::Publish)
        .map_err(fsx::io_failure("publish"))?;
    #[expect(
        clippy::disallowed_methods,
        reason = "durable_publish_new by hand between descriptors: the generation is synced when staged, both parents below"
    )]
    renameat_with(
        state,
        stage,
        &parent,
        release.archive.to_string().as_str(),
        RenameFlags::NOREPLACE,
    )
    .map_err(fsx::fs("publish toolchain generation"))?;
    hooks.after(crate::Barrier::Publish);
    fsx::sync(&parent)
        .and_then(|_| fsx::sync(state))
        .map_err(fsx::fs("sync generation publication"))
}

pub(super) fn verify_retained(locked: &Locked, release: &Release) -> Result<()> {
    let state = locked.state();
    let generation = fsx::read_record::<Generation>(state, &key(&release.tag))?
        .ok_or_else(|| missing(release))?;
    if generation.archive != release.archive
        || generation.tag != release.tag
        || !catalog::same_release(state, release, generation.record)?
    {
        return Err(Failure::integrity(
            "retained generation differs from signed decision",
        ));
    }
    let parent = parent(locked.prefix(), &release.tag, false)?.ok_or_else(|| missing(release))?;
    let dir = fsx::owned_dir(&parent, &release.archive.to_string(), None)?
        .ok_or_else(|| missing(release))?;
    receipt(
        &dir,
        &owned_id(state)?,
        locked.prefix(),
        &release.tag,
        release.archive,
    )?;
    let members = inventory::read(state, generation.archive, generation.inventory)?;
    if let Some(path) = tree::inventory_differences(&dir, &members, true)?.first() {
        return Err(Failure::integrity(format!(
            "retained {} differs from the signed archive at {}",
            release.tag.canonical(),
            path.display()
        )));
    }
    // A previous writer may have died just after the publication rename.
    // Make that directory entry durable before committing the default.
    fsx::sync(&parent).map_err(fsx::fs("sync retained generation"))
}

pub(super) fn keep(locked: &Locked, release: &Release, keep: bool) -> Result<()> {
    let state = locked.state();
    let generation = fsx::read_record::<Generation>(state, &key(&release.tag))?;
    let digest = match generation {
        Some(generation) if catalog::same_release(state, release, generation.record)? => {
            generation.record
        }
        _ => release.record,
    };
    let name = format!("keep-{digest}");
    if keep {
        fsx::write_record(state, &name, &digest)
    } else {
        fsx::remove(locked.state(), &name)?;
        fsx::sync(locked.state()).map_err(fsx::fs("sync retention change"))
    }
}

pub(super) fn list(state: &OwnedFd) -> Result<Vec<Generation>> {
    let mut generations = Vec::new();
    for (name, _) in fsx::entries(state)? {
        if let Some(name) = name
            .to_str()
            .filter(|name| name.starts_with("generation-") && name.ends_with(".json"))
            && let Some(generation) = fsx::read_record::<Generation>(state, name)?
        {
            if key(&generation.tag) != name {
                return Err(Failure::integrity("generation history key mismatch"));
            }
            generations.push(generation);
        }
    }
    Ok(generations)
}

// Compressed archives can be downloaded again by their signed identity.
// Keep the most recent seven days within one maximum-size archive budget.
fn collect_archives(dir: &OwnedFd) -> Result<()> {
    let mut files = Vec::new();
    for (name, _) in fsx::entries(dir)? {
        let Some(name) = name.to_str() else { continue };
        if !valid_hex(name, 64) {
            continue;
        }
        let Some(file) = fsx::open_owned_file(dir, name)? else {
            continue;
        };
        let metadata = file
            .metadata()
            .map_err(fsx::io_failure("inspect cached archive"))?;
        files.push((
            metadata
                .modified()
                .map_err(fsx::io_failure("inspect archive age"))?,
            name.to_owned(),
            metadata.len(),
        ));
    }
    files.sort_unstable_by(|a, b| b.cmp(a));
    let mut retained = 0u64;
    for (mtime, name, size) in files {
        let age = mtime.elapsed().unwrap_or_default();
        if age.as_secs() > 7 * 86400
            || size > ArchiveLimits::default().compressed.saturating_sub(retained)
        {
            fsx::remove(dir, &name)?;
        } else {
            retained += size;
        }
    }
    fsx::sync(dir).map_err(fsx::fs("sync archive collection"))
}

pub(super) fn collect(locked: &Locked, dry: bool, quiesced: bool) -> Result<()> {
    let state = locked.state();
    let default = super::default_release(Some(state))?;
    if !dry && let Some(cache) = fsx::owned_dir(state, "archives", None)? {
        collect_archives(&cache)?;
    }
    if !dry {
        fsx::remove_tree(state, OsStr::new("collecting-generation"))?;
        fsx::remove_tree(state, OsStr::new("staging-generation"))?;
    }
    for generation in list(state)? {
        let path = generation.path(locked.prefix());
        let Some(parent) = parent(locked.prefix(), &generation.tag, false)? else {
            continue;
        };
        let name = generation.archive.to_string();
        let Some(tree) = fsx::owned_dir(&parent, &name, None)? else {
            continue;
        };
        let exclusive = acquire(state, generation.archive, true, false)?;
        let matches = |digest| {
            catalog::same_cached_release(state, &generation.tag, generation.record, digest)
        };
        let reason = if default
            .as_ref()
            .map(|d| matches(d.record))
            .transpose()?
            .unwrap_or(false)
        {
            "default"
        } else if quiesced
            && default
                .as_ref()
                .and_then(|d| d.previous)
                .map(matches)
                .transpose()?
                .unwrap_or(false)
        {
            "previous"
        } else if fsx::exists(state, format!("keep-{}", generation.record))? {
            "keep"
        } else if exclusive.is_none() {
            "leased"
        } else if !quiesced && !generation.compiler_leases {
            "physical launches require quiescence"
        } else {
            "eligible"
        };
        println!("{} {reason}", path.display());
        if dry || reason != "eligible" {
            continue;
        }
        let receipt = receipt(
            &tree,
            &owned_id(state)?,
            locked.prefix(),
            &generation.tag,
            generation.archive,
        )?;
        let members = inventory::read(state, generation.archive, generation.inventory)?;
        if let Some(changed) = tree::inventory_differences(&tree, &members, true)?.first() {
            return Err(Failure::integrity(format!(
                "{} differs from its inventory at {}",
                path.display(),
                changed.display()
            )));
        }
        // A process that opens the old path cannot start while we hold the
        // exclusive lease. A crash after rename leaves only private garbage.
        let trash = OsStr::new("collecting-generation");
        fsx::remove_tree(state, trash)?;
        #[expect(
            clippy::disallowed_methods,
            reason = "a withdrawal, not a publication: the generation moves to private trash; both parents are synced below"
        )]
        renameat_with(
            &parent,
            receipt.archive_sha256.to_string().as_str(),
            state,
            trash,
            RenameFlags::NOREPLACE,
        )
        .map_err(fsx::fs("withdraw collected generation"))?;
        fsx::sync(&parent)
            .and_then(|_| fsx::sync(state))
            .map_err(fsx::fs("sync collection"))?;
        fsx::remove_tree(state, trash)?;
    }
    Ok(())
}
