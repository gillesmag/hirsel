use super::*;
use std::ffi::CString;
use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd};
use std::os::unix::fs::symlink;

#[test]
fn confined_bind_without_unshare() {
    let thread = std::thread::current();
    if hirsel_test_platform::process::run_isolated(thread.name().unwrap()) {
        return;
    }
    let insn = |code: u32, jt: u8, jf: u8, k: u32| libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    let ret = libc::BPF_RET | libc::BPF_K;
    // Refuse both `unshare` and process-creating syscalls (`fork`/`vfork` and
    // non-`CLONE_THREAD` `clone`) so `probe` and `bind_in` are proven to bind
    // without `unshare(CLONE_FS)` and without spawning any child process.
    // `clone3` reports ENOSYS so libc falls back to `clone`, whose flags it checks.
    let denied: &[i64] = &[
        libc::SYS_unshare,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_fork,
        #[cfg(target_arch = "x86_64")]
        libc::SYS_vfork,
    ];
    let mut filter = Vec::with_capacity(denied.len() + 8);
    filter.push(insn(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0));
    let deny_index = 1 + denied.len() + 5;
    for (idx, &nr) in denied.iter().enumerate() {
        let jt = (deny_index - (idx + 2)) as u8;
        filter.push(insn(
            libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
            jt,
            0,
            nr as u32,
        ));
    }
    filter.push(insn(
        libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
        0,
        1,
        libc::SYS_clone3 as u32,
    ));
    filter.push(insn(
        ret,
        0,
        0,
        libc::SECCOMP_RET_ERRNO | libc::ENOSYS as u32,
    ));
    filter.push(insn(
        libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
        0,
        3,
        libc::SYS_clone as u32,
    ));
    filter.push(insn(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 16));
    filter.push(insn(
        libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K,
        1,
        0,
        libc::CLONE_THREAD as u32,
    ));
    filter.push(insn(
        ret,
        0,
        0,
        libc::SECCOMP_RET_ERRNO | libc::EPERM as u32,
    ));
    filter.push(insn(ret, 0, 0, libc::SECCOMP_RET_ALLOW));
    let program = libc::sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: the kernel copies this live filter. New helpers inherit it.
    unsafe {
        super::super::checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)).unwrap();
        super::super::checked(libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &program,
        ))
        .unwrap();
    }
    // SAFETY: the filter refuses both `unshare` and `fork`.
    assert_eq!(unsafe { libc::unshare(libc::CLONE_FS) }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));
    assert_eq!(unsafe { libc::fork() }, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));
    let cwd = std::env::current_dir().unwrap();
    probe().unwrap();
    let private = PrivateDir::new().unwrap();
    let deep = private.0.join("d".repeat(MAX_PATH_BYTES + 1));
    std::fs::create_dir(&deep).unwrap();
    let root = File::open(&private.0).unwrap();
    let name = CString::new(deep.file_name().unwrap().as_encoded_bytes()).unwrap();
    let dir = open_beneath(root.as_fd(), &name, host::DIRECTORY).unwrap();
    let pinned = private.0.join("held");
    std::fs::rename(&deep, &pinned).unwrap();
    symlink(&private.0, &deep).unwrap();
    assert!(open_beneath(root.as_fd(), &name, host::DIRECTORY).is_err());
    let leaf = CString::new("x".repeat(MAX_PATH_BYTES)).unwrap();
    let socket = || {
        // SAFETY: socket returns a fresh descriptor on success.
        let raw = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
        assert!(raw >= 0);
        unsafe { OwnedFd::from_raw_fd(raw) }
    };
    let listener = socket();
    bind_in(listener.as_fd(), dir.as_fd(), &leaf).unwrap();
    assert!(!private.0.join(leaf.to_str().unwrap()).exists());
    assert_eq!(
        bind_in(socket().as_fd(), dir.as_fd(), &leaf)
            .unwrap_err()
            .raw_os_error(),
        Some(libc::EADDRINUSE)
    );
    symlink(leaf.to_str().unwrap(), pinned.join("link")).unwrap();
    assert_eq!(
        bind_in(socket().as_fd(), dir.as_fd(), c"link")
            .unwrap_err()
            .raw_os_error(),
        Some(libc::EADDRINUSE)
    );
    assert!(host::connect_pinned(dir.as_fd(), c"link").is_err());
    // SAFETY: listener is the socket bound above.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 1) }, 0);
    let mut client = host::connect_pinned(dir.as_fd(), &leaf).unwrap();
    client.write_all(b"pinned").unwrap();
    let mut data = [0; 6];
    UnixListener::from(listener)
        .accept()
        .unwrap()
        .0
        .read_exact(&mut data)
        .unwrap();
    assert_eq!(&data, b"pinned");
    assert_eq!(std::env::current_dir().unwrap(), cwd);
}
