//! A founder writes a job-private Store. Only its verified plan may publish the
//! directory. The private anchor remains linked through retries of the rename.
use super::group_dir::{GroupDirs, leaf};
use super::session::malformed;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;

const STAGE: &str = "new-store";
const MARK: &str = ".hirsel-fork-birth";

pub(super) struct ForkTarget {
    job: File,
    dir: File,
    staged: bool,
    name: String,
    plan: Vec<u8>,
}

impl ForkTarget {
    pub(super) fn open(groups: &GroupDirs, job: File, name: &str, plan: &[u8]) -> io::Result<Self> {
        let (dir, staged) = match groups.existing(name) {
            Ok(dir) => {
                let found = File::from(dir);
                // Keep one link in the job so an inode cannot be reused under
                // a different group while a publication or reaper is pending.
                if !owns(&job, &found)? {
                    return Err(malformed("Directory fork destination occupied"));
                }
                (found, false)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                (super::fork_job::private_child(&job, STAGE)?, true)
            }
            Err(e) => return Err(e),
        };
        crate::host::wsl_storage::reject_opened(&groups.path(name)?, "Store", &dir)?;
        Ok(Self {
            job,
            dir,
            staged,
            name: name.into(),
            plan: plan.into(),
        })
    }

    pub(super) fn writer(&self) -> io::Result<File> {
        self.dir.try_clone()
    }

    pub(super) fn finish(&self, groups: &GroupDirs, answer: &[u8]) -> io::Result<()> {
        if answer.get(8..12) != Some(&1u32.to_le_bytes()) {
            return Ok(());
        }
        let verified = answer
            .get(12..)
            .and_then(|b| b.strip_prefix(self.plan.as_slice()))
            .ok_or_else(|| malformed("Directory fork verified a different plan"))?;
        let (len, describe) = verified
            .split_at_checked(4)
            .ok_or_else(|| malformed("missing verified Directory Describe"))?;
        if describe.is_empty()
            || u32::from_le_bytes(len.try_into().unwrap()) as usize != describe.len()
        {
            return Err(malformed("invalid verified Directory Describe"));
        }
        if self.staged {
            let anchor = File::from(rustix::fs::openat(
                &self.job,
                MARK,
                OFlags::CREATE | OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::from_raw_mode(0o600),
            )?);
            anchor.sync_all()?;
            self.job.sync_all()?;
            match rustix::fs::linkat(&self.job, MARK, &self.dir, MARK, AtFlags::empty()) {
                Ok(()) => (),
                Err(rustix::io::Errno::EXIST) if owns(&self.job, &self.dir)? => (),
                Err(e) => return Err(e.into()),
            }
            self.dir.sync_all()?;
            #[expect(
                clippy::disallowed_methods,
                reason = "verified directory is synced before no-replace publication; both parents are synced below"
            )]
            rustix::fs::renameat_with(
                &self.job,
                STAGE,
                groups.root_fd(),
                leaf(&self.name)?,
                RenameFlags::NOREPLACE,
            )?;
        }
        rustix::fs::fsync(groups.root_fd())?;
        self.job.sync_all()
    }
}

fn owns(job: &File, dir: &File) -> io::Result<bool> {
    let identity = |root: &File| -> io::Result<_> {
        let fd = rustix::fs::openat(
            root,
            MARK,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        let stat = File::from(fd).metadata()?;
        if !stat.is_file() {
            return Err(malformed("invalid Directory fork birth anchor"));
        }
        Ok((stat.dev(), stat.ino()))
    };
    Ok(identity(job)? == identity(dir)?)
}

// The founder and reaper share the worker lease. Only the original job holds
// the anchor of the directory it published. Move that birth back under the job
// before erasing any of its contents, so an interrupted sweep is replayable.
pub(super) fn retire_unpublished(groups: &GroupDirs, job: &File, name: &str) -> io::Result<()> {
    let dir = match groups.existing(name) {
        Ok(dir) => File::from(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            rustix::fs::fsync(groups.root_fd())?;
            return job.sync_all();
        }
        Err(e) => return Err(e),
    };
    match owns(job, &dir) {
        Ok(true) => (),
        Ok(false) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "both directory parents are synced before reclamation"
    )]
    rustix::fs::renameat_with(
        groups.root_fd(),
        leaf(name)?,
        job,
        "retired-store",
        RenameFlags::NOREPLACE,
    )?;
    rustix::fs::fsync(groups.root_fd())?;
    job.sync_all()
}
