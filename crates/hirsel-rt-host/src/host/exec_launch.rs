use super::Grant;
#[cfg(target_os = "linux")]
use super::probe;
use crate::entry::{OsConfig, StartupError};
#[cfg(target_os = "linux")]
use crate::host::exec::Supervisor;
#[cfg(target_os = "linux")]
use crate::host::exec_helper::Custody;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use hirsel_core_ids::launch::{FIRST_INHERITED_FD, INHERITED_SLOT, INSTALLED_DIR_MARKER};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use hirsel_core_net::exec::Request;
use hirsel_rt_kernel::{installed::Installed, process::View};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::os::unix::ffi::OsStrExt;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::{io, os::fd::AsFd};

#[repr(C)]
pub struct Binding {
    pub request: View,
    pub workdir: View,
    pub digest: [u8; 32],
}

pub struct Operations {
    #[cfg(target_os = "macos")]
    pub(crate) supervisor: fn() -> !,
    #[cfg(target_os = "macos")]
    pub(crate) terminal: fn() -> !,
    pub(crate) load:
        unsafe fn(&OsConfig, &[&[u8]], bool, bool, bool) -> Result<Launch, StartupError>,
}

impl Operations {
    pub(crate) fn enter_supervisor<'a>(&self, _args: impl Iterator<Item = &'a [u8]>) {
        #[cfg(target_os = "macos")]
        {
            let mut args = _args;
            match args.next() {
                Some(first) if first == crate::host::exec_trampoline::ARG.to_bytes() => {
                    (self.terminal)()
                }
                Some(first)
                    if first == crate::host::exec_custody::ARG.to_bytes()
                        && args.next().is_none() =>
                {
                    (self.supervisor)()
                }
                _ => {}
            }
        }
    }
}

#[unsafe(no_mangle)]
pub static hirsel_core_os_exec_ops: Operations = Operations {
    load,
    #[cfg(target_os = "macos")]
    supervisor: crate::host::exec_custody::enter,
    #[cfg(target_os = "macos")]
    terminal: crate::host::exec_trampoline::enter,
};

pub(crate) struct Launch {
    grants: Installed<Vec<Grant>>,
    pub(crate) lines: Vec<String>,
}

impl Launch {
    pub(crate) fn handles(&self) -> impl Iterator<Item = u64> + '_ {
        self.grants
            .iter()
            .map(|grant| std::ptr::from_ref(grant) as u64)
    }
}

/// The bindings `input` seals. A binding's inherited workdir is at its slot's
/// descriptor, numbered after every directory slot. An installed binding's policy lies
/// beneath the installation root, which a `managed` start (one the launcher runs for a
/// group) does not have.
#[cfg(any(target_os = "linux", target_os = "macos"))]
unsafe fn load(
    input: &OsConfig,
    approvals: &[&[u8]],
    preview: bool,
    unix: bool,
    managed: bool,
) -> Result<Launch, StartupError> {
    // SAFETY: the launcher's table holds `exec_bindings_len` bindings.
    let bindings =
        unsafe { std::slice::from_raw_parts(input.exec_bindings, input.exec_bindings_len) };
    let mut requests = Vec::with_capacity(bindings.len());
    for (index, binding) in bindings.iter().enumerate() {
        // SAFETY: the caller pins all request bytes in its link-time table.
        let view = |view: View| {
            if view.len == 0 {
                &[]
            } else {
                // SAFETY: the launcher pins the view through startup.
                unsafe { std::slice::from_raw_parts(view.data, view.len) }
            }
        };
        let request = view(binding.request);
        let text = std::str::from_utf8(request)
            .map_err(|_| StartupError::Exec("invalid linked Exec binding".into()))?;
        let request = Request::parse(text).map_err(|msg| StartupError::Exec(msg.into()))?;
        let workdir = view(binding.workdir);
        if approvals.get(index).copied() != Some(text.as_bytes()) {
            let names = request.names.join(",");
            return Err(StartupError::Exec(
                if workdir == INSTALLED_DIR_MARKER.as_bytes() {
                    format!("not granted: Exec[{names}]: pass --hirsel-exec='{text}'")
                } else {
                    format!("not granted: Exec[{names}]: pass --grant 'Exec={text}'")
                },
            ));
        }
        let descriptor_path;
        let installation;
        let (base, policy) = if workdir == INSTALLED_DIR_MARKER.as_bytes() {
            if managed {
                return Err(StartupError::Exec(format!(
                    "installed Exec[{}] policy `{}`: a start the launcher runs for a group has no installation",
                    request.names.join(","),
                    request.file
                )));
            }
            let (root, fd) = crate::os::directory_grant::installation_root().map_err(|error| {
                StartupError::Exec(format!(
                    "installed Exec[{}] policy `{}`: the installation root is unavailable: {error}",
                    request.names.join(","),
                    request.file
                ))
            })?;
            installation = root;
            let source = crate::os::directory_grant::open_installed_file(fd.as_fd(), &request.file)
                .map_err(|error| match error.raw_os_error() {
                    Some(libc::ELOOP | libc::EXDEV) => io::Error::new(
                        error.kind(),
                        "leaves the installation through a symbolic link",
                    ),
                    Some(libc::EINVAL) => io::Error::new(
                        error.kind(),
                        "is not a file path beneath the installation root",
                    ),
                    _ => error,
                })
                .and_then(|file| {
                    let mut source = String::new();
                    std::io::Read::read_to_string(&mut std::fs::File::from(file), &mut source)?;
                    Ok(source)
                });
            (
                installation.as_path(),
                request.read_installed(&installation, source),
            )
        } else if workdir == INHERITED_SLOT.as_bytes() {
            let fd = FIRST_INHERITED_FD + (input.directories_len + index) as i32;
            descriptor_path = format!("/dev/fd/{fd}");
            let base = Path::new(&descriptor_path);
            let source =
                crate::entry::take_inherited(fd).and_then(|dir| read_beneath(&dir, &request.file));
            (base, request.read_from(base, source))
        } else {
            let base = Path::new(std::ffi::OsStr::from_bytes(workdir));
            (base, request.load_from(base))
        };
        let policy = policy.map_err(StartupError::Exec)?;
        request
            .check_digest(base, &policy, binding.digest)
            .map_err(StartupError::Exec)?;
        requests.push(policy);
    }
    if approvals.len() != requests.len() {
        return Err(StartupError::Exec(
            "Exec approval has no matching build binding".into(),
        ));
    }
    if preview {
        return Ok(Launch {
            grants: Installed::new(vec![]),
            lines: vec![],
        });
    }

    #[cfg(target_os = "linux")]
    let custody = Custody::Local(Arc::new(
        Supervisor::start(if unix { probe_with_unix } else { probe })
            .map_err(|error| StartupError::Exec(error.to_string()))?,
    ));
    #[cfg(target_os = "macos")]
    let custody = crate::host::exec_custody::standalone(unix).map_err(StartupError::Exec)?;
    let mut grants = Vec::with_capacity(requests.len());
    let mut lines = Vec::new();
    for policy in requests {
        let (grant, approval) =
            Grant::prepare(policy, custody.clone()).map_err(StartupError::Exec)?;
        grants.push(grant);
        lines.extend(approval);
    }
    Ok(Launch {
        grants: Installed::new(grants),
        lines,
    })
}

/// The policy file `file` names under the inherited workdir `dir`, as a path
/// under that workdir would name it: an absolute `file` names itself.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn read_beneath(dir: &OwnedFd, file: &str) -> std::io::Result<String> {
    use std::io::Read;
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
    let mut file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(raw) });
    let mut source = String::new();
    file.read_to_string(&mut source)?;
    Ok(source)
}

#[cfg(target_os = "linux")]
fn probe_with_unix() -> std::io::Result<()> {
    probe()?;
    hirsel_core_net::unix::probe()
}

#[cfg(target_os = "ios")]
unsafe fn load(
    _: &OsConfig,
    _: &[&[u8]],
    _: bool,
    _: bool,
    _: bool,
) -> Result<Launch, StartupError> {
    Err(std::io::Error::from_raw_os_error(libc::ENOTSUP).into())
}
