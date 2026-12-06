use crate::{
    Failure, Result, fsx,
    selection::{Pin, Release},
};
use std::{
    fs::{File, Permissions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

pub(super) struct Manifest {
    pub path: PathBuf,
    original: Vec<u8>,
    pub previous: Option<Pin>,
    mode: u32,
}

fn read(path: &Path) -> io::Result<(Vec<u8>, u32)> {
    let file = File::options()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("manifest must be a regular file"));
    }
    Ok((
        hirsel_config_schema::read_bounded(file)?,
        metadata.permissions().mode(),
    ))
}

impl Manifest {
    pub fn find(directory: &Path) -> Result<Self> {
        let mut nearest: Option<Self> = None;
        for parent in directory.ancestors() {
            let path = parent.join("hirsel.hcfg");
            match read(&path) {
                Ok((original, mode)) => {
                    let project = |root_only| {
                        hirsel_config_schema::project_toolchain(&original, root_only)
                            .map_err(|e| Failure::input("manifest", e.to_string()))
                    };
                    let (workspace, mut pin) = project(nearest.is_some())?;
                    if workspace && let Some(package) = &nearest {
                        if package.previous.is_some() {
                            return Err(Failure::input(
                                "toolchain",
                                format!(
                                    "{} declares a member pin; the owning manifest is {}",
                                    package.path.display(),
                                    path.display()
                                ),
                            ));
                        }
                        pin = project(false)?.1;
                    }
                    if workspace || nearest.is_none() {
                        nearest = Some(Self {
                            path,
                            original,
                            mode,
                            previous: pin.map(Pin::try_from).transpose()?,
                        });
                    }
                    if workspace {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(Failure::filesystem("open project manifest", e)),
            }
            if parent.join(".git").symlink_metadata().is_ok() {
                break;
            }
        }
        nearest.ok_or_else(|| Failure::input("manifest", "no owning hirsel.hcfg"))
    }

    pub fn write(self, spec: &str, release: &Release) -> Result<()> {
        let pin = hirsel_config_schema::pkg_v1::ToolchainPin {
            request: spec.into(),
            release: release.tag.version().to_string(),
            record_sha256: release.record.to_string(),
        };
        let bytes = hirsel_config_schema::set_project_toolchain(&self.original, &pin)
            .map_err(|e| Failure::input("manifest", e.to_string()))?;
        let parent = self.path.parent().expect("project directory");
        let mut stage = tempfile::NamedTempFile::new_in(parent)
            .map_err(fsx::io_failure("stage project pin"))?;
        stage
            .as_file()
            .set_permissions(Permissions::from_mode(self.mode & 0o777))
            .and_then(|()| stage.write_all(&bytes))
            .map_err(fsx::io_failure("write project pin"))?;
        fsx::sync(stage.as_file()).map_err(fsx::fs("sync project pin"))?;
        let dir = File::open(parent).map_err(fsx::io_failure("open manifest directory"))?;
        rustix::fs::flock(&dir, rustix::fs::FlockOperation::NonBlockingLockExclusive).map_err(
            |e| {
                Failure::new(
                    crate::Code::Busy,
                    format!("another project edit is active: {e}"),
                )
            },
        )?;
        if read(&self.path)
            .map_err(fsx::io_failure("recheck manifest"))?
            .0
            != self.original
        {
            return Err(Failure::new(
                crate::Code::StaleInstall,
                "project manifest changed during pin resolution",
            ));
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "durable publish by hand: the pin is synced above and its directory below"
        )]
        stage
            .persist(&self.path)
            .map_err(|e| Failure::filesystem("publish project pin", e.error))?;
        fsx::sync(&dir).map_err(fsx::fs("sync manifest directory"))?;
        if let Some(previous) = self.previous
            && previous.record != release.record
        {
            println!(
                "previous {} {}",
                previous.release.canonical(),
                previous.record
            );
        }
        println!(
            "{} {} {}",
            self.path.display(),
            release.tag.canonical(),
            release.record
        );
        Ok(())
    }
}
