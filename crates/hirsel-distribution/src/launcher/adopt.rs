//! Move a prefix written by the retired `current`-link installer onto the
//! launcher layout. The owner record changes first, so an interrupted move
//! resumes here. Replacing the public link is the commit point.
use crate::{
    Failure, Locked, Owner, Result, Tag, fsx,
    install::{STATE, valid_hex},
    transaction::unusable,
};
use rustix::{fd::OwnedFd, fs::Mode, io::Errno};
use std::{ffi::OsStr, path::Path};

/// Target of the retired public link.
pub(super) const OLD_PUBLIC: &str = "../current/hirsel";
const OWNER: &str = "owner.json";

/// The active version of an old-layout prefix. `None` leaves the prefix to
/// the launcher's own ownership check.
pub(super) fn active(home: &Path) -> Result<Option<Tag>> {
    let dir = match rustix::fs::open(home, fsx::DIR, Mode::empty()) {
        Ok(dir) => dir,
        Err(Errno::NOENT) => return Ok(None),
        Err(error) => return Err(Failure::filesystem("inspect install prefix", error.into())),
    };
    fsx::check_owned(&dir, "install prefix")?;
    let Some(state) = fsx::owned_dir(&dir, STATE, None)? else {
        if fsx::exists(&dir, "current")? {
            return Err(unusable(
                home,
                "predates installer records and cannot move onto the launcher layout",
            ));
        }
        return Ok(None);
    };
    classify(home, &dir, &state)
}

fn classify(home: &Path, dir: &OwnedFd, state: &OwnedFd) -> Result<Option<Tag>> {
    let Some(owner) = fsx::read_record::<Owner>(state, OWNER)? else {
        return Ok(None);
    };
    let old_link = fsx::link(dir, "bin/hirsel")?.as_deref() == Some(Path::new(OLD_PUBLIC));
    if owner.v == 2 && !old_link {
        return Ok(None);
    }
    let refuse = |detail| Err(unusable(home, detail));
    if !matches!(owner.v, 1 | 2) || !valid_hex(&owner.install_id, 32) {
        return refuse("has an invalid installer owner record");
    }
    if fsx::exists(state, "pending.json")? {
        return refuse("has an unfinished installation from the retired installer");
    }
    let version = fsx::link(dir, "current")?;
    let tag = version
        .as_deref()
        .and_then(|link| link.strip_prefix("versions").ok())
        .and_then(Path::to_str)
        .and_then(|name| {
            name.parse::<Tag>()
                .ok()
                .filter(|tag| tag.version().to_string() == name)
        });
    match tag {
        Some(tag) if old_link => Ok(Some(tag)),
        _ => refuse("is not a complete installation of the retired layout"),
    }
}

/// Take ownership for the launcher. The old compiler keeps running through
/// `current` until `ownership::bootstrap` replaces the public link.
pub(super) fn claim(home: &Path) -> Result<()> {
    let locked = Locked::open(home, false)?
        .ok_or_else(|| Failure::new(crate::Code::StaleInstall, "the installation disappeared"))?;
    if classify(locked.prefix(), locked.dir(), locked.state())?.is_none() {
        return Ok(());
    }
    let owner = fsx::read_record::<Owner>(locked.state(), OWNER)?.expect("classified owner");
    fsx::write_record(
        locked.state(),
        OWNER,
        &Owner {
            v: 2,
            install_id: owner.install_id,
        },
    )?;
    fsx::remove(locked.state(), "history.json")
}

/// Whether the public name still routes through `current`.
pub(super) fn routes_through_current(bin: &OwnedFd) -> Result<bool> {
    Ok(fsx::link(bin, "hirsel")?.as_deref() == Some(Path::new(OLD_PUBLIC)))
}

/// Drop the `current` link once nothing public names it.
pub(super) fn unlink_current(locked: &Locked) -> Result<()> {
    let dir = locked.dir();
    if fsx::link(dir, "bin/hirsel")?.as_deref() == Some(Path::new(OLD_PUBLIC)) {
        return Ok(());
    }
    if fsx::link(dir, "current")?.is_some_and(|target| target.starts_with("versions")) {
        fsx::remove(dir, "current")?;
        fsx::sync(dir).map_err(fsx::fs("sync retired current link"))?;
    }
    Ok(())
}

/// Delete the retired generations. Old compilers hold no lease, so only
/// quiesced maintenance calls this.
pub(super) fn remove_versions(locked: &Locked) -> Result<()> {
    unlink_current(locked)?;
    if fsx::exists(locked.dir(), "current")? {
        return Ok(());
    }
    if fsx::owned_dir(locked.dir(), "versions", None)?.is_some() {
        fsx::remove_tree(locked.dir(), OsStr::new("versions"))?;
        fsx::sync(locked.dir()).map_err(fsx::fs("sync removed generations"))?;
    }
    Ok(())
}
