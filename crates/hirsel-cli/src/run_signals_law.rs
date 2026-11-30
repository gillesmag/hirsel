//! Each CLI invocation owns a foreground group and a private entry socket.
//! The test runner stays outside every group it interrupts.
use super::Launch;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

static ENTRY_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn term_received(_: i32) {
    let fd = ENTRY_FD.load(std::sync::atomic::Ordering::Relaxed);
    // SAFETY: this fixture keeps the connected socket open until exit.
    unsafe { libc::write(fd, b"T".as_ptr().cast(), 1) };
}

const LAW: &str = "request::launch::signals_law::run_waits_for_its_entry";
const ROLE: &str = "HIRSEL_TEST_RUN_SIGNAL_ROLE";
const SOCKET: &str = "HIRSEL_TEST_RUN_SIGNAL_SOCKET";

#[test]
fn run_waits_for_its_entry() {
    let exe = std::env::current_exe().unwrap();
    match std::env::var(ROLE).as_deref() {
        Ok("cli") => {
            let code = Launch::execute(
                &[exe.into(), "--exact".into(), LAW.into()],
                &[(ROLE.into(), "entry".into())],
            )
            .unwrap();
            std::process::exit(code);
        }
        Ok("entry") => {
            if let Ok(parent) = std::env::var("HIRSEL_HOST_PID") {
                hirsel_rt_kernel::host::sys::exit_with_parent(parent.parse().unwrap()).unwrap();
            }
            let mut peer = UnixStream::connect(std::env::var_os(SOCKET).unwrap()).unwrap();
            ENTRY_FD.store(peer.as_raw_fd(), std::sync::atomic::Ordering::Relaxed);
            // SAFETY: only this isolated entry handles the signal.
            unsafe {
                libc::signal(
                    libc::SIGTERM,
                    term_received as *const () as libc::sighandler_t,
                )
            };
            peer.write_all(&std::process::id().to_ne_bytes()).unwrap();
            let mut code = [0];
            if peer.read_exact(&mut code).is_ok() {
                if code[0] == 143 {
                    // SAFETY: restore the default and terminate this fixture.
                    unsafe {
                        libc::signal(libc::SIGTERM, libc::SIG_DFL);
                        libc::raise(libc::SIGTERM);
                    }
                }
                std::process::exit(i32::from(code[0]));
            }
            return;
        }
        _ => {}
    }
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("entry.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    for (signal, group, expected) in [
        (0, false, 37),
        (libc::SIGTERM, false, 143),
        (libc::SIGHUP, false, 129),
        (libc::SIGINT, true, 130),
        (libc::SIGQUIT, true, 131),
        (libc::SIGKILL, false, 0),
    ] {
        let mut cli = Command::new(&exe)
            .args(["--exact", LAW])
            .env(ROLE, "cli")
            .env(SOCKET, &socket)
            .process_group(0)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let (mut entry, _) = listener.accept().unwrap();
        entry
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut pid = [0; 4];
        entry.read_exact(&mut pid).unwrap();
        let pid = u32::from_ne_bytes(pid) as libc::pid_t;
        let cli_pid = cli.id() as libc::pid_t;
        // SAFETY: the live entry reported its own pid on our private socket.
        assert_eq!(unsafe { libc::getpgid(pid) }, cli_pid);
        if signal == 0 {
            entry.write_all(&[37]).unwrap();
        } else {
            let target = if group { -cli_pid } else { cli_pid };
            // SAFETY: the unreaped CLI leads the group created by this test.
            assert_eq!(unsafe { libc::kill(target, signal) }, 0);
        }
        if signal == libc::SIGTERM {
            let mut ack = [0];
            entry.read_exact(&mut ack).unwrap();
            assert_eq!(&ack, b"T");
            assert!(cli.try_wait().unwrap().is_none());
            entry.write_all(&[143]).unwrap();
        }
        // Socket EOF proves the entry ended, including when only the CLI
        // received SIGKILL. Dropping our socket releases a surviving fixture.
        assert_eq!(entry.read(&mut [0]).unwrap(), 0, "signal {signal}");
        let status = cli.wait().unwrap();
        if signal == libc::SIGKILL {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(status.signal(), Some(signal));
        } else {
            assert_eq!(status.code(), Some(expected), "signal {signal}");
        }
    }
}
