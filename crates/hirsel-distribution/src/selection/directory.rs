use super::{Pin, Request};
use crate::{Digest, Failure, Result};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

#[derive(Debug)]
pub struct Invocation {
    pub selector: Option<OsString>,
    pub directory: PathBuf,
    pub arguments: Vec<OsString>,
    pub offline: bool,
}

impl Invocation {
    pub fn parse(cwd: &Path, mut args: Vec<OsString>, offline: Option<&OsStr>) -> Result<Self> {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let selector = args
            .first()
            .and_then(|arg| arg.as_bytes().strip_prefix(b"+"))
            .map(|bytes| OsString::from_vec(bytes.to_owned()));
        if selector.is_some() {
            args.remove(0);
        }
        let dir = if args.first().is_some_and(|arg| arg == "-C") {
            if args.len() < 2 {
                return Err(Failure::input("directory", "-C requires a directory"));
            }
            cwd.join(args.drain(..2).nth(1).unwrap())
        } else {
            cwd.to_owned()
        };
        let directory = dir
            .canonicalize()
            .map_err(|e| Failure::filesystem("resolve invocation directory", e))?;
        if !directory.is_dir() {
            return Err(Failure::input(
                "directory",
                format!("{} is not a directory", directory.display()),
            ));
        }
        let offline = offline == Some(OsStr::new("1")) || hirsel_cli_args::requires_offline(&args);
        Ok(Self {
            selector,
            directory,
            arguments: args,
            offline,
        })
    }
}

/// Private bindings name a physical directory and its identity at registration.
#[derive(Clone, Debug)]
pub struct Override {
    pub directory: PathBuf,
    pub device: u64,
    pub inode: u64,
    pub request: Request,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Source {
    Argument,
    Environment,
    Override(PathBuf),
    Project(PathBuf),
    Default,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Winner {
    pub source: Source,
    pub request: Request,
}

fn project(dir: &Path, root_only: bool) -> Result<Option<(bool, Option<Pin>)>> {
    let path = dir.join("hirsel.hcfg");
    let file = match File::options()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(&path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => return Ok(None),
        Err(e) => return Err(Failure::filesystem(&format!("open {}", path.display()), e)),
    };
    if !file
        .metadata()
        .map_err(|e| Failure::filesystem("inspect manifest", e))?
        .is_file()
    {
        return Err(Failure::input(
            "toolchain",
            format!("{} is not a regular manifest", path.display()),
        ));
    }
    let bytes = hirsel_config_schema::read_bounded(file)
        .map_err(|e| Failure::filesystem("read project pin", e))?;
    let (workspace, pin) = hirsel_config_schema::project_toolchain(&bytes, root_only)
        .map_err(|e| Failure::input("toolchain", format!("{}: {e}", path.display())))?;
    pin.map(Pin::try_from)
        .transpose()
        .map(|pin| Some((workspace, pin)))
        .map_err(|mut e| {
            e.detail = format!("{}: {}", path.display(), e.detail);
            e
        })
}

pub fn discover(
    invocation: &Invocation,
    env: Option<&OsStr>,
    overrides: &[Override],
    default: Option<Digest>,
) -> Result<Winner> {
    if let Some((source, value)) = invocation
        .selector
        .as_deref()
        .map(|v| (Source::Argument, v))
        .or_else(|| env.map(|v| (Source::Environment, v)))
    {
        return Ok(Winner {
            request: Request::explicit(value).map_err(|mut e| {
                e.detail = format!("{source:?}: {}", e.detail);
                e
            })?,
            source,
        });
    }
    if let Some(winner) = pinned(&invocation.directory, overrides, None)? {
        return Ok(winner);
    }
    Ok(Winner {
        source: Source::Default,
        request: default.map(Request::Record).ok_or_else(|| {
            Failure::input(
                "toolchain",
                "no default toolchain; run hirsel toolchain default SPEC",
            )
        })?,
    })
}

/// The project pin for an automation job that names the checkout it trusts.
/// No manifest above `root` is opened, and bindings and defaults do not apply.
pub fn pinned_within(directory: &Path, root: &Path) -> Result<Option<Winner>> {
    let root = root
        .canonicalize()
        .map_err(|e| Failure::filesystem("resolve checkout root", e))?;
    if !directory.starts_with(&root) {
        return Err(Failure::input(
            "checkout-root",
            format!(
                "{} is outside the checkout root {}",
                directory.display(),
                root.display()
            ),
        ));
    }
    pinned(directory, &[], Some(root.as_path()))
}

fn pinned(
    directory: &Path,
    overrides: &[Override],
    bound: Option<&Path>,
) -> Result<Option<Winner>> {
    let mut pinned_package: Option<Winner> = None;
    for dir in directory.ancestors() {
        if pinned_package.is_none()
            && let Some(binding) = overrides.iter().find(|binding| binding.directory == dir)
        {
            let metadata = fs::metadata(dir)
                .map_err(|e| Failure::filesystem("inspect override directory", e))?;
            if (metadata.dev(), metadata.ino()) == (binding.device, binding.inode) {
                return Ok(Some(Winner {
                    source: Source::Override(dir.to_owned()),
                    request: binding.request.clone(),
                }));
            }
        }
        if let Some((workspace, pin)) = project(dir, pinned_package.is_some())? {
            if workspace && let Some(member) = &pinned_package {
                return Err(Failure::input(
                    "toolchain",
                    format!(
                        "{:?}: declare the pin on the owning workspace {}",
                        member.source,
                        dir.join("hirsel.hcfg").display()
                    ),
                ));
            }
            if let Some(pin) = pin {
                let winner = Winner {
                    source: Source::Project(dir.join("hirsel.hcfg")),
                    request: Request::Pinned(pin),
                };
                if workspace {
                    return Ok(Some(winner));
                }
                pinned_package = Some(winner);
            }
        }
        if bound == Some(dir) {
            break;
        }
        match fs::symlink_metadata(dir.join(".git")) {
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(Failure::filesystem("inspect Git worktree boundary", e)),
        }
    }
    Ok(pinned_package)
}
