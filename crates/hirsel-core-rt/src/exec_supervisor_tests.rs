/// Exercise Linux session setup, pidfd custody, subreaping and descriptor isolation.
#[test]
fn exec_supervisor_preserves_inputs_and_only_reaps_its_children() {
    use std::process::Command;
    crate::openat2_required::require();
    const PROBE: &str = "HIRSEL_EXEC_SUPERVISOR_TEST_IMAGE";
    if let Some(image) = std::env::var_os(PROBE) {
        exec_supervisor_law(std::path::Path::new(&image));
        return;
    }
    let fixture = tempfile::tempdir().unwrap();
    let source = fixture.path().join("state.c");
    let image = fixture.path().join("state");
    std::fs::write(&source, include_str!("testdata/exec_supervisor.c")).unwrap();
    let compiled = Command::new("cc")
        .arg(&source)
        .arg("-o")
        .arg(&image)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    // Isolate the run-wide subreaper, signal dispositions and dumpability
    // from the parallel provider harness.
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes both fds. Only the isolated law acquires this tty.
    assert_eq!(
        unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        },
        0
    );
    let _master = unsafe { OwnedFd::from_raw_fd(master) };
    let slave = unsafe { OwnedFd::from_raw_fd(slave) };
    let mut command = Command::new(std::env::current_exe().unwrap());
    unsafe {
        command.pre_exec(move || {
            if libc::setsid() < 0 || libc::ioctl(slave.as_raw_fd(), libc::TIOCSCTTY, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let checked = command
        .args([
            "--exact",
            "provider_tests::exec_supervisor_preserves_inputs_and_only_reaps_its_children",
            "--nocapture",
        ])
        .env(PROBE, image)
        .output()
        .unwrap();
    assert!(
        checked.status.success(),
        "Exec law child {:?}\n{}\n{}",
        checked.status,
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
}

fn exec_supervisor_law(image: &std::path::Path) {
    use hirsel_rt_host::host::exec::{SetupStep, Signal, SpawnInput, Supervisor, Termination};
    use std::{
        ffi::CString,
        io::{Read, Write},
        os::fd::{AsRawFd, FromRawFd},
        sync::Arc,
    };

    fn wait(process: &mut hirsel_rt_host::host::exec::Process) -> Termination {
        let mut event = libc::pollfd {
            fd: process.pidfd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the owned process pins the fd and poll pins the event.
        assert_eq!(unsafe { libc::poll(&mut event, 1, -1) }, 1);
        process.try_wait().unwrap().unwrap()
    }

    fn read(pipe: OwnedFd) -> String {
        // SAFETY: this fixture exclusively owns the parent's pipe end.
        assert_eq!(
            unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, 0) },
            0
        );
        let mut result = String::new();
        File::from(pipe).read_to_string(&mut result).unwrap();
        result
    }

    fn reaped(pidfd: &OwnedFd) {
        // SAFETY: siginfo is the output buffer for the process pinned by pidfd.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            assert_eq!(
                libc::waitid(
                    libc::P_PIDFD,
                    pidfd.as_raw_fd() as u32,
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                ),
                -1
            );
        }
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    let foreground = || {
        let tty = File::open("/dev/tty").unwrap();
        unsafe { libc::tcgetpgrp(tty.as_raw_fd()) }
    };
    let caller_group = unsafe { libc::getpgrp() };
    assert_eq!(foreground(), caller_group);
    let system = image.parent().unwrap();
    let make = |argument: &str, piped| {
        let mut argv = vec![
            CString::new("probe argv0").unwrap(),
            CString::new(argument).unwrap(),
        ];
        if argument == "literal *" {
            argv.push(CString::new(system.as_os_str().as_encoded_bytes()).unwrap());
        }
        SpawnInput {
            image: Arc::from(
                CString::new(image.as_os_str().as_encoded_bytes())
                    .unwrap()
                    .into_boxed_c_str(),
            ),
            pin: None,
            cwd: File::open(system).unwrap().into(),
            argv,
            envp: vec![
                CString::new("A=fixed").unwrap(),
                CString::new("Z=caller").unwrap(),
            ],
            io: hirsel_core_net::exec::ChildIo::Streams(piped),
        }
    };

    // SAFETY: this isolated run owns its dispositions and current mask.
    unsafe {
        let mut chld: libc::sigaction = std::mem::zeroed();
        chld.sa_sigaction = libc::SIG_IGN;
        chld.sa_flags = libc::SA_NOCLDWAIT;
        assert_eq!(
            libc::sigaction(libc::SIGCHLD, &chld, std::ptr::null_mut()),
            0
        );
        assert_ne!(libc::signal(libc::SIGPIPE, libc::SIG_IGN), libc::SIG_ERR);
        assert_ne!(libc::signal(libc::SIGINT, libc::SIG_IGN), libc::SIG_ERR);
        let mut blocked = std::mem::zeroed();
        assert_eq!(libc::sigfillset(&mut blocked), 0);
        assert_eq!(
            libc::pthread_sigmask(libc::SIG_BLOCK, &blocked, std::ptr::null_mut()),
            0
        );
    }
    let supervisor = Supervisor::start(hirsel_rt_host::exec::probe).unwrap();
    let sentinel = File::open(image).unwrap();
    // SAFETY: isolate the high descriptor in this run for the FD leak tests.
    let sentinel = unsafe {
        let fd = libc::fcntl(sentinel.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 42);
        assert_eq!(fd, 42);
        assert_eq!(libc::fcntl(fd, libc::F_SETFD, 0), 0);
        OwnedFd::from_raw_fd(fd)
    };

    fn check(supervisor: &Supervisor, input: SpawnInput) -> OwnedFd {
        let mut started = supervisor.spawn(input).unwrap();
        // SAFETY: this fixture leads its own group and ignores SIGINT.
        // The child has execed with the default disposition and awaits input.
        unsafe {
            assert_eq!(libc::getpgrp(), libc::getpid());
            assert_eq!(libc::kill(0, libc::SIGINT), 0);
        }
        let mut stdin = File::from(started.stdin.take().unwrap());
        stdin.write_all(b"x").unwrap();
        drop(stdin);
        assert_eq!(read(started.stdout.take().unwrap()), "out");
        assert_eq!(read(started.stderr.take().unwrap()), "err");
        assert_eq!(wait(&mut started.process), Termination::Exited(37));
        let pinned = hirsel_rt_host::entry::duplicate(started.process.pidfd()).unwrap();
        // The parent can still independently observe this exact child after wait.
        let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
        assert_eq!(
            unsafe {
                libc::waitid(
                    libc::P_PIDFD,
                    pinned.as_raw_fd() as _,
                    &mut info,
                    libc::WEXITED | libc::WNOWAIT | libc::WNOHANG,
                )
            },
            0
        );
        assert_eq!(
            (info.si_code, unsafe { info.si_status() }),
            (libc::CLD_EXITED, 37)
        );
        assert_eq!(
            started.process.try_wait().unwrap(),
            Some(Termination::Exited(37))
        );
        started.process.signal(Signal::Kill).unwrap();
        pinned
    }
    let observed = check(&supervisor, make("literal *", [true; 3]));
    drop(supervisor);
    reaped(&observed);
    let original = [0, 1, 2].map(|fd| hirsel_rt_host::entry::duplicate(fd).unwrap());
    let close_standard = || {
        // SAFETY: this isolated run owns all three standard fd slots.
        for fd in 0..=2 {
            assert_eq!(unsafe { libc::close(fd) }, 0);
        }
    };
    let restore_standard = || {
        for (fd, saved) in original.iter().enumerate() {
            // SAFETY: saved holds the original of each standard fd.
            assert_eq!(
                unsafe { libc::dup2(saved.as_raw_fd(), fd as i32) },
                fd as i32
            );
        }
    };
    let supervisor = Supervisor::start(hirsel_rt_host::exec::probe).unwrap();
    let low_report_stdio = make("literal *", [true; 3]);
    close_standard();
    let low_cwd = make("literal *", [true; 3]);
    assert!(low_cwd.cwd.as_raw_fd() <= 2);
    drop(check(&supervisor, low_cwd));
    drop(check(&supervisor, low_report_stdio));
    drop(supervisor);
    restore_standard();
    let supervisor = Supervisor::start(hirsel_rt_host::exec::probe).unwrap();
    for step in [
        SetupStep::Stdio,
        SetupStep::Cwd,
        SetupStep::Close,
        SetupStep::Signals,
        SetupStep::Exec,
        SetupStep::Watch,
    ] {
        let error = supervisor
            .spawn_with(make("hold", [false; 3]), Some(step))
            .err()
            .unwrap();
        assert_eq!(
            (error.step, error.error.raw_os_error()),
            (Some(step), Some(libc::EIO))
        );
        assert!(supervisor.child_pids().is_empty());
    }
    // Invariant B: when the supervisor thread exits, its pending spawn and
    // every later spawn fail with ECHILD instead of waiting for it.
    let stranded = Supervisor::start(hirsel_rt_host::exec::probe).unwrap();
    for failure in [Some(SetupStep::Poller), None] {
        let error = stranded
            .spawn_with(make("hold", [false; 3]), failure)
            .err()
            .unwrap();
        assert_eq!(
            (error.step, error.error.raw_os_error()),
            (None, Some(libc::ECHILD))
        );
    }
    drop(stranded);

    fn byte(pipe: &mut File) -> u8 {
        let mut event = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut event, 1, 10000) }, 1);
        let mut received = [0];
        pipe.read_exact(&mut received).unwrap();
        received[0]
    }
    let mut sentinel_proc = supervisor.spawn(make("echo", [true, true, false])).unwrap();
    let mut ping = File::from(sentinel_proc.stdin.take().unwrap());
    let mut pong = File::from(sentinel_proc.stdout.take().unwrap());
    for mask in 0u8..8 {
        let mut child = supervisor
            .spawn(make("session", [1, 2, 4].map(|bit| mask & bit != 0)))
            .unwrap();
        assert_eq!(wait(&mut child.process), Termination::Exited(0));
    }
    let mut terminal = make("terminal", [false; 3]);
    terminal.io = hirsel_core_net::exec::ChildIo::Terminal {
        cols: 300,
        rows: 70,
    };
    let mut child = supervisor.spawn(terminal).unwrap();
    assert_eq!(wait(&mut child.process), Termination::Exited(0));
    assert_eq!(foreground(), caller_group);
    drop(child);
    let mut boundary = supervisor.spawn(make("other-group", [true; 3])).unwrap();
    let mut stdout = File::from(boundary.stdout.take().unwrap());
    let mut stderr = File::from(boundary.stderr.take().unwrap());
    assert_eq!(byte(&mut stdout), b'r');
    boundary.process.signal(Signal::Term).unwrap();
    assert_eq!(byte(&mut stderr), b'T');
    File::from(boundary.stdin.take().unwrap())
        .write_all(b"g")
        .unwrap();
    assert_eq!(byte(&mut stdout), b'g');
    assert_eq!(wait(&mut boundary.process), Termination::Exited(0));
    drop(boundary);
    ping.write_all(b"1").unwrap();
    assert_eq!(byte(&mut pong), b'1');

    let mut signalled = supervisor.spawn(make("hold", [false; 3])).unwrap();
    signalled.process.signal(Signal::Term).unwrap();
    assert_eq!(
        wait(&mut signalled.process),
        Termination::Signalled(libc::SIGTERM as u8)
    );
    drop(signalled);

    let orphaning = supervisor
        .spawn(make("orphan", [false, true, false]))
        .unwrap();
    let mut orphaning = orphaning;
    // The orphan still has stdout open until the subreaper kills it.
    let orphan = read(orphaning.stdout.take().unwrap())
        .trim()
        .parse::<i32>()
        .unwrap();
    assert_eq!(wait(&mut orphaning.process), Termination::Exited(0));
    drop(orphaning);
    assert_eq!(supervisor.orphan_checks(), vec![(orphan, true)]);

    ping.write_all(b"2").unwrap();
    assert_eq!(byte(&mut pong), b'2');
    drop(ping);
    assert_eq!(wait(&mut sentinel_proc.process), Termination::Exited(0));
    drop(sentinel_proc);
    let dropped = supervisor.spawn(make("hold", [false; 3])).unwrap();
    let dropped_fd = hirsel_rt_host::entry::duplicate(dropped.process.pidfd()).unwrap();
    drop(dropped);
    let during_stop = supervisor.spawn(make("hold", [false; 3])).unwrap();
    let during_stop_fd = hirsel_rt_host::entry::duplicate(during_stop.process.pidfd()).unwrap();
    drop(supervisor);
    reaped(&dropped_fd);
    reaped(&during_stop_fd);
    drop(during_stop);
    drop(sentinel);
    assert_eq!(foreground(), caller_group);
}
