//! Each public link names one immutable launcher image in private state. The
//! digest in the link is the install receipt and changes in the same rename.
use crate::{Code, Digest, Failure, Locked, Result, fsx, install::STATE, selection::Release, tree};
use rustix::{
    fd::OwnedFd,
    fs::{Mode, RenameFlags, renameat_with, symlinkat},
};
use std::{os::unix::fs::MetadataExt, path::Path};

fn external() -> Failure {
    Failure::new(
        Code::ExternallyManaged,
        "this launcher is not owned by the standalone installer; update it through its package manager",
    )
}

pub(super) fn public_dir(home: &Path, create: bool) -> Result<OwnedFd> {
    let home =
        rustix::fs::open(home, fsx::DIR, Mode::empty()).map_err(fsx::fs("open launcher home"))?;
    fsx::check_owned(&home, "launcher home")?;
    fsx::owned_dir(&home, "bin", create.then_some(0o755))?.ok_or_else(external)
}

pub(super) fn check_owner(home: &Path, executable: &Path) -> Result<Digest> {
    verify(home, executable).map_err(|error| {
        if error.code == Code::ExternallyManaged {
            crate::Install::manager_refusal(executable).unwrap_or(error)
        } else {
            error
        }
    })
}

pub(super) fn verify(home: &Path, executable: &Path) -> Result<Digest> {
    let dir = super::state(home)?.ok_or_else(external)?;
    super::generations::owned_id(&dir)?;
    let bin = public_dir(home, false)?;
    let target = fsx::link(&bin, "hirsel")
        .map_err(|_| external())?
        .ok_or_else(external)?;
    let text = target.to_str().ok_or_else(external)?;
    let digest: Digest = text
        .strip_prefix("../.install/launcher-")
        .ok_or_else(external)?
        .parse()
        .map_err(|_| external())?;
    let name = format!("launcher-{digest}");
    if target != Path::new("..").join(STATE).join(&name) {
        return Err(external());
    }
    let mut file = fsx::open_owned_file(&dir, &name)?.ok_or_else(external)?;
    let expected = file
        .metadata()
        .map_err(fsx::io_failure("inspect installed launcher"))?;
    let running = executable
        .metadata()
        .map_err(fsx::io_failure("inspect current launcher"))?;
    if (expected.dev(), expected.ino()) != (running.dev(), running.ino()) {
        return Err(external());
    }
    if tree::hash_reader(&mut file)
        .map_err(fsx::io_failure("hash installed launcher"))?
        .1
        != digest
    {
        return Err(Failure::integrity(
            "owned launcher differs from its receipt",
        ));
    }
    Ok(digest)
}

pub(crate) fn publish(locked: &Locked, bytes: &[u8], digest: Digest, replace: bool) -> Result<()> {
    if Digest::of(bytes) != digest || bytes.is_empty() {
        return Err(Failure::integrity("launcher checksum mismatch"));
    }
    let bin = public_dir(locked.prefix(), true)?;
    let name = format!("launcher-{digest}");
    let target = Path::new("..").join(STATE).join(&name);
    if let Some(mut existing) = fsx::open_owned_file(locked.state(), &name)? {
        if tree::hash_reader(&mut existing)
            .map_err(fsx::io_failure("verify retained launcher"))?
            .1
            != digest
        {
            return Err(Failure::integrity(
                "retained launcher differs from its signed digest",
            ));
        }
    } else {
        fsx::write_bytes(locked.state(), &name, bytes, 0o755)?;
    }
    let tmp = format!(".launcher-{}", fsx::random_hex()?);
    symlinkat(&target, &bin, tmp.as_str()).map_err(fsx::fs("stage public launcher"))?;
    let flags = if replace {
        RenameFlags::empty()
    } else {
        RenameFlags::NOREPLACE
    };
    #[expect(
        clippy::disallowed_methods,
        reason = "durable publish by hand: a symbolic link holds no data to sync; the bin directory is synced below"
    )]
    let result = renameat_with(&bin, tmp.as_str(), &bin, "hirsel", flags)
        .map_err(fsx::fs("publish launcher"));
    if result.is_err() {
        fsx::remove(&bin, &tmp)?;
    }
    result?;
    fsx::sync(&bin).map_err(fsx::fs("sync public launcher"))
}

pub(super) fn asset(release: &Release) -> Result<&(String, Digest)> {
    release.launcher_asset.as_ref().ok_or_else(|| {
        Failure::new(
            Code::ReleaseMissing,
            format!(
                "{} has no qualified launcher for {}",
                release.tag.canonical(),
                release.host
            ),
        )
    })
}

pub(super) fn image(
    authority: &super::Authority<'_>,
    release: &Release,
    offline: bool,
) -> Result<Vec<u8>> {
    let (name, digest) = asset(release)?;
    if offline {
        return Err(Failure::new(
            Code::ReleaseMissing,
            "launcher image is unavailable offline",
        ));
    }
    let (body, length) = authority.assets.asset(&release.tag, name)?;
    let bytes = crate::transport::metadata(body, length, 64 << 20, name)?;
    if Digest::of(&bytes) != *digest {
        return Err(Failure::integrity(format!("{name} checksum mismatch")));
    }
    Ok(bytes)
}

pub(super) fn update(
    home: &Path,
    executable: &Path,
    release: &Release,
    offline: bool,
    authority: &super::Authority<'_>,
) -> Result<()> {
    let current = verify(home, executable)?;
    let (_, digest) = asset(release)?;
    if current == *digest {
        return Ok(());
    }
    let bytes = image(authority, release, offline)?;
    let locked = super::lock(home, false)?.ok_or_else(external)?;
    verify(home, executable)?;
    super::catalog::recheck(&locked, authority, release)?;
    publish(&locked, &bytes, *digest, true)
}

/// Install the signed launcher last, after its default can be reopened. A
/// retry after either private publication can finish creating the public link.
pub(super) fn bootstrap(
    home: &Path,
    release: &Release,
    authority: &super::Authority<'_>,
    offline: bool,
) -> Result<()> {
    let (_, digest) = asset(release)?;
    let state = super::state(home)?;
    let prior = super::default_release(state.as_ref())?.map(|d| d.record);
    if let Some(record) = prior
        && !super::catalog::same_release(
            state.as_ref().expect("default has state"),
            release,
            record,
        )?
    {
        return Err(Failure::new(
            Code::StaleInstall,
            "prefix already has another default",
        ));
    }
    let public = home.join("bin/hirsel");
    let installed = || verify(home, &public).is_ok_and(|existing| existing == *digest);
    let bytes = (!installed())
        .then(|| image(authority, release, offline))
        .transpose()?;
    let _lease = super::generations::ensure(home, release, offline, authority)?;
    super::activate(home, release, prior, authority)?;
    let locked = super::lock(home, false)?.ok_or_else(external)?;
    super::catalog::recheck(&locked, authority, release)?;
    if super::default_release(Some(locked.state()))?.map(|d| d.record) != Some(release.record) {
        return Err(Failure::new(
            Code::StaleInstall,
            "default changed during bootstrap",
        ));
    }
    if installed() {
        return Ok(());
    }
    let bytes = bytes
        .ok_or_else(|| Failure::new(Code::StaleInstall, "launcher changed during bootstrap"))?;
    publish(&locked, &bytes, *digest, false)
}
