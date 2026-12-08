//! Host paths a launcher keeps out of application grants. Admission checks the
//! declarations. At startup the runtime checks the directory it actually opened.
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::directory_grant::{ancestor_identities, open};

const STATE: &str = "HIRSEL_LAUNCHER_PRIVATE_STATE";
const OPERATOR: &str = "HIRSEL_LAUNCHER_OPERATOR_SOCKET";

#[derive(Clone)]
pub struct LauncherPaths {
    pub state: PathBuf,
    pub operator: PathBuf,
}

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "grant covers launcher state or operator socket",
    )
}

/// Resolve the existing prefix, including symlinks. A missing leaf may be a
/// directory a grant creates or a socket its service has yet to bind.
fn resolved(path: &Path) -> io::Result<PathBuf> {
    let mut existing = path;
    let mut missing = Vec::new();
    loop {
        match fs::symlink_metadata(existing) {
            Ok(_) => {
                let mut resolved = existing.canonicalize()?;
                resolved.extend(missing.into_iter().rev());
                return Ok(resolved);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                missing.push(existing.file_name().ok_or(io::ErrorKind::InvalidInput)?);
                existing = existing.parent().ok_or(e)?;
            }
            Err(e) => return Err(e),
        }
    }
}

impl LauncherPaths {
    pub fn designate(&self, command: &mut std::process::Command) {
        command
            .env(STATE, &self.state)
            .env(OPERATOR, &self.operator);
    }

    pub(crate) fn from_env() -> io::Result<Option<Self>> {
        match (std::env::var_os(STATE), std::env::var_os(OPERATOR)) {
            (None, None) => Ok(None),
            (Some(state), Some(operator)) => Ok(Some(Self {
                state: state.into(),
                operator: operator.into(),
            })),
            _ => Err(denied()),
        }
    }

    /// Check explicit Dir designations and the individual endpoints in the
    /// verified plan. The group's own directory can live beneath state.
    pub fn check_plan(&self, plan: &hirsel_core_net::LaunchPlan, work: &Path) -> io::Result<()> {
        if plan.directories().next().is_none() && plan.unix_roots.is_empty() {
            return Ok(());
        }
        let state = self.state.canonicalize()?;
        let operator = resolved(&self.operator)?;
        let operator_id = identity(&operator)?;
        let work = resolved(work)?;
        let private = |p: &Path| {
            p.starts_with(&state)
                && !(work != state && work.starts_with(&state) && p.starts_with(&work))
        };
        for slot in plan.directories() {
            let slot = hirsel_core_ids::launch::read_only_dir_path(slot).unwrap_or(slot);
            if slot.starts_with('\0') {
                continue;
            } // runtime-resolved designation
            let dir = resolved(&work.join(slot))?;
            if private(&dir) || state.starts_with(&dir) || operator.starts_with(&dir) {
                return Err(denied());
            }
        }
        for rule in &plan.net_rules {
            if let hirsel_core_net::GrantRule::Unix(rule) = rule
                && let Some((label, name)) = rule.endpoint()
            {
                let root = plan
                    .unix_roots
                    .get(label)
                    .ok_or(io::ErrorKind::InvalidInput)?;
                let leaf = resolved(&work.join(root).join(name))?;
                if private(&leaf)
                    || leaf == operator
                    || (operator_id.is_some() && identity(&leaf)? == operator_id)
                {
                    return Err(denied());
                }
            }
        }
        Ok(())
    }
}

type Id = (u64, u64);

/// The identities of the launcher directories and operator socket for one launch.
/// Each grant is compared with the descriptor that will actually supply it.
pub(crate) struct GrantBoundary {
    state: Vec<Id>,
    operator_parent: Vec<Id>,
    operator_name: OsString,
    operator: Option<Id>,
    work: Option<Id>,
    assets: Option<Id>,
}

impl GrantBoundary {
    pub(crate) fn for_application(
        work: Option<BorrowedFd<'_>>,
        assets: Option<BorrowedFd<'_>>,
    ) -> io::Result<Option<Self>> {
        let Some(paths) = LauncherPaths::from_env()? else {
            return Ok(None);
        };
        let state = ancestor_identities(open(&paths.state)?.as_raw_fd())?;
        let operator = resolved(&paths.operator)?;
        let parent = operator.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let operator_parent = ancestor_identities(open(parent)?.as_raw_fd())?;
        let delegated = |fd: BorrowedFd<'_>| -> io::Result<Option<Id>> {
            let chain = ancestor_identities(fd.as_raw_fd())?;
            Ok((chain[0] != state[0] && chain.contains(&state[0])).then_some(chain[0]))
        };
        let cwd;
        let work = match work {
            Some(work) => work,
            None => {
                cwd = open(Path::new("."))?;
                cwd.as_fd()
            }
        };
        Ok(Some(Self {
            work: delegated(work)?,
            assets: assets.map(delegated).transpose()?.flatten(),
            state,
            operator_parent,
            operator_name: operator
                .file_name()
                .ok_or(io::ErrorKind::InvalidInput)?
                .into(),
            operator: identity(&operator)?,
        }))
    }

    fn private(&self, chain: &[Id]) -> bool {
        chain.contains(&self.state[0])
            && ![self.work, self.assets]
                .into_iter()
                .flatten()
                .any(|id| chain.contains(&id))
    }

    pub(crate) fn directory(&self, fd: &std::os::fd::OwnedFd, missing: bool) -> io::Result<()> {
        let chain = ancestor_identities(fd.as_raw_fd())?;
        if self.private(&chain)
            || (!missing
                && (self.state.contains(&chain[0]) || self.operator_parent.contains(&chain[0])))
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(crate) fn socket_parent(&self, fd: &std::os::fd::OwnedFd, name: &str) -> io::Result<()> {
        let chain = ancestor_identities(fd.as_raw_fd())?;
        if self.private(&chain)
            || (chain[0] == self.operator_parent[0]
                && self.operator_name == std::ffi::OsStr::new(name))
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(crate) fn socket_identity(&self, id: Id) -> io::Result<()> {
        if Some(id) == self.operator {
            return Err(denied());
        }
        Ok(())
    }
}

fn identity(path: &Path) -> io::Result<Option<(u64, u64)>> {
    match fs::metadata(path) {
        Ok(m) => Ok(Some((m.dev(), m.ino()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
