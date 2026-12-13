use std::{
    fmt,
    io::{self, Read},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

// Value codec: DescribeError tag u32 + Room.requested u64 + Room.available u64.
pub const PLACE_CAPACITY_ERR_LEN: u64 = 4 + 8 + 8;

#[derive(Debug)]
pub enum DescribeError {
    PlaceTimedOut { status: ExitStatus, stderr: Vec<u8> },
    PlaceError(Vec<u8>),
    FailedExit { status: ExitStatus, stderr: Vec<u8> },
    ResponseTooLarge,
    Io(io::Error),
}
impl fmt::Display for DescribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PlaceError(bytes) => match hirsel_sdk::place_error(bytes) {
                Ok(text) => write!(f, "place registration failed: {text}"),
                Err(error) => write!(f, "place registration failed ({error})"),
            },
            Self::PlaceTimedOut { status, stderr } | Self::FailedExit { status, stderr } => {
                let reason = match self {
                    Self::PlaceTimedOut { .. } => "PlaceTimedOut",
                    _ => "describe child failed",
                };
                write!(f, "{reason} ({status})")?;
                let stderr = String::from_utf8_lossy(stderr);
                if !stderr.trim().is_empty() {
                    write!(f, ": {}", stderr.trim_end())?;
                }
                Ok(())
            }
            Self::ResponseTooLarge => f.write_str("describe response exceeds n_place"),
            Self::Io(error) => error.fmt(f),
        }
    }
}
impl std::error::Error for DescribeError {}
impl From<io::Error> for DescribeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

struct Running {
    child: Child,
    reaped: bool,
}
impl Drop for Running {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

pub(crate) fn describe_child(
    executable: &Path,
    n_place: u64,
    timeout: Duration,
) -> Result<Vec<u8>, DescribeError> {
    describe_child_at(executable, n_place, timeout, None, &[])
}

pub fn describe_child_at(
    executable: &Path,
    n_place: u64,
    timeout: Duration,
    workdir: Option<&Path>,
    exec: &[String],
) -> Result<Vec<u8>, DescribeError> {
    if let Some(recipe) = packed_module_recipe(executable) {
        let abs = std::path::absolute(executable)?;
        let sibling = || {
            io::Error::new(
                io::ErrorKind::NotFound,
                "packed Place module has no sibling launcher code store",
            )
        };
        let objects = abs.parent().and_then(Path::parent).ok_or_else(sibling)?;
        let code = objects
            .parent()
            .map(|state| state.join("code"))
            .filter(|path| path.is_dir())
            .ok_or_else(sibling)?;
        let assembly = abs
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| hirsel_core_driver::native::recipe_build::parse_root(name).ok())
            .ok_or_else(sibling)?;
        let record = crate::launcher::objects::read_assembly(
            &objects.join("assemblies").join(assembly.to_string()),
            assembly,
        )?;
        if record.recipe != recipe || !record.packed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "packed Place module differs from its assembly record",
            )
            .into());
        }
        let recipe = hirsel_core_ir::release_recipe::ObjectRef {
            hash: recipe,
            len: record.recipe_len,
        };
        return describe_packed_module(&code, recipe, record.decoded_bytes, &abs, n_place, timeout);
    }
    child(executable, n_place, timeout, None, workdir, exec)
}

pub fn packed_module_recipe(path: &Path) -> Option<hirsel_core_ids::ContentHash> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0u8; 120];
    file.read_exact(&mut header).ok()?;
    if header[..hirsel_mod::MAGIC.len()] != hirsel_mod::MAGIC {
        return None;
    }
    Some(hirsel_core_ids::ContentHash(
        header[88..120].try_into().ok()?,
    ))
}

pub(crate) fn describe_packed_module(
    code: &Path,
    recipe: hirsel_core_ir::release_recipe::ObjectRef,
    decoded_bytes: u64,
    module: &Path,
    n_place: u64,
    timeout: Duration,
) -> Result<Vec<u8>, DescribeError> {
    let pack_host = crate::operator_cli::installed("pack_host")
        .map_err(|error| io::Error::other(error.to_string()))?;
    let mut command = crate::child_env::command(pack_host, crate::child_env::Kind::Helper);
    command
        .arg("--describe")
        .arg(code)
        .arg(recipe.hash.to_string())
        .arg(recipe.len.to_string())
        .arg(decoded_bytes.to_string())
        .arg(module)
        .arg(n_place.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    run_bounded(command, n_place, timeout)
}

pub(crate) fn preview_child(
    executable: &Path,
    n_place: u64,
    timeout: Duration,
    old: &[u8],
) -> Result<Vec<u8>, DescribeError> {
    preview_child_at(executable, n_place, timeout, old, None, &[])
}

pub fn preview_child_at(
    executable: &Path,
    n_place: u64,
    timeout: Duration,
    old: &[u8],
    workdir: Option<&Path>,
    exec: &[String],
) -> Result<Vec<u8>, DescribeError> {
    if old.len() as u64 > n_place {
        return Err(DescribeError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "preview input exceeds n_place",
        )));
    }
    child(executable, n_place, timeout, Some(old), workdir, exec)
}

fn child(
    executable: &Path,
    n_place: u64,
    timeout: Duration,
    old: Option<&[u8]>,
    workdir: Option<&Path>,
    exec: &[String],
) -> Result<Vec<u8>, DescribeError> {
    let (kind, stdin) = if let Some(old) = old {
        use std::io::{Seek, Write};
        let mut input = tempfile::tempfile()?;
        input.write_all(old)?;
        input.rewind()?;
        ("--hirsel-preview", Stdio::from(input))
    } else {
        ("--hirsel-describe", Stdio::null())
    };
    let mut command = crate::child_env::command(
        std::path::absolute(executable)?,
        crate::child_env::Kind::Inspection,
    );
    if let Some(workdir) = workdir {
        command.current_dir(workdir);
    }
    command
        .args(exec)
        .arg(format!("--hirsel-n-place={n_place}"))
        .arg(kind)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if std::env::var_os("LISTEN_FDS").is_some() {
        // SAFETY: fcntl changes only the fd flags in the forked preview child.
        // The CLI normally sealed this fd at startup. This also covers the
        // library entry and hosts without close_range.
        unsafe {
            command.pre_exec(|| {
                if libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(libc::EBADF) {
                        return Err(error);
                    }
                }
                Ok(())
            });
        }
    }
    run_bounded(command, n_place, timeout)
}

fn nonblocking(pipe: &impl AsRawFd) -> io::Result<i32> {
    let fd = pipe.as_raw_fd();
    // SAFETY: this borrowed pipe remains live while its flags change.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

fn run_bounded(
    mut command: Command,
    n_place: u64,
    timeout: Duration,
) -> Result<Vec<u8>, DescribeError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "place timeout is too large"))?;
    let limit = usize::try_from(n_place.max(PLACE_CAPACITY_ERR_LEN)).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "n_place does not fit this host",
        )
    })?;
    let mut owner = Running {
        child: command.spawn()?,
        reaped: false,
    };
    let mut stdout = owner.child.stdout.take().expect("piped child stdout");
    let fd = nonblocking(&stdout)?;
    let mut stderr = owner.child.stderr.take();
    let mut stderr_fd = stderr.as_ref().map(nonblocking).transpose()?.unwrap_or(-1);
    let mut diagnostics = Vec::new();
    let mut output = Vec::new();
    let mut status = None;
    let mut eof = false;
    let mut scratch = [0; 8192];
    loop {
        if Instant::now() >= deadline {
            if !owner.reaped {
                let _ = owner.child.kill();
            }
            let status = owner.child.wait()?;
            owner.reaped = true;
            return Err(DescribeError::PlaceTimedOut {
                status,
                stderr: diagnostics,
            });
        }
        if stderr_fd >= 0 {
            match stderr
                .as_mut()
                .expect("piped child stderr")
                .read(&mut scratch)
            {
                Ok(0) => stderr_fd = -1,
                Ok(count) => {
                    let room = scratch.len() - diagnostics.len();
                    diagnostics.extend_from_slice(&scratch[..count.min(room)]);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                    ) =>
                {
                    ()
                }
                Err(error) => return Err(error.into()),
            }
        }
        if !eof {
            match stdout.read(&mut scratch) {
                Ok(0) => eof = true,
                Ok(count) => {
                    if count > limit.saturating_sub(output.len()) {
                        return Err(DescribeError::ResponseTooLarge);
                    }
                    output
                        .try_reserve(count)
                        .map_err(|e| io::Error::other(e.to_string()))?;
                    output.extend_from_slice(&scratch[..count]);
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => (),
                Err(error) => return Err(error.into()),
            }
        }
        if status.is_none() {
            status = owner.child.try_wait()?;
            owner.reaped = status.is_some();
        }
        if eof
            && stderr_fd < 0
            && let Some(status) = status
        {
            return match status.code() {
                Some(0) => Ok(output),
                Some(2) if stderr.is_none() || !output.is_empty() => {
                    Err(DescribeError::PlaceError(output))
                }
                _ => Err(DescribeError::FailedExit {
                    status,
                    stderr: diagnostics,
                }),
            };
        }
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(10))
            .as_millis() as i32;
        let mut poll = [
            libc::pollfd {
                fd: if eof { -1 } else { fd },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: stderr_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: poll borrows the two initialized descriptors for at most 10 ms.
        if unsafe { libc::poll(poll.as_mut_ptr(), 2, wait) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script(root: &Path, body: &str) -> std::path::PathBuf {
        let path = root.join("describe-child");
        let script = format!("#!/bin/sh\n{body}\n");
        hirsel_core_driver::executable::write(&path, script.as_bytes(), 0o700).unwrap();
        path
    }

    #[test]
    fn packed_describe_reports_child_stderr_and_status() {
        let root = tempfile::tempdir().unwrap();
        let script = script(
            root.path(),
            "printf 'describe diagnostic\\n' >&2; if [ \"$1\" = fail ]; then exit 70; fi; exec sleep 10",
        );
        for mode in ["fail", "timeout"] {
            let mut command = Command::new(&script);
            command
                .arg(mode)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let error = run_bounded(command, 4096, Duration::from_secs(1)).unwrap_err();
            let message = error.to_string();
            assert!(message.contains("describe diagnostic"), "{message}");
            if mode == "fail" {
                assert!(message.contains("exit status: 70"), "{message}");
            } else {
                assert!(
                    message.contains("PlaceTimedOut") && message.contains("signal: 9"),
                    "{message}"
                );
            }
        }
    }
    #[test]
    fn place_run_bounded_kills_and_reaps_after_stdout_closes() {
        let root = tempfile::tempdir().unwrap();
        let pid = root.path().join("describe-child.pid");
        let exec = [
            "-c".into(),
            "echo $$ > \"$1\"\nexec 1>&-\nexec python3 -c 'import time; time.sleep(2)'".into(),
            "describe-child".into(),
            pid.to_str().unwrap().into(),
        ];
        let start = Instant::now();
        assert!(matches!(
            child(
                Path::new("/bin/sh"),
                4096,
                Duration::from_millis(100),
                None,
                None,
                &exec,
            ),
            Err(DescribeError::PlaceTimedOut { .. })
        ));
        assert!(start.elapsed() < Duration::from_secs(1));
        let pid = std::fs::read_to_string(&pid).unwrap();
        assert!(
            crate::host::fixtures::zombie(pid.trim().parse().unwrap()).is_none(),
            "child was not reaped"
        );
    }
    #[test]
    fn place_capacity_error_is_intact_at_zero_and_one() {
        let root = tempfile::tempdir().unwrap();
        let mut error = vec![0; PLACE_CAPACITY_ERR_LEN as usize];
        error[4..12].copy_from_slice(&8u64.to_le_bytes());
        let escaped = error
            .iter()
            .map(|byte| format!("\\{byte:03o}"))
            .collect::<String>();
        let child = script(root.path(), &format!("printf '{escaped}'; exit 2"));
        for n_place in [0, 1] {
            match describe_child(&child, n_place, Duration::from_secs(1)) {
                Err(DescribeError::PlaceError(bytes)) => assert_eq!(bytes, error),
                other => panic!("n_place={n_place}: {other:?}"),
            }
        }
    }
    #[test]
    fn describe_child_drains_a_pipe_and_preserves_error_bytes() {
        let root = tempfile::tempdir().unwrap();
        let child = script(root.path(), "printf '%s' \"$1,$2\"; exit 2");
        match describe_child(&child, 100, Duration::from_secs(1)) {
            Err(DescribeError::PlaceError(bytes)) => {
                assert_eq!(bytes, b"--hirsel-n-place=100,--hirsel-describe")
            }
            other => panic!("{other:?}"),
        }
        let child = script(root.path(), "printf 'more than twenty bytes of output'");
        let result = describe_child(&child, 1, Duration::from_secs(1));
        assert!(
            matches!(result, Err(DescribeError::ResponseTooLarge)),
            "{result:?}"
        );
    }
    #[test]
    fn describe_child_at_forwards_exec_prefix_before_n_place_and_mode() {
        let root = tempfile::tempdir().unwrap();
        let child = script(root.path(), "printf '%s' \"$1|$2|$3|$4\"");
        let exec = [
            "--hirsel-exec=profiles.hcfg probe".into(),
            "--hirsel-exec=other.hcfg helper".into(),
        ];
        let output = describe_child_at(
            &child,
            256,
            Duration::from_secs(1),
            Some(root.path()),
            &exec,
        )
        .unwrap();
        assert_eq!(
            output,
            b"--hirsel-exec=profiles.hcfg probe|--hirsel-exec=other.hcfg helper|--hirsel-n-place=256|--hirsel-describe"
        );
    }
}

#[cfg(test)]
#[path = "describe_packed_law.rs"]
mod packed_law;
