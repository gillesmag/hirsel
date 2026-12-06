//! Files that are executed after they are written.
//!
//! Executing a file fails with ETXTBSY while any process holds it open for
//! writing. A writable descriptor opened in a multithreaded process is copied
//! into the child of every fork another thread makes before the child execs,
//! so a file written and then executed at once can be busy for a moment that
//! no `O_CLOEXEC` closes. The writer therefore runs on a thread with its own
//! descriptor table: no other thread's fork can copy its descriptor.
use std::fs::File;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Publish `bytes` at `path` with `mode`, atomically, from a private
/// descriptor table: no process other than this writer ever holds the file
/// open for writing.
pub fn write(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    write_from(path, bytes, None, mode)
}

/// Fill `file`, empty, with `bytes`: a reflink of `source`, a file holding
/// exactly those bytes, where the filesystem shares extents between them,
/// and otherwise one copy.
pub(crate) fn fill(file: &mut File, bytes: &[u8], source: Option<&File>) -> io::Result<()> {
    if let Some(source) = source
        && hirsel_host_tools::reflink(file, source)
    {
        return Ok(());
    }
    crate::store::write_bounded(file, &[bytes])
}

/// `write`, the bytes reflinked from `source` where it can be (`fill`).
pub(crate) fn write_from(
    path: &Path,
    bytes: &[u8],
    source: Option<&File>,
    mode: u32,
) -> io::Result<()> {
    write_with(path, mode, |file| fill(file, bytes, source))
}

/// Publish at `path`, its directory made, with `mode` the file `fill` writes,
/// as `write` does: a writer that produces its bytes as it goes holds no copy
/// of them.
pub(crate) fn write_with(
    path: &Path,
    mode: u32,
    fill: impl FnOnce(&mut File) -> io::Result<()> + Send,
) -> io::Result<()> {
    publish(path, mode, fill, false)
}

/// `write`, unless `path` already names a file, which it keeps: false then.
/// A reader that holds what the name holds (`collect::pin_file`) keeps it
/// named, where a replacing write would leave it holding an unnamed file.
pub(crate) fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<bool> {
    match publish(path, mode, |file| fill(file, bytes, None), true) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        written => written.map(|()| true),
    }
}

fn publish(
    path: &Path,
    mode: u32,
    fill: impl FnOnce(&mut File) -> io::Result<()> + Send,
    new: bool,
) -> io::Result<()> {
    let parent = output_directory(path)?;
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                hirsel_host_tools::private_descriptors()?;
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                fill(file.as_file_mut())?;
                file.as_file()
                    .set_permissions(std::fs::Permissions::from_mode(mode))?;
                let (_, staged) = file.into_parts();
                if new {
                    hirsel_host_tools::durable_publish_new(&staged, path)?;
                } else {
                    hirsel_host_tools::durable_publish(&staged, path)?;
                }
                staged.keep()?;
                Ok(())
            })
            .join()
            .map_err(|_| io::Error::other("the executable writer panicked"))?
    })
}

/// How a request reports that writing its executable to the output failed.
pub fn output_stop(error: &io::Error) -> String {
    format!("output: {error}")
}
/// Write a checked executable's `bytes` to `output`, its directory made,
/// reflinked from `source` where it can be (`fill`). The stored blob keeps
/// its own mode: only the delivered file is executable.
pub(crate) fn deliver(output: &Path, bytes: &[u8], source: Option<&File>) -> io::Result<()> {
    write_from(output, bytes, source, 0o755)
}

/// Make the directory `output` goes in, as cargo and go do for `-o`; a
/// failure names that directory.
pub(crate) fn output_directory(output: &Path) -> io::Result<&Path> {
    let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Ok(Path::new("."));
    };
    std::fs::create_dir_all(parent).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "cannot create the output directory {}: {error}",
                parent.display()
            ),
        )
    })?;
    Ok(parent)
}

#[cfg(test)]
mod tests {
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A file the driver writes runs at once while another thread forks: the
    /// fork never copies the writer's descriptor (no ETXTBSY).
    #[test]
    fn a_written_executable_runs_while_another_thread_forks() {
        let dir = tempfile::tempdir().unwrap();
        let search = std::env::var_os("PATH").unwrap_or_default();
        let true_path =
            hirsel_host_tools::find_program(std::path::Path::new("true"), &search).unwrap();
        let program = std::fs::read(&true_path).unwrap();
        let stop = AtomicBool::new(false);
        let busy = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    Command::new(&true_path).status().unwrap();
                }
            });
            let mut busy = 0;
            for i in 0..1000 {
                let path = dir.path().join(format!("p{i}"));
                super::write(&path, &program, 0o755).unwrap();
                match Command::new(&path).status() {
                    Err(e) if e.raw_os_error() == Some(libc::ETXTBSY) => busy += 1,
                    status => assert!(status.unwrap().success()),
                }
                std::fs::remove_file(&path).unwrap();
            }
            stop.store(true, Ordering::Relaxed);
            busy
        });
        assert_eq!(busy, 0, "runs refused with ETXTBSY");
    }
}
