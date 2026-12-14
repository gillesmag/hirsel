use super::NativeStop;
use std::process::Command;

pub fn command(command: &mut Command) -> Result<Vec<u8>, NativeStop> {
    command_stdout(command, Command::output)
}

fn command_stdout(
    command: &mut Command,
    output: impl FnOnce(&mut Command) -> std::io::Result<std::process::Output>,
) -> Result<Vec<u8>, NativeStop> {
    let result = output(command).map_err(|e| NativeStop::Link(format!("run {command:?}: {e}")))?;
    if !result.status.success() {
        return Err(NativeStop::Link(crate::tool_inputs::tool_failure(
            format_args!("{command:?}"),
            command.get_program(),
            &result,
        )));
    }
    Ok(result.stdout)
}

pub(super) fn linker_command(command: &mut Command) -> Result<Vec<u8>, NativeStop> {
    #[cfg(target_os = "linux")]
    if let Some(path) = hirsel_core_ids::dev_diag::DevDiag::CanaryRusageLog.get() {
        return command_stdout(command, |command| {
            output_with_rusage(command, std::path::Path::new(&path))
        });
    }
    self::command(command)
}

#[cfg(target_os = "linux")]
fn output_with_rusage(
    command: &mut Command,
    log: &std::path::Path,
) -> std::io::Result<std::process::Output> {
    use std::fs::OpenOptions;
    use std::io::{self, Read, Write};
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::{ExitStatus, Output, Stdio};

    let mut log = OpenOptions::new().append(true).open(log)?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let stdout_pipe = child.stdout.take().unwrap();
    let mut stderr_pipe = child.stderr.take().unwrap();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let streams = std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let mut pipe = stdout_pipe;
            pipe.read_to_end(&mut stdout)
        });
        let result = stderr_pipe.read_to_end(&mut stderr);
        drop(stderr_pipe);
        reader.join().unwrap().and(result)
    });

    let mut status = 0;
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    loop {
        // SAFETY: this is our unreaped child and both out pointers are valid.
        // Nothing else waits on Child. Dropping it doesn't wait a second time.
        if unsafe { libc::wait4(pid.cast_signed(), &mut status, 0, usage.as_mut_ptr()) } >= 0 {
            break;
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    // SAFETY: a successful blocking wait4 filled usage for this child.
    let peak = unsafe { usage.assume_init() }.ru_maxrss;
    log.write_all(format!("{pid} {peak}\n").as_bytes())?;
    streams?;
    Ok(Output {
        status: ExitStatus::from_raw(status),
        stdout,
        stderr,
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn wait4_records_child_pid_and_peak() {
    let log = tempfile::NamedTempFile::new().unwrap();
    #[expect(clippy::disallowed_methods, reason = "exercise a fixture child")]
    let mut command = Command::new("/bin/sh");
    command.args(["-c", r#"printf '%s\n' "$$"; printf 'stderr\n' >&2; exit 7"#]);
    let output = output_with_rusage(&mut command, log.path()).unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stderr, b"stderr\n");
    let record = std::fs::read_to_string(log.path()).unwrap();
    let (pid, peak) = record.trim_end().split_once(' ').unwrap();
    assert_eq!(pid.as_bytes(), output.stdout.trim_ascii_end());
    assert!(peak.parse::<u64>().unwrap() > 0);
}
