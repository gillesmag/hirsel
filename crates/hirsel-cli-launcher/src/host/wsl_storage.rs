use std::{fs::File, io, path::Path};

#[cfg(target_os = "linux")]
use std::os::{fd::AsFd, unix::fs::OpenOptionsExt};

/// For a missing destination, inspect the nearest directory its creation would write to.
#[cfg(target_os = "linux")]
pub fn destination(path: &Path) -> Option<&'static str> {
    inspect_destination(path).ok().flatten()
}

#[cfg(target_os = "linux")]
fn inspect_destination(path: &Path) -> io::Result<Option<&'static str>> {
    for parent in path.ancestors() {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        match File::options()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY)
            .open(parent)
        {
            Ok(dir) => return opened(&dir),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            // The caller reports its usual path or permission error.
            Err(_) => return Ok(None),
        }
    }
    Ok(None)
}

#[cfg(not(target_os = "linux"))]
pub fn destination(_: &Path) -> Option<&'static str> {
    None
}

#[cfg(not(target_os = "linux"))]
fn inspect_destination(_: &Path) -> io::Result<Option<&'static str>> {
    Ok(None)
}

#[cfg(target_os = "linux")]
fn opened(file: &File) -> io::Result<Option<&'static str>> {
    #[cfg(any(test, feature = "host-test-fixtures"))]
    if let Some(probe) = TEST_MOUNT.get() {
        return probe(file);
    }
    hirsel_rt_host::host::linux::wsl_mount::windows_backed(file.as_fd())
}

#[cfg(not(target_os = "linux"))]
fn opened(_: &File) -> io::Result<Option<&'static str>> {
    Ok(None)
}

pub fn reject_destination(path: &Path, use_for: &str) -> io::Result<()> {
    reject(path, use_for, inspect_destination(path)?)
}

pub fn reject_opened(path: &Path, use_for: &str, directory: &File) -> io::Result<()> {
    reject(path, use_for, opened(directory)?)
}

pub(crate) fn create_store_dir_all(path: &Path) -> io::Result<()> {
    use rustix::fs::{Mode, OFlags, open};

    reject_destination(path, "Store")?;
    std::fs::create_dir_all(path)?;
    let dir = open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    reject_opened(path, "Store", &File::from(dir))
}

fn reject(path: &Path, use_for: &str, mount: Option<&str>) -> io::Result<()> {
    if let Some(kind) = mount {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "Cannot write {use_for} at {} on a Windows-backed WSL mount ({kind}). Use a directory under ~/src on the distro filesystem.",
                path.display()
            ),
        ));
    }
    Ok(())
}

#[cfg(all(any(test, feature = "host-test-fixtures"), target_os = "linux"))]
type Probe = fn(&File) -> io::Result<Option<&'static str>>;

#[cfg(all(any(test, feature = "host-test-fixtures"), target_os = "linux"))]
thread_local! {
    static TEST_MOUNT: std::cell::Cell<Option<Probe>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(any(test, feature = "host-test-fixtures"), target_os = "linux"))]
pub fn with_test_mount<T>(probe: Probe, check: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_MOUNT.set(None);
        }
    }
    assert!(TEST_MOUNT.replace(Some(probe)).is_none());
    let _reset = Reset;
    check()
}

#[cfg(all(any(test, feature = "host-test-fixtures"), target_os = "linux"))]
pub fn test_windows_drive(file: &File) -> io::Result<Option<&'static str>> {
    let mounted = std::fs::read_link(hirsel_host_tools::fd_path(file)?)?;
    Ok(mounted
        .components()
        .any(|part| part.as_os_str() == "Windows drive")
        .then_some("9p"))
}
