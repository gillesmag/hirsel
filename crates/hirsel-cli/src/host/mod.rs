//! OS-specific process launch, filesystem notifications and test fixtures.
#[cfg(target_os = "linux")]
#[path = "linux/dev_watch.rs"]
pub(crate) mod dev_watch;
#[cfg(target_os = "macos")]
#[path = "darwin/dev_watch.rs"]
pub(crate) mod dev_watch;
#[cfg(target_os = "linux")]
#[path = "linux/spawn.rs"]
pub(crate) mod spawn;
#[cfg(target_os = "macos")]
#[path = "darwin/spawn.rs"]
pub(crate) mod spawn;

#[cfg(all(test, target_os = "linux"))]
#[path = "linux/mod.rs"]
pub(crate) mod fixtures;
#[cfg(all(test, target_os = "macos"))]
#[path = "darwin/mod.rs"]
pub(crate) mod fixtures;

/// Linux's fd path is short. A Darwin runtime directory can fill sun_path
/// by itself, so name only the leaf on a thread rooted at the held directory.
pub(crate) fn with_socket_path<T: Send>(
    directory: &std::fs::File,
    leaf: &std::path::Path,
    operation: impl FnOnce(&std::path::Path) -> std::io::Result<T> + Send,
) -> std::io::Result<T> {
    let path = hirsel_host_tools::fd_path(directory)?.join(leaf);
    #[cfg(target_os = "macos")]
    if std::os::unix::net::SocketAddr::from_pathname(&path).is_err() {
        use std::os::fd::AsFd;
        return hirsel_core_net::unix::in_directory(directory.as_fd(), || operation(leaf));
    }
    operation(&path)
}

pub(crate) mod secret_prompt;

#[cfg(target_os = "linux")]
pub(crate) fn exchange_control_store(dir: &std::fs::File) -> std::io::Result<()> {
    // Both names are in the pinned state directory. Linux atomically exchanges
    // a nonempty directory with a regular file, without a missing-name interval.
    let fd = std::os::fd::AsRawFd::as_raw_fd(dir);
    let result = unsafe {
        libc::renameat2(
            fd,
            c"retired-control".as_ptr(),
            fd,
            c"store".as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    dir.sync_all()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn exchange_control_store(_: &std::fs::File) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Bare-Box activation requires Linux",
    ))
}
