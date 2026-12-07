//! Immutable build binding and the separate launch approval for Exec.
use crate::{NativeOptions, NativeStop};
use hirsel_core_net::exec::Request;
use std::borrow::Cow;
use std::path::Path;

impl NativeOptions {
    pub fn with_bound_exec(&self) -> Result<Cow<'_, Self>, NativeStop> {
        if self.exec_grants.iter().any(|grant| grant.policy.is_none()) {
            let mut bound = self.clone();
            bound.bind_exec()?;
            Ok(Cow::Owned(bound))
        } else {
            Ok(Cow::Borrowed(self))
        }
    }
}

use hirsel_core_ids::launch::GrantKind;
use hirsel_core_ir::release_recipe::Recipe;
use std::collections::BTreeSet;

fn configured(recipe: &Recipe) -> impl Iterator<Item = (String, [u8; 32])> + '_ {
    recipe
        .launch
        .grants
        .iter()
        .filter(|grant| grant.kind == GrantKind::Exec)
        .filter_map(|grant| {
            let [file, names @ ..] = grant.values.as_slice() else {
                return None;
            };
            Some((format!("{file} {}", names.join(",")), grant.policy?.0))
        })
}

pub fn arguments(recipe: &Recipe) -> impl Iterator<Item = String> + '_ {
    configured(recipe).map(|(request, _)| format!("--hirsel-exec={request}"))
}

pub fn refuse_missing(recipe: &Recipe, approved: &BTreeSet<String>) -> Option<String> {
    let request = unapproved(recipe, approved)?;
    Some(format!(
        "the recipe grants Exec={request}; pass --grant 'Exec={request}'"
    ))
}

/// The first Exec request of `recipe` that `approved` lacks, as `FILE NAME,...`.
pub fn unapproved(recipe: &Recipe, approved: &BTreeSet<String>) -> Option<String> {
    configured(recipe)
        .map(|(request, _)| request)
        .find(|request| !approved.contains(request))
}

/// The directory an admission reads Exec policy files beneath: the group's directory, opened
/// by the launcher, or `None` while the group has none. `display` names it in refusals.
#[derive(Clone, Copy)]
pub struct PolicyDir<'a> {
    pub dir: Option<std::os::fd::BorrowedFd<'a>>,
    pub display: &'a Path,
}

/// The text of `file` beneath the open directory `dir`, bounded as a configuration file.
fn read_beneath(dir: std::os::fd::BorrowedFd<'_>, file: &str) -> std::io::Result<String> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let name = std::ffi::CString::new(file)
        .map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    // SAFETY: `dir` is open and `name` is NUL-terminated; the result is owned below.
    let raw = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_CLOEXEC,
        )
    };
    if raw < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: openat returned a fresh descriptor.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    String::from_utf8(hirsel_config_schema::read_bounded(file)?).map_err(std::io::Error::other)
}

pub(crate) fn approval_lines(recipe: &Recipe, at: PolicyDir<'_>) -> Result<String, String> {
    let mut lines = String::new();
    for (request, expected) in configured(recipe) {
        let request = Request::parse(&request)?;
        let source = match at.dir {
            Some(dir) => read_beneath(dir, &request.file),
            None => Err(std::io::ErrorKind::NotFound.into()),
        };
        let policy = request.read_from(at.display, source)?;
        request.check_digest(at.display, &policy, expected)?;
        let (_, approved) = policy.pin_images()?;
        lines.extend(approved);
    }
    Ok(lines)
}
