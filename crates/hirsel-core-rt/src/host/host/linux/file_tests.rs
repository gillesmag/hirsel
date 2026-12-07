use crate::provider_tests::Fixture;
use hirsel_rt_host::{
    host::file::*,
    provider::{CLOSE, DIRECT_ALIGNMENT, MODE_DIRECT, WRITE, WRITE_AT, ZERO_AT},
};
use hirsel_rt_kernel::Joined;
use hirsel_rt_kernel::provider::IoError;
use hirsel_rt_reactor::{FileRequest, file_ring::FileRing};
use std::cell::Cell;
use std::sync::atomic::Ordering;
use std::{
    fs,
    os::fd::{AsFd, AsRawFd},
    os::unix::fs::OpenOptionsExt,
    process::Command,
};
use std::{io, os::fd::RawFd};

#[test]
fn wsl_windows_share_mount_records() {
    hirsel_rt_host::host::linux::wsl_mount::check_mount_records();
}

#[test]
fn file_issuer_writes_and_reaps() {
    const CHILD: &str = "HIRSEL_FILE_ISSUER_LAW";
    match std::env::var(CHILD).as_deref() {
        Ok("pool") => {
            assert_eq!(
                hirsel_rt_kernel::units::launch(1, 1, 0, 0, &|| {
                    write_law();
                    0
                }),
                0
            );
        }
        Ok("tied" | "epoll") => {
            assert!(!hirsel_rt_kernel::unit::untied());
            write_law();
        }
        _ => {
            let thread = std::thread::current();
            let name = thread.name().unwrap();
            let directory = tempfile::tempdir().unwrap();
            let config = directory.path().join("network.hcfg");
            std::fs::write(
                &config,
                "host_v1.Network(udp: Some(UdpSettings(backend: Some(Epoll))))",
            )
            .unwrap();
            for child in ["tied", "pool", "epoll"] {
                let mut cmd = hirsel_test_platform::process::command();
                cmd.args(["--exact", name]).env(CHILD, child);
                if child == "epoll" {
                    cmd.env("HIRSEL_NETWORK_SETTINGS", &config);
                }
                let output = cmd.output().unwrap();
                assert!(
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                    "{child}: {}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }
}

fn write_law() {
    let ring = hirsel_rt_reactor::reactor().unwrap().completes_files();
    if std::env::var_os("HIRSEL_TEST_REQUIRE_FILE_RING").is_some() {
        assert_eq!(
            ring,
            std::env::var("HIRSEL_FILE_ISSUER_LAW").unwrap() != "epoll"
        );
    }
    let mut f = Fixture::new();
    let file = f.os.adopt_file(
        fs::File::create(f.root.path().join("journal"))
            .unwrap()
            .into(),
    );
    let mut bytes = *b"abcdefgh";
    assert_eq!(f.call(WRITE, file, &[], 4, &mut bytes, 8).0.written, 8);
    assert_eq!(
        f.call(WRITE_AT, file, &2u64.to_le_bytes(), 4, &mut bytes[1..4], 3)
            .0
            .written,
        3
    );
    let mut range = [0u8; 16];
    range[..8].copy_from_slice(&5u64.to_le_bytes());
    range[8..].copy_from_slice(&2u64.to_le_bytes());
    assert_eq!(f.simple(ZERO_AT, file, &range, 4).written, 2);
    assert_eq!(
        fs::read(f.root.path().join("journal")).unwrap(),
        b"abbcd\0\0h"
    );
    assert_eq!(RING_WRITES.get(), if ring { 2 } else { 0 });
    assert_eq!(
        SYSCALL_WRITES.load(Ordering::Relaxed),
        if ring { 0 } else { 2 }
    );
    if ring {
        registered_prefixes();
        fixed_writes(&mut f, file);
        batched_slots();
    }
    assert_eq!(f.simple(CLOSE, file, &[], 0).error, IoError::OK);
}

fn registered_prefixes() {
    const LEN: usize = DIRECT_ALIGNMENT as usize;
    let [mut left, mut right] = hirsel_rt_reactor::file_ring::FileBuffers::new(2 * LEN)
        .unwrap()
        .split();
    let pair = right.pair().clone();
    with_ring(|issuer| {
        let opcode = |bytes: &[u8]| issuer.write_entry(-1, bytes, 0).get_opcode();
        let fixed = u32::from(io_uring::opcode::WriteFixed::CODE);
        let ordinary = u32::from(io_uring::opcode::Write::CODE);
        issuer.register_write(&pair, &right.bytes()[..LEN])?;
        assert_eq!(opcode(&right.bytes()[3..LEN]), fixed);
        assert_eq!(opcode(&right.bytes()[LEN - 1..=LEN]), ordinary);
        assert_eq!(opcode(&left.bytes()[..LEN]), ordinary);
        issuer.register_write(&pair, &left.bytes()[..LEN])?;
        issuer.register_write(&pair, &right.bytes()[LEN..])?;
        assert_eq!(opcode(&right.bytes()[LEN..]), fixed);
        assert_eq!(opcode(&left.bytes()[3..LEN]), fixed);
        assert_eq!(opcode(&left.bytes()[LEN..]), ordinary);
        Ok(())
    })
    .unwrap();
}

fn fixed_writes(f: &mut Fixture, file: u64) {
    const LEN: usize = DIRECT_ALIGNMENT as usize;
    let mut pair = hirsel_rt_reactor::file_ring::FileBuffers::new(LEN).unwrap();
    register_file_buffers(&pair).unwrap();
    pair.buffer(0).fill(0x2a);
    pair.buffer(1).fill(0xbc);
    let segment = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_DSYNC)
        .open(f.root.path().join("segment"))
        .unwrap();
    hirsel_rt_host::host::sync::enable_direct(segment.as_fd(), libc::O_WRONLY | libc::O_DSYNC)
        .unwrap();
    let direct = f.os.adopt_file(segment.into());
    let fd = f.os.file_descriptor(direct);
    // Verify the durable direct handle on the host that supplies this proof.
    if std::env::var_os("HIRSEL_TEST_REQUIRE_FILE_RING").is_some() {
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        assert_eq!(
            flags & (libc::O_DIRECT | libc::O_DSYNC),
            libc::O_DIRECT | libc::O_DSYNC
        );
    }
    assert_eq!(
        f.call(
            WRITE_AT,
            direct,
            &DIRECT_ALIGNMENT.to_le_bytes(),
            MODE_DIRECT,
            pair.buffer(1),
            LEN
        )
        .0
        .written,
        LEN as u64
    );
    assert_eq!(
        f.call(
            WRITE_AT,
            file,
            &1u64.to_le_bytes(),
            4,
            &mut pair.buffer(0)[3..6],
            3
        )
        .0
        .written,
        3
    );
    assert_eq!(FIXED_WRITES.get(), 2);
    assert_eq!(
        fs::read(f.root.path().join("journal")).unwrap(),
        b"a***d\0\0h"
    );
    let segment = fs::read(f.root.path().join("segment")).unwrap();
    assert_eq!(segment.len(), 2 * LEN);
    assert!(segment[..LEN].iter().all(|&v| v == 0));
    assert!(segment[LEN..].iter().all(|&v| v == 0xbc));
    let ro = fs::File::open(f.root.path().join("journal")).unwrap();
    assert_eq!(
        write_part(
            ro.as_raw_fd(),
            pair.buffer(1),
            Some(0),
            true,
            DIRECT_ALIGNMENT,
            false
        )
        .unwrap_err()
        .raw_os_error(),
        Some(libc::EBADF)
    );
    let full = fs::File::options().write(true).open("/dev/full").unwrap();
    assert_eq!(
        write_part(
            full.as_raw_fd(),
            pair.buffer(0),
            Some(0),
            true,
            DIRECT_ALIGNMENT,
            false
        )
        .unwrap_err()
        .raw_os_error(),
        Some(libc::ENOSPC)
    );
    let invalid = f
        .call(
            WRITE_AT,
            direct,
            &0u64.to_le_bytes(),
            MODE_DIRECT,
            &mut pair.buffer(1)[1..],
            LEN - 1,
        )
        .0;
    assert_eq!(
        (invalid.written, invalid.error),
        (0, IoError::from_errno(libc::EINVAL))
    );
    let mut plain = *b"!?";
    assert_eq!(
        f.call(WRITE_AT, file, &0u64.to_le_bytes(), 4, &mut plain[1..], 1)
            .0
            .written,
        1
    );
    assert_eq!(
        (FIXED_WRITES.get(), SYSCALL_WRITES.load(Ordering::Relaxed)),
        (2, 0)
    );
    reserve_residency(fd);
    assert_eq!(f.simple(CLOSE, direct, &[], 0).error, IoError::OK);
}

fn resident_pages(data: std::ptr::NonNull<u8>, bytes: usize) -> usize {
    let mut pages = vec![0; bytes.div_ceil(hirsel_rt_kernel::extent::page_bytes())];
    // SAFETY: the caller owns the page-aligned range. mincore only observes it.
    let rc = unsafe { libc::mincore(data.as_ptr().cast(), bytes, pages.as_mut_ptr()) };
    assert_eq!(rc, 0, "mincore: {}", io::Error::last_os_error());
    pages.iter().filter(|&&page| page & 1 != 0).count()
}

fn reserve_residency(fd: RawFd) {
    use hirsel_rt_kernel::{block, extent::page_bytes};
    use std::ptr::NonNull;

    let context = hirsel_rt_kernel::context::new(16 << 20);
    let available = context.available();
    for size in [2 * page_bytes() + 1, (2 << 20) + page_bytes()] {
        let charge = size as u64;
        // SAFETY: the task owns this context and the live first buffer.
        let [first, second] = unsafe {
            let first =
                hirsel_rt_kernel::abi::hirsel_core_alloc_file_buffer(&context, size, charge, false);
            let first = NonNull::new(first.pointer).unwrap();
            let second = hirsel_rt_kernel::abi::hirsel_core_alloc_file_partner(
                &context,
                first.as_ptr(),
                size,
                charge,
                false,
            );
            [first, NonNull::new(second.pointer).unwrap()]
        };
        for slot in [first, second] {
            assert_eq!(resident_pages(slot, size), 0);
        }
        let fixed = FIXED_WRITES.get();
        for (index, slot) in [second, first].into_iter().enumerate() {
            let len = DIRECT_ALIGNMENT as usize;
            // SAFETY: the admitted slot exclusively owns at least len bytes.
            let used = unsafe {
                slot.as_ptr().write_bytes(0x5a, len);
                std::slice::from_raw_parts(slot.as_ptr(), len)
            };
            assert_eq!(
                write_part(fd, used, Some(0), true, DIRECT_ALIGNMENT, false).unwrap(),
                len
            );
            assert_eq!(FIXED_WRITES.get(), fixed + index as u32 + 1);
            assert_eq!(resident_pages(second, size), len.div_ceil(page_bytes()));
            assert_eq!(
                resident_pages(first, size),
                index * len.div_ceil(page_bytes())
            );
        }
        for slot in [first, second] {
            // SAFETY: both writes completed and we return each slot's full charge.
            unsafe { block::free_in(&context, slot, charge) };
        }
    }
    assert_eq!(context.available(), available);
}

fn batched_slots() {
    const N: usize = 17;
    let file = tempfile::tempfile().unwrap();
    let bytes: [u8; N] = std::array::from_fn(|i| i as u8 + 1);
    let answers = [const { Cell::new(None::<i32>) }; N];
    unsafe fn finish(ctx: *const (), n: i32) {
        // SAFETY: the issuer retains the corresponding cell through drain.
        assert_eq!(
            unsafe { (*ctx.cast::<Cell<Option<i32>>>()).replace(Some(n)) },
            None
        );
    }
    let requests: [_; N] = std::array::from_fn(|i| {
        let entry = io_uring::opcode::Write::new(
            io_uring::types::Fd(file.as_raw_fd()),
            bytes[i..].as_ptr(),
            1,
        )
        .offset(i as u64)
        .build();
        FileRequest::new(entry, (&raw const answers[i]).cast(), finish)
    });
    let issuer = FileRing::new(2).unwrap();
    for request in &requests {
        // SAFETY: every source, fd, request and cell outlives issuer teardown.
        unsafe { issuer.queue(request) };
    }
    drop(issuer);
    assert!(answers.iter().all(|answer| answer.get() == Some(1)));
    use std::os::unix::fs::FileExt;
    let mut got = [0; N];
    file.read_exact_at(&mut got, 0).unwrap();
    assert_eq!(got, bytes);
}

#[test]
fn device_reader_reports_support_and_reads_unaligned_eof() {
    use hirsel_rt_host::provider::{
        DEVICE_READ_EXTENT, DEVICE_READ_UNAVAILABLE, MODE_READ_DEVICE, OPEN, READ_AT,
    };
    use std::os::fd::FromRawFd;

    crate::openat2_required::require();
    let mut f = Fixture::new();
    let dir = f.dir;
    assert!(!hirsel_rt_host::provider::needs_writable_dir(
        OPEN,
        MODE_READ_DEVICE
    ));
    let absent = f.simple(OPEN, dir, b"missing", MODE_READ_DEVICE);
    assert_eq!(absent.error, IoError::from_errno(libc::ENOENT));
    // A memfd is shmem even on kernels where F_SETFL(O_DIRECT) succeeds.
    let raw = unsafe { libc::memfd_create(c"device-read".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(raw >= 0);
    let ram = unsafe { fs::File::from_raw_fd(raw) };
    assert!(!hirsel_rt_host::host::sync::enable_device_read(ram.as_fd()).unwrap());

    const LEN: usize = DEVICE_READ_EXTENT as usize;
    let mut data = vec![0x5a; LEN + 3];
    data[LEN..].copy_from_slice(b"end");
    let path = f.root.path().join("pack");
    fs::write(&path, &data).unwrap();
    let opened = f.simple(OPEN, dir, b"pack", MODE_READ_DEVICE);
    let fs_type = {
        let file = fs::File::open(path).unwrap();
        let mut stat = std::mem::MaybeUninit::uninit();
        assert_eq!(
            unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) },
            0
        );
        unsafe { stat.assume_init() }.f_type
    };
    if fs_type == libc::TMPFS_MAGIC {
        assert_eq!(opened.error, IoError::from_errno(DEVICE_READ_UNAVAILABLE));
        return;
    }
    assert_eq!(opened.error, IoError::OK);
    let fd = f.os.file_descriptor(opened.value);
    assert_ne!(
        unsafe { libc::fcntl(fd, libc::F_GETFL) } & libc::O_DIRECT,
        0
    );
    #[repr(align(65536))]
    struct Extent([u8; LEN]);
    let mut buf = Extent([0; LEN]);
    let bad = f.call(
        READ_AT,
        opened.value,
        &1u64.to_le_bytes(),
        MODE_READ_DEVICE,
        &mut buf.0,
        0,
    );
    assert_eq!((bad.0.error, bad.1), (IoError::from_errno(libc::EINVAL), 0));
    let bad = f.call(
        READ_AT,
        opened.value,
        &0u64.to_le_bytes(),
        MODE_READ_DEVICE,
        &mut buf.0,
        1,
    );
    assert_eq!((bad.0.error, bad.1), (IoError::from_errno(libc::EINVAL), 1));
    for (at, n) in [(0u64, LEN), (LEN as u64, 3), (2 * LEN as u64, 0)] {
        let (out, filled) = f.call(
            READ_AT,
            opened.value,
            &at.to_le_bytes(),
            MODE_READ_DEVICE,
            &mut buf.0,
            0,
        );
        assert_eq!((out.error, filled), (IoError::OK, n));
        if n > 0 {
            assert_eq!(&buf.0[..n], &data[at as usize..at as usize + n]);
        }
    }
    assert_eq!(
        f.simple(CLOSE, opened.value, b"", MODE_READ_DEVICE).error,
        IoError::OK
    );
}

#[test]
fn provider_drop_releases_flock_with_a_live_duplicate() {
    use hirsel_rt_host::provider::{TRY_LOCK, TRY_LOCK_SHARED};
    use std::os::fd::BorrowedFd;

    crate::openat2_required::require();
    for operation in [TRY_LOCK, TRY_LOCK_SHARED] {
        let mut f = Fixture::new();
        let handle = f.open(b"lock", 1);
        let locked = f.simple(operation, handle, b"", 0);
        assert_eq!((locked.error, locked.value), (IoError::OK, 1));
        // SAFETY: the provider owns this descriptor until it drops below.
        let retained = unsafe { BorrowedFd::borrow_raw(f.os.file_descriptor(handle)) }
            .try_clone_to_owned()
            .unwrap();
        let contender = fs::File::open(f.root.path().join("lock")).unwrap();
        let try_exclusive = || {
            // SAFETY: contender owns a separately opened descriptor.
            unsafe { libc::flock(contender.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }
        };
        assert_eq!(try_exclusive(), -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EWOULDBLOCK)
        );
        drop(f);
        assert_eq!(try_exclusive(), 0, "flock survived provider teardown");
        drop(retained);
    }
}

#[test]
fn tied_write_close_releases_flock_immediately() {
    use hirsel_rt_host::provider::{OPEN, TRY_LOCK, TRY_LOCK_SHARED};

    crate::openat2_required::require();
    if !hirsel_rt_reactor::reactor().unwrap().completes_files() {
        assert!(std::env::var_os("HIRSEL_TEST_REQUIRE_FILE_RING").is_none());
        return;
    }
    const THREADS: usize = 4;
    const ITERS_PER_THREAD: usize = 5_000;
    const LEN: usize = DIRECT_ALIGNMENT as usize;

    // Closing on a fresh tied thread before any ring write must work without
    // initializing TIED.
    std::thread::spawn(|| {
        assert!(!hirsel_rt_kernel::unit::untied());
        let mut f = Fixture::new();
        let ro = f.open(b"stdout", 0);
        assert_eq!(f.simple(CLOSE, ro, b"", 0).error, IoError::OK);
    })
    .joined();

    std::thread::scope(|scope| {
        for worker in 0..THREADS {
            scope.spawn(move || {
                assert!(!hirsel_rt_kernel::unit::untied());
                let mut f = Fixture::new();
                let mut pair = hirsel_rt_reactor::file_ring::FileBuffers::new(LEN).unwrap();
                pair.buffer(0).fill(0x5a);
                register_file_buffers(&pair).unwrap();
                for iter in 0..ITERS_PER_THREAD {
                    let writer = f.open(b"j-2", MODE_DIRECT);
                    let ex = f.simple(TRY_LOCK, writer, b"", 0);
                    assert_eq!((ex.error, ex.value), (IoError::OK, 1));
                    let fixed_before = FIXED_WRITES.get();
                    let (wrote, _) = f.call(
                        WRITE_AT,
                        writer,
                        &0u64.to_le_bytes(),
                        MODE_DIRECT,
                        pair.buffer(0),
                        LEN,
                    );
                    assert_eq!((wrote.error, wrote.written), (IoError::OK, LEN as u64));
                    assert_eq!(FIXED_WRITES.get(), fixed_before + 1);
                    assert_eq!(f.simple(CLOSE, writer, b"", 0).error, IoError::OK);

                    let reader = f.open(b"j-2", 0);
                    let shared = f.simple(TRY_LOCK_SHARED, reader, b"", 0);
                    assert_eq!(
                        (shared.error, shared.value),
                        (IoError::OK, 1),
                        "orphaned flock after tied write+close (worker {worker}, iter {iter})"
                    );
                    assert_eq!(f.simple(CLOSE, reader, b"", 0).error, IoError::OK);
                }
            });
        }
    });
}
