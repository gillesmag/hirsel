//! The `places` harness provider of `hirsel dev` and `hirsel test` (launch.md "Launcher
//! services"): the installed `places_harness` helper, which keeps one session's classes
//! and children in the platform host's own catalog code, and one connection to it per run.
use std::{
    io::{self, BufRead as _, BufReader, Write as _},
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
    seed_grant: [u8; 16],
}

impl Harness {
    /// Start `helper` in a fresh directory and wait until it listens.
    pub fn start(helper: &Path, key: &[u8], body: &[u8], open_params: &[u64]) -> io::Result<Self> {
        let seed_grant = nonce()?;
        let dir = std::env::temp_dir().join(format!(
            "hirsel-places-{}-{}",
            std::process::id(),
            hirsel_core_ids::hex::encode(&nonce::<8>()?)
        ));
        std::fs::create_dir(&dir)?;
        let child = match Command::new(helper)
            .current_dir(&dir)
            .stdin(Stdio::piped())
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
        let mut harness = Self {
            helper: child,
            dir,
            seed_grant,
        };
        // std.codec's (Bytes, Bytes, List[u64], Inline[u8,16]). Closing stdin ends the helper's startup input.
        {
            let mut input = harness.helper.stdin.take().expect("piped stdin");
            for field in [key, body] {
                let len = u32::try_from(field.len()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidInput, "place seed field exceeds u32")
                })?;
                input.write_all(&len.to_le_bytes())?;
                input.write_all(field)?;
            }
            let count = u32::try_from(open_params.len()).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidInput, "open places list exceeds u32")
            })?;
            input.write_all(&count.to_le_bytes())?;
            for &param in open_params {
                input.write_all(&param.to_le_bytes())?;
            }
            input.write_all(&seed_grant)?;
        }
        let mut line = String::new();
        let ready = BufReader::new(harness.helper.stdout.take().expect("piped stdout"))
            .read_line(&mut line)
            .is_ok_and(|_| line == "ready\n");
        if !ready {
            return Err(io::Error::other(
                "the places harness ended before it listened",
            ));
        }
        Ok(harness)
    }

    /// A new `places` stream, one run's connection to the harness.
    pub fn stream(&self, seed: bool) -> io::Result<UnixStream> {
        let mut stream = UnixStream::connect(self.dir.join("places.sock"))?;
        // The host writes the image's grant before handing the stream to its execution.
        stream.write_all(&[u8::from(seed)])?;
        if seed {
            stream.write_all(&self.seed_grant)?;
        }
        Ok(stream)
    }

    /// Give `command`'s run its own `places` stream at the lowest free descriptor not
    /// below `floor`, which the caller keeps above every descriptor it moves into place.
    pub fn connect(&self, command: &mut Command, floor: RawFd, seed: bool) -> io::Result<()> {
        let stream = self.stream(seed)?;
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

fn nonce<const N: usize>() -> io::Result<[u8; N]> {
    use io::Read as _;
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}
