//! The `places` harness provider of `hirsel dev` and `hirsel test` (launch.md "Launcher
//! services"): the installed `places_harness` helper, which keeps one session's classes
//! and children in the platform host's own catalog code, and one connection to it per run.
use std::{
    io::{self, BufRead as _, BufReader},
    os::{
        fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd},
        unix::{net::UnixStream, process::CommandExt as _},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
};

pub struct Harness {
    helper: Child,
    dir: PathBuf,
}

impl Harness {
    /// Start `helper` in a fresh directory and wait until it listens.
    pub fn start(helper: &Path) -> io::Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "hirsel-places-{}-{}",
            std::process::id(),
            hirsel_core_ids::hex::encode(&nonce()?)
        ));
        std::fs::create_dir(&dir)?;
        let mut child = match Command::new(helper)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(io::Error::new(
                    e.kind(),
                    format!("start the places harness {}: {e}", helper.display()),
                ));
            }
        };
        let mut line = String::new();
        let ready = BufReader::new(child.stdout.take().expect("piped stdout"))
            .read_line(&mut line)
            .is_ok_and(|_| line == "ready\n");
        let harness = Self { helper: child, dir };
        if !ready {
            return Err(io::Error::other(
                "the places harness ended before it listened",
            ));
        }
        Ok(harness)
    }

    /// A new `places` stream, one run's connection to the harness.
    pub fn stream(&self) -> io::Result<UnixStream> {
        UnixStream::connect(self.dir.join("places.sock"))
    }

    /// Give `command`'s run its own `places` stream at the lowest free descriptor not
    /// below `floor`, which the caller keeps above every descriptor it moves into place.
    pub fn connect(&self, command: &mut Command, floor: RawFd) -> io::Result<()> {
        let stream = self.stream()?;
        // SAFETY: fcntl duplicates an open descriptor this function owns.
        let raw = unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_DUPFD_CLOEXEC, floor) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: F_DUPFD_CLOEXEC returned a descriptor no one else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        command.env(hirsel_core_ids::launch::PLACES_ENV, raw.to_string());
        // SAFETY: only an async-signal-safe fcntl runs after fork. The closure owns the
        // descriptor until Command has spawned its child.
        unsafe {
            command.pre_exec(move || {
                if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        Ok(())
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.helper.kill();
        let _ = self.helper.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn nonce() -> io::Result<[u8; 8]> {
    use io::Read as _;
    let mut bytes = [0; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}
