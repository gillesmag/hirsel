use std::{fs::File, io, path::Path};

#[cfg(target_os = "linux")]
use std::os::{fd::AsFd, unix::fs::OpenOptionsExt};

/// For a missing destination, inspect the nearest directory its creation would write to.
#[cfg(target_os = "linux")]
pub(crate) fn destination(path: &Path) -> Option<&'static str> {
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
pub(crate) fn destination(_: &Path) -> Option<&'static str> {
    None
}

#[cfg(not(target_os = "linux"))]
fn inspect_destination(_: &Path) -> io::Result<Option<&'static str>> {
    Ok(None)
}

#[cfg(target_os = "linux")]
fn opened(file: &File) -> io::Result<Option<&'static str>> {
    #[cfg(test)]
    if let Some(probe) = TEST_MOUNT.get() {
        return probe(file);
    }
    hirsel_rt_host::host::linux::wsl_mount::windows_backed(file.as_fd())
}

#[cfg(not(target_os = "linux"))]
fn opened(_: &File) -> io::Result<Option<&'static str>> {
    Ok(None)
}

pub(crate) fn reject_destination(path: &Path, use_for: &str) -> io::Result<()> {
    reject(path, use_for, inspect_destination(path)?)
}

pub(crate) fn reject_opened(path: &Path, use_for: &str, directory: &File) -> io::Result<()> {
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

#[cfg(all(test, target_os = "linux"))]
type Probe = fn(&File) -> io::Result<Option<&'static str>>;

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static TEST_MOUNT: std::cell::Cell<Option<Probe>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn with_test_mount<T>(probe: Probe, check: impl FnOnce() -> T) -> T {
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

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn test_windows_drive(file: &File) -> io::Result<Option<&'static str>> {
    let mounted = std::fs::read_link(hirsel_host_tools::fd_path(file)?)?;
    Ok(mounted
        .components()
        .any(|part| part.as_os_str() == "Windows drive")
        .then_some("9p"))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use crate::cli_tools::{Scaffold, new_package};
    #[test]
    fn wsl_scaffold_warns_once_and_refuses_place_without_writes() {
        use std::{fs, os::unix::fs::symlink};

        let temp = tempfile::tempdir().unwrap();
        let windows = temp.path().join("Windows drive");
        let alias = temp.path().join("alias");
        fs::create_dir(&windows).unwrap();
        symlink(&windows, &alias).unwrap();
        let nested = alias.join("nested").join("notes");
        super::with_test_mount(super::test_windows_drive, || {
            for path in [&nested, &alias] {
                let error = new_package(path.to_str().unwrap(), Scaffold::Place).unwrap_err();
                assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
                assert_eq!(
                    error.to_string(),
                    format!(
                        "Cannot create a Place at {} on a Windows-backed WSL mount (9p). Create it under ~/src on the distro filesystem.",
                        path.display()
                    )
                );
                assert!(fs::read_dir(&windows).unwrap().next().is_none());
            }

            let (created, output) = hirsel_guard::output::capture(|| {
                new_package(nested.to_str().unwrap(), Scaffold::Application)
            });
            created.unwrap().unwrap();
            let warning = std::str::from_utf8(&output.err).unwrap();
            assert_eq!(
                warning,
                format!(
                    "warning: {} is on a Windows-backed WSL mount (9p). Use ~/src on the distro filesystem for Hirsel projects.\n",
                    nested.display()
                )
            );
            assert!(nested.join("hirsel.hcfg").is_file());
            assert!(nested.join("hirsel.lock").is_file());
            assert!(nested.join("main.hirsel").is_file());
            assert!(!nested.join(".dev-issuer.jwk").exists());
        });

        let native = temp.path().join("native");
        fs::create_dir(&native).unwrap();
        let native_alias = temp.path().join("native-alias");
        symlink(&native, &native_alias).unwrap();
        let (created, output) = hirsel_guard::output::capture(|| {
            new_package(native_alias.to_str().unwrap(), Scaffold::Place)
        });
        created.unwrap().unwrap();
        assert!(output.err.is_empty());
        assert!(native.join(".dev-issuer.jwk").is_file());
    }
}
