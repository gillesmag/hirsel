//! Shared macOS `posix_spawn` action and attribute ownership for launcher and Exec.
use std::ffi::CStr;
use std::io;
use std::os::fd::RawFd;

/// `POSIX_SPAWN_SETSID` from `<spawn.h>`, not yet exported by the libc crate.
const POSIX_SPAWN_SETSID: libc::c_int = 0x0400;

/// `posix_spawn*` calls return their errno rather than setting it.
fn spawned(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(rc))
    }
}

/// Owned `posix_spawn_file_actions_t`, destroyed on drop.
pub struct Actions(libc::posix_spawn_file_actions_t);

impl Actions {
    pub fn new() -> io::Result<Self> {
        let mut actions = std::ptr::null_mut();
        // SAFETY: init allocates the opaque actions object.
        spawned(unsafe { libc::posix_spawn_file_actions_init(&mut actions) })?;
        Ok(Self(actions))
    }

    pub fn add_dup2(&mut self, source: RawFd, target: RawFd) -> io::Result<()> {
        // SAFETY: the actions object is initialized; recording the action does not read the fd.
        spawned(unsafe { libc::posix_spawn_file_actions_adddup2(&mut self.0, source, target) })
    }

    pub fn add_fchdir(&mut self, fd: RawFd) -> io::Result<()> {
        // SAFETY: the actions object is initialized; recording the action does not read the fd.
        spawned(unsafe { libc::posix_spawn_file_actions_addfchdir(&mut self.0, fd) })
    }
}

impl Drop for Actions {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` and destroyed once.
        unsafe { libc::posix_spawn_file_actions_destroy(&mut self.0) };
    }
}

/// Owned `posix_spawnattr_t`: close every descriptor not named by an action,
/// start a new session, default every signal and clear the mask.
pub struct Attributes(libc::posix_spawnattr_t);

impl Attributes {
    pub fn new(suspended: bool) -> io::Result<Self> {
        let mut attributes = std::ptr::null_mut();
        // SAFETY: init allocates the opaque attributes object.
        spawned(unsafe { libc::posix_spawnattr_init(&mut attributes) })?;
        let mut this = Self(attributes);
        let flags = (if suspended {
            libc::POSIX_SPAWN_START_SUSPENDED
        } else {
            0
        }) | libc::POSIX_SPAWN_CLOEXEC_DEFAULT
            | POSIX_SPAWN_SETSID
            | libc::POSIX_SPAWN_SETSIGDEF
            | libc::POSIX_SPAWN_SETSIGMASK;
        // SAFETY: the sets are initialized before the attributes copy them.
        unsafe {
            let mut all: libc::sigset_t = std::mem::zeroed();
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigfillset(&mut all);
            libc::sigemptyset(&mut none);
            spawned(libc::posix_spawnattr_setflags(
                &mut this.0,
                flags as libc::c_short,
            ))?;
            spawned(libc::posix_spawnattr_setsigdefault(&mut this.0, &all))?;
            spawned(libc::posix_spawnattr_setsigmask(&mut this.0, &none))?;
        }
        Ok(this)
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: initialized in `new` and destroyed once.
        unsafe { libc::posix_spawnattr_destroy(&mut self.0) };
    }
}

/// Spawn `program` with `actions`, `attributes`, `argv` and `envp`.
///
/// # Safety
/// `argv` and `envp` must be NUL-terminated arrays of valid NUL-terminated C
/// string pointers pinned for the duration of the call, and every source
/// descriptor named in `actions` must stay live through the spawn.
pub unsafe fn spawn(
    program: &CStr,
    actions: &Actions,
    attributes: &Attributes,
    argv: &[*const libc::c_char],
    envp: &[*const libc::c_char],
) -> io::Result<libc::pid_t> {
    let mut pid: libc::pid_t = 0;
    // SAFETY: caller guarantees pinned NUL-terminated argv/envp and live action fds;
    // `actions` and `attributes` are initialized.
    spawned(unsafe {
        libc::posix_spawn(
            &mut pid,
            program.as_ptr(),
            &actions.0,
            &attributes.0,
            argv.as_ptr().cast(),
            envp.as_ptr().cast(),
        )
    })?;
    Ok(pid)
}
