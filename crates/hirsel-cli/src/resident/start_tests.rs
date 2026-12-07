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

#[test]
fn mode_and_routing_follow_t4_contract() {
    // Normal interactive host with a private runtime root auto-starts.
    assert_eq!(
        parse_mode(None, None, None, None, true),
        Ok(Mode::AutoStart)
    );
    // Explicit opt-out disables resident completely.
    assert_eq!(
        parse_mode(Some(b"1"), None, None, None, true),
        Ok(Mode::Disabled)
    );
    // Explicit 0 forces auto-start even under Buck2, CI, or minimal sandboxes.
    assert_eq!(
        parse_mode(
            Some(b"0"),
            Some(b"/scratch"),
            Some(b"/cwd"),
            Some(b"true"),
            false
        ),
        Ok(Mode::AutoStart)
    );
    // Invalid values refuse explicitly.
    for bogus in [&b""[..], b"true", b"false", b"yes", b"2"] {
        assert!(parse_mode(Some(bogus), None, None, None, true).is_err());
    }
    // Buck2 actions, CI, and sandboxes without a private runtime root suppress auto-start.
    assert_eq!(
        parse_mode(None, Some(b"/buck/scratch"), None, None, true),
        Ok(Mode::AutoConnectOnly)
    );
    assert_eq!(
        parse_mode(None, None, Some(b"/test/cwd"), None, true),
        Ok(Mode::AutoConnectOnly)
    );
    assert_eq!(
        parse_mode(None, None, None, Some(b"true"), true),
        Ok(Mode::AutoConnectOnly)
    );
    assert_eq!(
        parse_mode(None, None, None, Some(b"false"), true),
        Ok(Mode::AutoStart)
    );
    assert_eq!(
        parse_mode(None, None, None, None, false),
        Ok(Mode::AutoConnectOnly)
    );

    // Routing: check, build, run, test (including --fixture) route; --workspace and --remote do not.
    let s = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert!(route(&s(&["check", "app"])).is_some_and(|r| r.retryable && !r.is_test));
    assert!(route(&s(&["build", "app"])).is_some_and(|r| r.retryable && !r.is_test));
    assert!(route(&s(&["run", "app"])).is_some_and(|r| r.retryable && !r.is_test));
    assert!(route(&s(&["test", "app"])).is_some_and(|r| !r.retryable && r.is_test));
    assert!(
        route(&s(&["test", "app", "--fixture", "data=fixtures"]))
            .is_some_and(|r| !r.retryable && r.is_test)
    );
    assert!(route(&s(&["check", "--workspace", "."])).is_none());
    assert!(route(&s(&["build", "--workspace", "."])).is_none());
    assert!(route(&s(&["test", "--workspace", "."])).is_none());
    assert!(route(&s(&["test", "app", "--remote", "https://runner.test"])).is_none());
}

#[test]
fn loader_variables_are_startup_variables() {
    let env = |pairs: &[(&str, &str)]| -> Vec<(Vec<u8>, Vec<u8>)> {
        pairs
            .iter()
            .map(|(n, v)| (n.as_bytes().to_vec(), v.as_bytes().to_vec()))
            .collect()
    };
    let base = env(&[("PATH", "/usr/bin"), ("HOME", "/h/a")]);
    let digest = startup_digest(&base);
    // A request's own variables are the client's: they never mismatch.
    assert_eq!(
        startup_digest(&env(&[("PATH", "/bin"), ("HOME", "/h/b"), ("LDX", "1")])),
        digest
    );
    // The loader reads these before `main`, so a server started without them
    // would answer a traced or preloaded client from an untraced process.
    for name in [
        "LD_DEBUG",
        "LD_DEBUG_OUTPUT",
        "LD_LIBRARY_PATH",
        "LD_PRELOAD",
        "LD_AUDIT",
        "LD_BIND_NOW",
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "GLIBC_TUNABLES",
    ] {
        let mut set = base.clone();
        set.push((name.as_bytes().to_vec(), b"libs".to_vec()));
        let traced = startup_digest(&set);
        assert_ne!(traced, digest, "{name}");
        set.last_mut().unwrap().1 = b"files".to_vec();
        assert_ne!(startup_digest(&set), traced, "{name} value");
    }
    for name in STARTUP_VARIABLES {
        let mut set = base.clone();
        set.push((name.as_bytes().to_vec(), b"1".to_vec()));
        assert_ne!(startup_digest(&set), digest, "{name}");
    }
    // Order is the environment's, not the startup state's.
    let one = env(&[("LD_DEBUG", "libs"), ("LD_DEBUG_OUTPUT", "/t/l")]);
    let other = env(&[("LD_DEBUG_OUTPUT", "/t/l"), ("LD_DEBUG", "libs")]);
    assert_eq!(startup_digest(&one), startup_digest(&other));
}
