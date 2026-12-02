use super::{RawFd, SetupReport, SetupStep, errno, mem};

// The child runs on an inherited stack without access to the spawning
// process's locks, allocator or thread runtime. These helpers make only
// Linux syscalls or async-signal-safe libc calls and never unwind.
pub(super) unsafe fn execute(
    mut fds: [RawFd; 5],
    run: libc::pid_t,
    program: *const libc::c_char,
    argv: *const *const libc::c_char,
    envp: *const *const libc::c_char,
    terminal: bool,
    failure: Option<SetupStep>,
) -> ! {
    unsafe {
        let mut report = fds[0];
        inject(report, SetupStep::Stdio, failure);
        for (i, fd) in fds.iter_mut().enumerate() {
            if *fd <= 2 {
                let moved = libc::fcntl(*fd, libc::F_DUPFD_CLOEXEC, 3);
                if moved < 0 {
                    failed(report, SetupStep::Stdio, errno());
                }
                *fd = moved;
                if i == 0 {
                    report = moved;
                }
            }
        }
        let [report, cwd, stdin, stdout, stderr] = fds;
        for (fd, target) in [(stdin, 0), (stdout, 1), (stderr, 2)] {
            if libc::dup3(fd, target, 0) < 0 {
                failed(report, SetupStep::Stdio, errno());
            }
        }

        inject(report, SetupStep::Cwd, failure);
        if libc::fchdir(cwd) < 0 {
            failed(report, SetupStep::Cwd, errno());
        }

        inject(report, SetupStep::Close, failure);
        let keep = report as u32;
        for (first, last) in [(3, keep - 1), (keep + 1, u32::MAX)] {
            if first <= last && libc::syscall(libc::SYS_close_range, first, last, 0u32) < 0 {
                failed(report, SetupStep::Close, errno());
            }
        }

        inject(report, SetupStep::Signals, failure);
        // The creating thread blocked signals before clone. Discard group
        // interrupts pending from the caller's group before restoring defaults.
        if libc::setsid() < 0 {
            failed(report, SetupStep::Signals, errno());
        }
        for sig in [libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP] {
            if libc::signal(sig, libc::SIG_IGN) == libc::SIG_ERR {
                failed(report, SetupStep::Signals, errno());
            }
        }
        // Linux x86_64 and aarch64 kernel sigaction: zero handler is SIG_DFL.
        // Use the kernel ABI to include 32 and 33, which glibc reserves and
        // refuses to reset. All fields, including restorer and mask, are zero.
        let action = [0u64; 4];
        for signal in 1..=64 {
            if signal != libc::SIGKILL
                && signal != libc::SIGSTOP
                && libc::syscall(
                    libc::SYS_rt_sigaction,
                    signal,
                    action.as_ptr(),
                    std::ptr::null::<u8>(),
                    8usize,
                ) < 0
            {
                failed(report, SetupStep::Signals, errno());
            }
        }
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0
            || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) < 0
        {
            failed(report, SetupStep::Signals, errno());
        }
        if libc::getppid() != run {
            failed(report, SetupStep::Signals, libc::ECHILD);
        }
        if terminal {
            inject(report, SetupStep::Terminal, failure);
            if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                failed(report, SetupStep::Terminal, errno());
            }
        }
        let empty = 0u64;
        if libc::syscall(
            libc::SYS_rt_sigprocmask,
            libc::SIG_SETMASK,
            &raw const empty,
            std::ptr::null::<u8>(),
            8usize,
        ) < 0
        {
            failed(report, SetupStep::Signals, errno());
        }

        inject(report, SetupStep::Exec, failure);
        libc::execve(program, argv, envp);
        failed(report, SetupStep::Exec, errno());
    }
}

unsafe fn inject(report: RawFd, step: SetupStep, failure: Option<SetupStep>) {
    if failure == Some(step) {
        unsafe { failed(report, step, libc::EIO) }
    }
}

unsafe fn failed(report: RawFd, step: SetupStep, error: libc::c_int) -> ! {
    let message = SetupReport {
        step: step as i32,
        errno: error,
    };
    // SAFETY: the pipe writer is pinned; the fixed record fits in PIPE_BUF.
    unsafe {
        while libc::write(
            report,
            (&raw const message).cast(),
            mem::size_of_val(&message),
        ) < 0
            && errno() == libc::EINTR
        {}
        libc::_exit(127);
    }
}
