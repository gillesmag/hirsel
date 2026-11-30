use crate::{
    Failure, Result, fsx,
    selection::{LocalCompiler, Override, Request},
};
use rustix::{fd::OwnedFd, fs::Mode};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    directory: PathBuf,
    device: u64,
    inode: u64,
    path: PathBuf,
    expect_commit: Option<String>,
}

fn key(directory: &Path) -> String {
    format!(
        "override-{}.json",
        crate::Digest::of(directory.as_os_str().as_encoded_bytes())
    )
}

pub(super) fn read(state: Option<&OwnedFd>, directory: &Path) -> Result<Vec<Override>> {
    let mut overrides = Vec::new();
    let Some(state) = state else {
        return Ok(overrides);
    };
    for parent in directory.ancestors() {
        if let Some(binding) = fsx::read_record::<Binding>(state, &key(parent))? {
            if binding.directory != parent || !binding.path.is_absolute() {
                return Err(Failure::integrity("invalid private directory binding"));
            }
            overrides.push(Override {
                directory: binding.directory,
                device: binding.device,
                inode: binding.inode,
                request: Request::Local {
                    path: binding.path,
                    expect_commit: binding.expect_commit,
                },
            });
        }
        if parent.join(".git").symlink_metadata().is_ok() {
            break;
        }
    }
    Ok(overrides)
}

pub(super) fn change(
    home: &Path,
    directory: &Path,
    launcher: &Path,
    args: &[&OsStr],
) -> Result<()> {
    let invalid = || {
        Failure::input(
            "arguments",
            "use toolchain override set PATH [--expect-commit OID] or toolchain override unset",
        )
    };
    let binding = match args {
        [verb] if *verb == "unset" => None,
        [verb, path, rest @ ..] if *verb == "set" => {
            let expected = match rest {
                [] => None,
                [flag, value] if *flag == "--expect-commit" => {
                    Some(value.to_str().ok_or_else(invalid)?)
                }
                _ => return Err(invalid()),
            };
            let local = LocalCompiler::inspect(Path::new(path), launcher, expected)?;
            let fd = rustix::fs::open(directory, fsx::DIR, Mode::empty())
                .map_err(fsx::fs("open override directory"))?;
            let metadata = std::fs::File::from(fd)
                .metadata()
                .map_err(fsx::io_failure("inspect override directory"))?;
            Some(Binding {
                directory: directory.into(),
                device: metadata.dev(),
                inode: metadata.ino(),
                path: local.product.unwrap_or(local.executable),
                expect_commit: expected.map(str::to_owned),
            })
        }
        _ => return Err(invalid()),
    };
    let Some(locked) = super::lock(home, binding.is_some())? else {
        return Ok(());
    };
    let name = key(directory);
    match binding {
        Some(binding) => fsx::write_record(locked.state(), &name, &binding),
        None => {
            fsx::remove(locked.state(), &name)?;
            fsx::sync(locked.state()).map_err(fsx::fs("sync override removal"))
        }
    }
}
