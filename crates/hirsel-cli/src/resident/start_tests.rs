use super::*;
use std::io::Read;
use std::process::Stdio;

struct CleanupPid(libc::pid_t);

impl Drop for CleanupPid {
    fn drop(&mut self) {
        if self.0 > 0 {
            // SAFETY: terminates and reaps only this test's own child pid.
            unsafe {
                libc::kill(self.0, libc::SIGKILL);
                libc::waitpid(self.0, std::ptr::null_mut(), 0);
            }
        }
    }
}

fn read_pid(stream: &mut UnixStream) -> libc::pid_t {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).expect("child writes its pid");
        assert_eq!(n, 1, "child closed before writing pid");
        if byte[0] == b'\n' {
            break;
        }
        buf.push(byte[0]);
    }
    std::str::from_utf8(&buf)
        .unwrap()
        .trim()
        .parse()
        .expect("numeric pid")
}

#[test]
fn start_kills_and_reaps_unresponsive_child_on_timeout_and_keeps_healthy_daemon() {
    let (mut watch, child_end) = UnixStream::pair().unwrap();
    watch
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    #[expect(
        clippy::disallowed_methods,
        reason = "test spawns a fixed POSIX shell to verify child cleanup on timeout"
    )]
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", "printf '%s\\n' \"$$\"; exec sleep 60"])
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(child_end)))
        .stderr(Stdio::null());
    let mut pid = 0;
    let error = start_with(
        &mut cmd,
        5,
        || {
            if pid == 0 {
                pid = read_pid(&mut watch);
            }
            Err::<(), _>(io::Error::from(io::ErrorKind::ConnectionRefused))
        },
        || Ok(None),
    )
    .unwrap_err();
    let _cleanup = CleanupPid(pid);
    drop(cmd);
    assert!(error.to_string().contains("did not start"), "{error}");

    watch
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let mut probe = [0u8; 1];
    let eof = watch.read(&mut probe);
    assert!(
        matches!(eof, Ok(0)),
        "timed-out child (pid {pid}) should be killed and reaped (closing its stdout), got {eof:?}"
    );
    // SAFETY: waitpid with WNOHANG checks only this test's child pid.
    let waited = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    assert_eq!(
        waited, -1,
        "timed-out child (pid {pid}) should already be reaped"
    );
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ECHILD)
    );

    let (mut watch2, child_end2) = UnixStream::pair().unwrap();
    watch2
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    #[expect(
        clippy::disallowed_methods,
        reason = "test spawns a fixed POSIX shell to verify disarm keeps healthy child alive"
    )]
    let mut cmd2 = std::process::Command::new("/bin/sh");
    cmd2.args(["-c", "printf '%s\\n' \"$$\"; exec sleep 60"])
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(child_end2)))
        .stderr(Stdio::null());
    let mut pid2 = 0;
    start_with(
        &mut cmd2,
        5,
        || {
            pid2 = read_pid(&mut watch2);
            Ok(())
        },
        || Ok(None),
    )
    .unwrap();
    let _cleanup2 = CleanupPid(pid2);
    drop(cmd2);
    watch2
        .set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let still_alive = watch2.read(&mut probe);
    assert!(
        matches!(
            still_alive,
            Err(ref e)
                if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
        ),
        "disarmed healthy daemon (pid {pid2}) should still be running, got {still_alive:?}"
    );
}
