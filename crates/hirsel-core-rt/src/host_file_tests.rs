use crate::process::hirsel_core_run;
use hirsel_rt_host::{abi_host::*, entry::*, provider::*};
use hirsel_rt_kernel::{Context, cause, entry::*, object_abi, process::*, provider::*};
use std::{fs::File, os::fd::AsRawFd, ptr};

struct Track {
    provider: Provider,
    opens: usize,
    closes: usize,
    fd: i32,
    mode: String,
    sentinel: Option<File>,
}
unsafe extern "C" fn legacy_issue(state: *mut u8, request: *mut Request) -> Outcome {
    // SAFETY: fixture owns the tracker and OS provider throughout the run.
    unsafe {
        let t = &mut *state.cast::<Track>();
        let out = (t.provider.issue)(t.provider.state, request, 0).outcome;
        if (*request).operation == OPEN && out.error == IoError::OK {
            t.opens += 1;
            t.fd = (*t.provider.state.cast::<hirsel_rt_host::os::OsProvider>())
                .file_descriptor(out.value);
        }
        if (*request).operation == CLOSE {
            t.closes += 1;
            assert_eq!(t.closes, 1, "second provider close");
            assert_eq!(libc::fcntl(t.fd, libc::F_GETFD), -1);
            assert_eq!(
                std::io::Error::last_os_error().raw_os_error(),
                Some(libc::EBADF)
            );
            // In this isolated process the next open reuses the closed descriptor.
            // Grant teardown must leave that new owner intact.
            let sentinel = File::open("/dev/null").unwrap();
            assert_eq!(sentinel.as_raw_fd(), t.fd);
            t.sentinel = Some(sentinel);
            if t.mode == "close_error" {
                return Outcome {
                    error: IoError::from_errno(libc::EIO),
                    status: 1,
                    ..out
                };
            }
        }
        out
    }
}
unsafe extern "C" fn issue(state: *mut u8, request: *mut Request, _: u64) -> Step {
    Step {
        kind: STEP_DONE,
        outcome: legacy_issue(state, request),
        deadline_ns: 0,
    }
}
unsafe extern "C" fn deliver(state: *mut u8, request: *mut Request, out: Outcome) -> Outcome {
    // SAFETY: immutable fixture metadata; delivery failure follows committed OPEN.
    unsafe {
        if (*state.cast::<Track>()).mode == "delivery_failure" && (*request).operation == OPEN {
            Outcome { status: 1, ..out }
        } else {
            out
        }
    }
}
fn request(operation: u8) -> Request {
    Request {
        operation,
        mode: 1,
        handle: 0,
        path: b"file".as_ptr(),
        path_len: 4,
        buffer: Buffer {
            data: ptr::null_mut(),
            len: 0,
            capacity: 0,
        },
        site: 31,
    }
}
unsafe extern "C" fn entry(ctx: *mut Context, cfg: *const Config, _: *mut MainResult) -> u8 {
    // SAFETY: native fixture uses the same C exports and carrier as either emitter.
    unsafe {
        let track = (*cfg).scheduler.state.cast::<Track>();
        let mode = (*track).mode.clone();
        // Different from cfg.provider: the handle must retain this exact issuing
        // provider even after this local vtable disappears at entry return.
        let provider = Provider {
            state: track.cast(),
            wait: hirsel_rt_host::provider::immediate::wait,
            issue,
            resume: hirsel_rt_host::provider::immediate::resume,
            abort: hirsel_rt_host::provider::immediate::abort,
            deliver,
        };
        if mode == "refusal" {
            (*ctx).current.inject(1, true);
            let refused = object_abi::hirsel_core_alloc(
                ctx,
                ptr::null_mut(),
                8,
                8,
                8,
                false,
                hirsel_rt_kernel::block::PLAIN,
            );
            assert!(refused.pointer.is_null());
            assert_eq!((*ctx).current.attempts(), 1);
        }
        let mut open = request(OPEN);
        open.handle = hirsel_core_capability_handle(ctx, *(*cfg).grants);
        let opened = hirsel_core_host_file_open(ctx, &provider, &mut open);
        assert_eq!(opened.error, IoError::OK);
        assert_eq!((*track).opens, 1);
        if mode == "delivery_failure" {
            assert_eq!(opened.status, 1);
            assert_eq!((*track).closes, 1);
            return 0;
        }
        assert_eq!(opened.status, 0);
        let file = opened.value;
        let mut lock = request(TRY_LOCK);
        let locked = hirsel_core_host_file(ctx, file, &mut lock);
        assert_eq!((locked.error, locked.value), (IoError::OK, 1));
        if mode == "stop" {
            assert_eq!((*track).closes, 0);
            libc::write(2, b"open; cleanup skipped\n".as_ptr().cast(), 22);
            hirsel_rt_kernel::process::stop(b"HostFileFixture");
        }
        if mode == "failure" {
            hirsel_rt_kernel::causes::record(&mut *ctx, cause::Cause::new(cause::UNWRAP, 31));
        }
        if mode == "explicit" {
            assert_eq!(
                hirsel_core_host_file(ctx, file, &mut request(CLOSE)).error,
                IoError::OK
            );
        } else if mode == "cancelled_close" {
            (*ctx)
                .cancel_requested
                .store(true, std::sync::atomic::Ordering::Release);
            assert_eq!(
                hirsel_core_host_file(ctx, file, &mut request(CLOSE)).status,
                1
            );
        } else if mode != "teardown" {
            // Pending cancellation cannot interfere with mechanical cleanup.
            (*ctx)
                .cancel_requested
                .store(true, std::sync::atomic::Ordering::Release);
            hirsel_core_hostfile_drop(ctx, file);
        }
        if mode == "refusal" {
            assert_eq!(
                (*ctx).current.attempts(),
                1,
                "open/drop attempted admission"
            );
        }
        u8::from(mode == "failure" || mode == "cancelled_close")
    }
}

#[test]
fn dir_windows_backed_classifies_removed_open_directory() {
    use crate::provider_tests::Fixture;

    crate::openat2_required::require();
    let mut f = Fixture::new();
    let root = f.dir;
    let path = f.root.path().join("classify");
    std::fs::create_dir(&path).unwrap();
    let opened = f.simple(OPEN_DIR, root, b"classify", 0);
    assert_eq!(opened.error, IoError::OK);
    std::fs::remove_dir(&path).unwrap();
    let missing = f.simple(OPEN_DIR, root, b"classify", 0);
    assert_eq!(missing.error, IoError::from_errno(libc::ENOENT));
    let classified = f.simple(DIR_WINDOWS_BACKED, opened.value, b"", 0);
    assert_eq!(classified.error, IoError::OK);
    assert_eq!(classified.value, 0);
}

#[test]
#[ignore = "isolated descriptor-ownership fixture, invoked by parent tests"]
fn native_host_file_child() {
    crate::openat2_required::require();
    let root = std::env::var_os("HIRSEL_HOST_FILE_ROOT").unwrap();
    let root = std::path::Path::new(&root);
    use std::os::unix::ffi::OsStrExt;
    let bytes = root.as_os_str().as_bytes();
    let dirs = [View {
        data: bytes.as_ptr(),
        len: bytes.len(),
    }];
    let requirements = [Requirement {
        kind: DIR,
        index: 0,
    }];
    let sink = File::options().write(true).open("/dev/null").unwrap();
    let setup = OsConfig {
        directory_ops: std::ptr::null(),
        process_ops: std::ptr::null(),
        socket_activation: std::ptr::null(),
        secret_grants: core::ptr::null(),
        secret_grants_len: 0,
        env_patterns: hirsel_rt_kernel::process::View {
            data: std::ptr::null(),
            len: 0,
        },
        secret_ops: std::ptr::null(),
        env_ops: std::ptr::null(),
        exec_bindings: std::ptr::null(),
        exec_bindings_len: 0,
        exec_ops: std::ptr::null(),
        revision: std::ptr::null(),
        place: 0,
        compiler_ops: std::ptr::null(),
        stdin_secret_ops: std::ptr::null(),
        cred_ops: std::ptr::null(),
        loaders: std::ptr::null(),
        places_ops: std::ptr::null(),
        place_ops: std::ptr::null(),
        workers: 0,
        foreign_pins: std::ptr::null(),
        foreign_pins_len: 0,
        cred_grants: std::ptr::null(),
        cred_grants_len: 0,
        target: hirsel_rt_kernel::process::View {
            data: std::ptr::null(),
            len: 0,
        },
        root_limit: 4096,
        args: ptr::null(),
        args_len: 0,
        directories: dirs.as_ptr(),
        directories_len: 1,
        grant_mask: 0,
        stdout_fd: sink.as_raw_fd(),
        stderr_fd: sink.as_raw_fd(),
        parameters: requirements.as_ptr(),
        parameters_len: 1,
        net_rules: std::ptr::null(),
        net_rules_len: 0,
    };
    // SAFETY: process owner pins grants; tracker remains live until process_free.
    unsafe {
        let owner = hirsel_core_os_process_new(&setup);
        assert_eq!(owner.error, IoError::OK);
        let cfg = hirsel_core_os_process_config(owner.process).cast_mut();
        let mut track = Track {
            provider: *(*cfg).provider,
            opens: 0,
            closes: 0,
            fd: -1,
            mode: std::env::var("HIRSEL_HOST_FILE_MODE").unwrap(),
            sentinel: None,
        };
        (*cfg).scheduler.state = (&mut track as *mut Track).cast();
        (*cfg).stop_fd = 2;
        let status = hirsel_core_run(cfg, entry);
        assert_eq!(
            status,
            if matches!(track.mode.as_str(), "failure" | "cancelled_close") {
                101
            } else {
                0
            }
        );
        assert_eq!((track.opens, track.closes), (1, 1));
        assert!(track.sentinel.as_ref().unwrap().metadata().is_ok());
        hirsel_core_os_process_free(owner.process);
        assert!(track.sentinel.as_ref().unwrap().metadata().is_ok());
    }
}
fn child(root: &std::path::Path, mode: &str) -> std::process::Output {
    hirsel_test_platform::process::command()
        .args([
            "--exact",
            "host_file_tests::native_host_file_child",
            "--ignored",
            "--nocapture",
        ])
        .env("HIRSEL_HOST_FILE_ROOT", root)
        .env("HIRSEL_HOST_FILE_MODE", mode)
        .output()
        .unwrap()
}
#[test]
fn native_host_file_exit_paths_close_once_and_open_admits_nothing() {
    crate::openat2_required::require();
    for mode in [
        "normal",
        "failure",
        "teardown",
        "explicit",
        "cancelled_close",
        "close_error",
        "delivery_failure",
        "refusal",
    ] {
        let root = tempfile::tempdir().unwrap();
        let out = child(root.path(), mode);
        assert!(
            out.status.success(),
            "{mode}: {:?}\n{}\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
#[test]
fn run_stop_skips_host_file_cleanup_and_kernel_releases_the_descriptor() {
    crate::openat2_required::require();
    let root = tempfile::tempdir().unwrap();
    let out = child(root.path(), "stop");
    assert_eq!(out.status.code(), Some(102));
    assert_eq!(
        out.stderr,
        b"open; cleanup skipped\nrun stop: HostFileFixture\n"
    );
    let file = File::open(root.path().join("file")).unwrap();
    // SAFETY: newly owned fd; lock success proves the exited child's locked file
    // description was closed by _exit without invoking any cleanup callback.
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
}

fn slot_file_child(case: &str) -> bool {
    crate::openat2_required::require();
    isolated_file_child(case)
}

fn isolated_file_child(case: &str) -> bool {
    const CHILD: &str = "HIRSEL_SLOT_FILE_LAW_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", case])
        .env(CHILD, "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

fn slot_file_fixture<T: Send>(
    directory: File,
    run: impl Fn(&mut crate::provider_tests::Fixture) -> T + Sync,
) -> T {
    use crate::provider_tests::Fixture;
    use hirsel_rt_host::os::OsProvider;
    use hirsel_rt_kernel::abi::hirsel_core_context_new;

    let result = std::sync::Mutex::new(None);
    let status = hirsel_rt_kernel::units::launch(1, 1, 0, 0, &|| {
        let mut os = OsProvider::from_streams(None, None);
        let dir = os.adopt_directory(directory.try_clone().unwrap().into());
        let context = hirsel_core_context_new(1 << 20);
        // SAFETY: fixture exclusively owns this fresh context.
        assert!(
            !unsafe { object_abi::hirsel_core_task_start(context) }
                .pointer
                .is_null()
        );
        let mut fixture = Fixture {
            root: tempfile::tempdir().unwrap(),
            os,
            dir,
            context,
        };
        let value = run(&mut fixture);
        *result.lock().unwrap() = Some(value);
        0
    });
    assert_eq!(status, 0);
    result.into_inner().unwrap().unwrap()
}

fn check_file_backend() {
    let expected_helper = hirsel_rt_kernel::host::sys::file_helper_expected();
    let threads = hirsel_rt_kernel::host::sys::thread_names();
    assert_eq!(
        threads.iter().any(|comm| comm == "hirsel-host"),
        expected_helper,
        "file operations used the wrong backend"
    );
    // §3.3b: syncs take the one file seam (the ring, or `off_slot` on a
    // helper host); no backend starts a separate sync thread.
    assert!(
        !threads.iter().any(|comm| comm == "hirsel-sync"),
        "a sync ran on a dedicated sync thread"
    );
}

#[test]
fn slot_ring_open_stat_and_close_need_no_helper() {
    if !slot_file_child("host_file_tests::slot_ring_open_stat_and_close_need_no_helper") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("granted")).unwrap();
    std::fs::write(root.path().join("outside"), b"secret").unwrap();
    let granted = root.path().join("granted");
    std::fs::write(granted.join("file"), b"contents").unwrap();
    std::os::unix::fs::symlink("../outside", granted.join("escape")).unwrap();
    let directory = File::open(granted).unwrap();
    let (by_path, by_handle, link, escape, close, closed) = slot_file_fixture(directory, |f| {
        let file = f.open(b"file", 0);
        let mut path_inode = [0; 8];
        let mut handle_inode = [0; 8];
        let mut link_inode = [0; 8];
        let (by_path, path_bytes) = f.call(STAT, f.dir, b"file", 0, &mut path_inode, 0);
        let (by_handle, handle_bytes) = f.call(STAT_FILE, file, b"", 0, &mut handle_inode, 0);
        let (link, link_bytes) = f.call(STAT, f.dir, b"escape", 0, &mut link_inode, 0);
        assert_eq!((path_bytes, handle_bytes, link_bytes), (8, 8, 8));
        assert_eq!(path_inode, handle_inode);
        assert_ne!(path_inode, link_inode);
        let escape = f.simple(OPEN, f.dir, b"escape", 0);
        let fd = f.os.file_descriptor(file);
        let close = f.simple(CLOSE, file, b"", 0);
        // SAFETY: F_GETFD inspects the descriptor number without taking ownership.
        let closed = unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::EBADF);
        (by_path, by_handle, link, escape, close, closed)
    });
    assert_eq!(
        (by_path.error, by_path.kind, by_path.value),
        (IoError::OK, 0, 8)
    );
    assert_eq!(
        (by_handle.error, by_handle.kind, by_handle.value),
        (IoError::OK, 0, 8)
    );
    assert_eq!((link.error, link.kind), (IoError::OK, 2));
    assert_eq!(escape.error.tag, 2);
    assert_eq!(close.error, IoError::OK);
    assert!(closed);
    check_file_backend();
}

/// §3.3b: RENAME, MKDIR and REMOVE run on the slot ring (a confined parent
/// open, then RENAMEAT/MKDIRAT/UNLINKAT on that fd), with no helper thread,
/// and keep core.md's rules there: a rename moves only a regular file and
/// replaces only one, never following a final link, and REMOVE takes an
/// empty directory as well as a file.
#[test]
fn slot_ring_rename_mkdir_and_remove_need_no_helper() {
    if !slot_file_child("host_file_tests::slot_ring_rename_mkdir_and_remove_need_no_helper") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let r = root.path();
    std::fs::write(r.join("a"), b"1").unwrap();
    std::fs::write(r.join("b"), b"2").unwrap();
    std::fs::create_dir(r.join("d")).unwrap();
    std::os::unix::fs::symlink("a", r.join("l")).unwrap();
    let directory = File::open(r).unwrap();
    let tags = slot_file_fixture(directory, |f| {
        [
            f.simple(RENAME, f.dir, b"a\0b", 0),
            f.simple(RENAME, f.dir, b"d\0c", 0),
            f.simple(RENAME, f.dir, b"l\0c", 0),
            f.simple(RENAME, f.dir, b"b\0d", 0),
            f.simple(RENAME, f.dir, b"gone\0c", 0),
            f.simple(MKDIR, f.dir, b"m", 0),
            f.simple(MKDIR, f.dir, b"m", 0),
            f.simple(REMOVE, f.dir, b"m", 0),
            f.simple(REMOVE, f.dir, b"l", 0),
        ]
        .map(|outcome| outcome.error)
    });
    let denied = IoError::from_errno(libc::EACCES);
    assert_eq!(
        tags,
        [
            IoError::OK,
            denied,
            denied,
            denied,
            IoError::from_errno(libc::ENOENT),
            IoError::OK,
            IoError::from_errno(libc::EEXIST),
            IoError::OK,
            IoError::OK,
        ]
    );
    assert_eq!(std::fs::read(r.join("b")).unwrap(), b"1");
    assert!(!r.join("a").exists() && !r.join("m").exists() && !r.join("c").exists());
    assert!(r.join("d").is_dir() && std::fs::symlink_metadata(r.join("l")).is_err());
    check_file_backend();
}

#[test]
fn slot_ring_writes_report_progress_and_preserve_positioned_cursor() {
    if !slot_file_child(
        "host_file_tests::slot_ring_writes_report_progress_and_preserve_positioned_cursor",
    ) {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let directory = File::open(root.path()).unwrap();
    let (at, cursor, refusal) = slot_file_fixture(directory, |f| {
        let file = f.open(b"file", 1);
        let mut positioned_bytes = *b"XYZ";
        let mut cursor_bytes = *b"ab";
        let mut refusal_bytes = *b"fail";
        let at = f
            .call(
                WRITE_AT,
                file,
                &2u64.to_le_bytes(),
                1,
                &mut positioned_bytes,
                3,
            )
            .0;
        let cursor = f.call(WRITE, file, b"", 0, &mut cursor_bytes, 2).0;
        let sync = f.simple(SYNC, file, b"", 0);
        let sync_dir = f.simple(SYNC_DIR, f.dir, b"", 0);
        let _ = f.simple(CLOSE, file, b"", 0);
        let readonly = f.open(b"file", 0);
        let refusal = f.call(WRITE, readonly, b"", 0, &mut refusal_bytes, 4).0;
        let _ = f.simple(CLOSE, readonly, b"", 0);
        assert_eq!((sync.error, sync_dir.error), (IoError::OK, IoError::OK));
        (at, cursor, refusal)
    });
    assert_eq!((at.error, at.written), (IoError::OK, 3));
    assert_eq!((cursor.error, cursor.written), (IoError::OK, 2));
    assert_eq!(
        (refusal.error, refusal.written),
        (IoError::from_errno(libc::EBADF), 0)
    );
    assert_eq!(std::fs::read(root.path().join("file")).unwrap(), b"abXYZ");
    check_file_backend();
}

/// How many of this process's descriptors refer to `path`.
fn descriptors_on(path: &std::path::Path) -> usize {
    std::fs::read_dir(hirsel_rt_kernel::host::sys::FD_DIR)
        .unwrap()
        .filter(|fd| std::fs::read_link(fd.as_ref().unwrap().path()).is_ok_and(|to| to == path))
        .count()
}

/// Every unit of a run issues on the run's one OS provider, whichever slot
/// thread it is on. Units on four slots each hold 64 files open at once and
/// close them. Each OPEN must get its own handle and each CLOSE must close
/// exactly the descriptor that OPEN made, so every descriptor is gone at the end.
#[test]
fn units_on_every_slot_share_one_provider_handle_table() {
    use hirsel_rt_host::os::OsProvider;
    use hirsel_rt_kernel::abi::hirsel_core_context_new;
    const UNITS: usize = 4;
    const HELD: usize = 64;
    const ROUNDS: usize = 64;
    if !slot_file_child("host_file_tests::units_on_every_slot_share_one_provider_handle_table") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"contents").unwrap();
    let mut os = OsProvider::from_streams(None, None);
    let dir = os.adopt_directory(File::open(root.path()).unwrap().into());
    let provider = os.provider();
    struct Shared(Provider);
    // SAFETY: the provider state outlives the launch, which joins every unit.
    unsafe impl Sync for Shared {}
    let shared = Shared(provider);
    let handles = std::sync::Mutex::new(Vec::new());
    let status = hirsel_rt_kernel::units::launch(UNITS, UNITS, 0, 0, &|| {
        let shared = &shared;
        let provider = &shared.0;
        let context = hirsel_core_context_new(1 << 20);
        // SAFETY: this unit exclusively owns its fresh context.
        assert!(
            !unsafe { object_abi::hirsel_core_task_start(context) }
                .pointer
                .is_null()
        );
        let mut issue = |operation, handle, path: &[u8]| {
            let mut r = request(operation);
            r.handle = handle;
            r.path = path.as_ptr();
            r.path_len = path.len();
            r.mode = 0;
            // SAFETY: the request and its path stay live through delivery.
            unsafe { hirsel_core_host(context, provider, &mut r) }
        };
        let mut mine = Vec::new();
        for _ in 0..ROUNDS {
            let opened: Vec<u64> = (0..HELD)
                .map(|_| {
                    let o = issue(OPEN, dir, b"file");
                    assert_eq!((o.error, o.status), (IoError::OK, 0));
                    o.value
                })
                .collect();
            for &file in &opened {
                let o = issue(CLOSE, file, b"");
                assert_eq!((o.error, o.status), (IoError::OK, 0));
            }
            mine.extend(opened);
        }
        // SAFETY: no operation remains live on this context.
        unsafe { object_abi::hirsel_core_context_free(context) };
        handles.lock().unwrap().extend(mine);
        0
    });
    assert_eq!(status, 0);
    let mut handles = handles.into_inner().unwrap();
    let issued = handles.len();
    handles.sort_unstable();
    handles.dedup();
    assert_eq!(handles.len(), UNITS * HELD * ROUNDS);
    assert_eq!(issued, handles.len(), "two OPENs got one handle");
    let file = root.path().canonicalize().unwrap().join("file");
    assert_eq!(descriptors_on(&file), 0, "a CLOSE missed its descriptor");
    drop(os);
}

#[test]
fn slot_ring_reads_preserve_prefix_cursor_and_errors() {
    if !slot_file_child("host_file_tests::slot_ring_reads_preserve_prefix_cursor_and_errors") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("file"), b"abcdef").unwrap();
    let directory = File::open(root.path()).unwrap();
    slot_file_fixture(directory, |f| {
        let file = f.open(b"file", 0);
        let mut at = *b"prefix????";
        let (positioned, len) = f.call(READ_AT, file, &4u64.to_le_bytes(), 0, &mut at, 6);
        assert_eq!(
            (positioned.error, positioned.value, len),
            (IoError::OK, 2, 8)
        );
        assert_eq!(&at[..len], b"prefixef");

        let mut cursor = [0; 3];
        let (read, len) = f.call(READ, file, b"", 0, &mut cursor, 0);
        assert_eq!((read.error, read.value, len), (IoError::OK, 3, 3));
        assert_eq!(&cursor, b"abc");
        assert_eq!(f.simple(CLOSE, file, b"", 0).error, IoError::OK);

        let write_only = f.open(b"file", 1);
        let (failed, len) = f.call(READ, write_only, b"", 0, &mut cursor, 1);
        assert_eq!((failed.error, len), (IoError::from_errno(libc::EBADF), 1));
        assert_eq!(&cursor, b"abc");
        assert_eq!(f.simple(CLOSE, write_only, b"", 0).error, IoError::OK);
    });
    check_file_backend();
}

/// Runs the ring write loop over scripted completions. Returns the outcome
/// and each piece the loop issued, as (offset, length).
fn scripted_write(
    len: usize,
    direct: bool,
    script: Vec<std::io::Result<usize>>,
) -> (Outcome, Vec<(i64, usize)>) {
    let bytes = vec![7u8; len];
    let mut script = script.into_iter();
    let mut issued = Vec::new();
    let outcome =
        hirsel_rt_host::os::write_all_from(&bytes, Some(4096), true, direct, |piece, at| {
            issued.push((at.unwrap(), piece.len()));
            script.next().expect("loop issued past its script")
        });
    assert!(
        script.next().is_none(),
        "loop stopped before its script ended"
    );
    (outcome, issued)
}

#[test]
fn ring_write_loop_continues_and_retries_the_remainder() {
    if !isolated_file_child("host_file_tests::ring_write_loop_continues_and_retries_the_remainder")
    {
        return;
    }
    const BLOCK: usize = DIRECT_ALIGNMENT as usize;
    let root = tempfile::tempdir().unwrap();
    let directory = File::open(root.path()).unwrap();
    let mut bytes = vec![0x11; 3 * BLOCK];
    bytes[BLOCK..2 * BLOCK].fill(0x22);
    bytes[2 * BLOCK..].fill(0x33);
    let untouched = vec![0xff; 5 * BLOCK];

    slot_file_fixture(directory, |_| {
        let has_ring = hirsel_rt_kernel::units::uses_file_ring();
        assert_eq!(
            has_ring,
            !hirsel_rt_kernel::host::sys::file_helper_expected()
        );
        for ring in [false, true].into_iter().filter(|ring| !ring || has_ring) {
            let path = root.path().join(if ring { "ring" } else { "syscall" });
            std::fs::write(&path, &untouched).unwrap();
            let file = File::options().write(true).open(&path).unwrap();
            // The Direct contract also applies to a buffered fallback fd.
            // Short completions write real prefixes. Errnos submit nothing.
            let mut script = [
                Ok(BLOCK),
                Err(libc::EINTR),
                Err(libc::EAGAIN),
                Ok(BLOCK),
                Ok(BLOCK),
            ]
            .into_iter();
            let mut issued = Vec::new();
            let write_part = |piece: &[u8], at| {
                hirsel_rt_host::host::file::write_part(
                    file.as_raw_fd(),
                    piece,
                    at,
                    ring,
                    DIRECT_ALIGNMENT,
                    false,
                )
            };
            let out = hirsel_rt_host::os::write_all_from(
                &bytes,
                Some(DIRECT_ALIGNMENT),
                ring,
                true,
                |piece, at| {
                    issued.push((at.unwrap(), piece.len()));
                    match script.next().expect("loop issued past its script") {
                        Ok(count) => write_part(&piece[..count], at),
                        Err(errno) => Err(std::io::Error::from_raw_os_error(errno)),
                    }
                },
            );
            assert!(
                script.next().is_none(),
                "loop stopped before its script ended"
            );
            assert_eq!((out.error, out.written), (IoError::OK, 12288));
            assert_eq!(
                issued,
                [
                    (4096, 12288),
                    (8192, 8192),
                    (8192, 8192),
                    (8192, 8192),
                    (12288, 4096)
                ]
            );
            let mut expected = untouched.clone();
            expected[BLOCK..4 * BLOCK].copy_from_slice(&bytes);
            assert_eq!(std::fs::read(&path).unwrap(), expected);

            let mut attempts = 0;
            let short = hirsel_rt_host::os::write_all_from(
                &bytes[..BLOCK],
                Some(4 * DIRECT_ALIGNMENT),
                ring,
                true,
                |piece, at| {
                    attempts += 1;
                    assert_eq!(attempts, 1, "unaligned Direct completion was retried");
                    write_part(&piece[..512], at)
                },
            );
            assert_eq!(
                (short.error, short.written, attempts),
                (IoError::from_errno(libc::EIO), 512, 1)
            );
            expected[4 * BLOCK..4 * BLOCK + 512].copy_from_slice(&bytes[..512]);
            assert_eq!(std::fs::read(&path).unwrap(), expected);
        }
    });
}

#[test]
fn ring_write_loop_refuses_zero_and_unaligned_direct_results() {
    let eio = IoError::from_errno(libc::EIO);
    // A zero result on a nonempty write would loop forever if retried.
    let (out, issued) = scripted_write(4096, false, vec![Ok(0)]);
    assert_eq!((out.error, out.written, issued.len()), (eio, 0, 1));
    let (out, _) = scripted_write(8192, true, vec![Ok(4096), Ok(0)]);
    assert_eq!((out.error, out.written), (eio, 4096));
    // A valid aligned Direct request whose completion is unaligned stops:
    // the next piece would break the alignment contract.
    let (out, issued) = scripted_write(8192, true, vec![Ok(512)]);
    assert_eq!((out.error, out.written, issued.len()), (eio, 512, 1));
}

/// ATROPIA-R1 (`host.rename_dir`): verifies every invariant on the real OS
/// filesystem — atomic move-to-absent preserving nested contents, cross-subdir
/// move, sibling prefix, `Exists` on file/dir/self, `Denied` on file/FIFO/
/// symlink sources, symlink targets (live & dangling), symlink parents
/// (internal & escaping), ancestor→descendant, and invalid/escaping paths.
#[test]
fn rename_dir_enforces_all_invariants() {
    crate::openat2_required::require();
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("root");
    let outside = outer.path().join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::create_dir(outside.join("ext_dir")).unwrap();

    // Seed tree inside granted root.
    std::fs::create_dir_all(root.join("src/nested")).unwrap();
    std::fs::write(root.join("src/nested/data.txt"), b"payload").unwrap();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::create_dir(root.join("existing_dir")).unwrap();
    std::fs::write(root.join("existing_dir/keep"), b"stay").unwrap();
    std::fs::write(root.join("existing_file"), b"file").unwrap();
    let fifo = std::ffi::CString::new(root.join("pipe").to_str().unwrap()).unwrap();
    // SAFETY: valid NUL-terminated path inside fresh tempdir.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    std::os::unix::fs::symlink("src", root.join("link_to_dir")).unwrap();
    std::os::unix::fs::symlink("existing_file", root.join("link_to_file")).unwrap();
    std::os::unix::fs::symlink("nowhere", root.join("dangling_link")).unwrap();
    std::os::unix::fs::symlink("sub", root.join("inner_dirlink")).unwrap();
    std::os::unix::fs::symlink("../outside", root.join("outer_dirlink")).unwrap();

    let stdout = File::create(outer.path().join("stdout")).unwrap();
    let stderr = File::create(outer.path().join("stderr")).unwrap();
    let mut os = Box::new(hirsel_rt_host::os::OsProvider::new(
        stdout.into(),
        stderr.into(),
    ));
    let dir_handle = os.grant(&root).unwrap();
    let provider = os.provider();
    let call = |from: &[u8], to: &[u8]| -> IoError {
        let joined = [from, b"\0", to].concat();
        let mut req = Request {
            operation: RENAME_DIR,
            mode: 0,
            handle: dir_handle,
            path: joined.as_ptr(),
            path_len: joined.len(),
            buffer: Buffer {
                data: ptr::null_mut(),
                len: 0,
                capacity: 0,
            },
            site: 9211,
        };
        // SAFETY: OsProvider and joined path live through synchronous issue.
        unsafe { (provider.issue)(provider.state, &mut req, 0) }
            .outcome
            .error
    };

    let ok = IoError::OK;
    let not_found = IoError::from_errno(libc::ENOENT);
    let denied = IoError::from_errno(libc::EACCES);
    let exists = IoError::from_errno(libc::EEXIST);

    // Existing destination refusals (file, dir, self) — never overwrite.
    assert_eq!(call(b"src", b"existing_file"), exists);
    assert_eq!(call(b"src", b"existing_dir"), exists);
    assert_eq!(call(b"src", b"src"), exists);

    // Non-directory sources (regular file, FIFO, symlink).
    assert_eq!(call(b"existing_file", b"moved_file"), denied);
    assert_eq!(call(b"pipe", b"moved_pipe"), denied);
    assert_eq!(call(b"link_to_dir", b"moved_link"), denied);

    // Symlink targets (live and dangling) and symlink parents (internal & escaping).
    assert_eq!(call(b"src", b"link_to_file"), denied);
    assert_eq!(call(b"src", b"dangling_link"), denied);
    assert_eq!(call(b"src", b"inner_dirlink/dst"), denied);
    assert_eq!(call(b"src", b"outer_dirlink/dst"), denied);
    assert_eq!(call(b"inner_dirlink/x", b"dst"), denied);
    assert_eq!(call(b"outer_dirlink/ext_dir", b"dst"), denied);

    // Ancestor -> descendant, root/dot, invalid, and path-escape refusals.
    assert_eq!(call(b"src", b"src/child"), denied);
    assert_eq!(call(b"src", b"src/nested/deep"), denied);
    assert_eq!(call(b".", b"moved_root"), denied);
    assert_eq!(call(b"src", b"."), denied);
    assert_eq!(call(b"src", b"../outside/escaped"), denied);
    assert_eq!(call(b"../outside/ext_dir", b"pulled"), denied);
    assert_eq!(call(b"", b"dst"), denied);
    assert_eq!(call(b"src", b""), denied);
    assert_eq!(call(b"src", b"bad\0dst"), denied);
    assert_eq!(call(b"missing", b"dst"), not_found);

    // Nothing was damaged by any refused call.
    assert_eq!(
        std::fs::read(root.join("src/nested/data.txt")).unwrap(),
        b"payload"
    );
    assert_eq!(std::fs::read(root.join("existing_file")).unwrap(), b"file");
    assert_eq!(
        std::fs::read(root.join("existing_dir/keep")).unwrap(),
        b"stay"
    );

    // Sibling prefix (`src` -> `src_published`), cross-subdir move, and back.
    assert_eq!(call(b"src", b"src_published"), ok);
    assert!(!root.join("src").exists());
    assert_eq!(
        std::fs::read(root.join("src_published/nested/data.txt")).unwrap(),
        b"payload"
    );
    assert_eq!(call(b"src_published", b"sub/final"), ok);
    assert!(!root.join("src_published").exists());
    assert_eq!(
        std::fs::read(root.join("sub/final/nested/data.txt")).unwrap(),
        b"payload"
    );
    // Ancestor -> descendant on nested path is also denied.
    assert_eq!(call(b"sub/final", b"sub/final/again"), denied);
    drop(os);
}

/// Slot-ring `RENAME_DIR` runs through `io_uring` `RenameAt(RENAME_NOREPLACE)`
/// with no helper thread and preserves every `host.rename_dir` invariant.
#[test]
fn slot_ring_rename_dir_needs_no_helper() {
    if !slot_file_child("host_file_tests::slot_ring_rename_dir_needs_no_helper") {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let r = root.path();
    std::fs::create_dir_all(r.join("stage/inner")).unwrap();
    std::fs::write(r.join("stage/inner/v"), b"42").unwrap();
    std::fs::create_dir(r.join("occupied")).unwrap();
    std::fs::write(r.join("file"), b"f").unwrap();
    std::os::unix::fs::symlink("stage", r.join("sym")).unwrap();
    let directory = File::open(r).unwrap();
    let tags = slot_file_fixture(directory, |f| {
        [
            f.simple(RENAME_DIR, f.dir, b"stage\0occupied", 0),
            f.simple(RENAME_DIR, f.dir, b"stage\0file", 0),
            f.simple(RENAME_DIR, f.dir, b"file\0out", 0),
            f.simple(RENAME_DIR, f.dir, b"sym\0out", 0),
            f.simple(RENAME_DIR, f.dir, b"stage\0stage/sub", 0),
            f.simple(RENAME_DIR, f.dir, b"gone\0out", 0),
            f.simple(RENAME_DIR, f.dir, b"stage\0published", 0),
            f.simple(RENAME_DIR, f.dir, b"published\0published", 0),
        ]
        .map(|outcome| outcome.error)
    });
    let denied = IoError::from_errno(libc::EACCES);
    let exists = IoError::from_errno(libc::EEXIST);
    assert_eq!(
        tags,
        [
            exists,
            exists,
            denied,
            denied,
            denied,
            IoError::from_errno(libc::ENOENT),
            IoError::OK,
            exists,
        ]
    );
    assert!(!r.join("stage").exists());
    assert_eq!(std::fs::read(r.join("published/inner/v")).unwrap(), b"42");
    check_file_backend();
}
