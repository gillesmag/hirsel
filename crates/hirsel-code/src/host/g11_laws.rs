use super::*;

#[cfg(target_os = "linux")]
pub(super) fn check(loader: &Loader, replacement: Code<Leaf>) {
    assert_eq!(loader.mappings(), Some((2, 0)));
    host::check_alias_lines();
    let bytes = image(8).encode();
    let expected = loader.installed();
    let at = replacement.text();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let insn = |code, jf, k| libc::sock_filter { code, jt: 0, jf, k };
                let filter = [
                    insn((libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16, 0, 0),
                    insn(
                        (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16,
                        1,
                        libc::SYS_membarrier as u32,
                    ),
                    insn(
                        (libc::BPF_RET | libc::BPF_K) as u16,
                        0,
                        libc::SECCOMP_RET_ERRNO | libc::EIO as u32,
                    ),
                    insn(
                        (libc::BPF_RET | libc::BPF_K) as u16,
                        0,
                        libc::SECCOMP_RET_ALLOW,
                    ),
                ];
                let program = libc::sock_fprog {
                    len: filter.len() as u16,
                    filter: filter.as_ptr().cast_mut(),
                };
                // SAFETY: the kernel validates and copies this thread-local filter.
                unsafe {
                    assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
                    assert_eq!(
                        libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program),
                        0
                    );
                }
                assert_eq!(load(loader, &bytes).err(), Some(Refusal::Unsynchronized));
                assert_eq!(call(&replacement, 1), 9);
                drop(replacement);
                assert_eq!(loader.reclaim(), Err(Refusal::Unsynchronized));
                assert_eq!(loader.resolve(at), None);
                assert!(loader.installed() >= expected);
                assert!(loader.unrevoked() >= expected - (hirsel_mod::SLOTS as u64 + 16));
            })
            .join()
            .unwrap();
    });
    assert_eq!(loader.reclaim(), Ok(()));
    assert_eq!((loader.unrevoked(), loader.installed()), (0, 0));
    assert_eq!(call(&load(loader, &bytes).unwrap(), 1), 10);
}

#[cfg(target_os = "linux")]
#[derive(Debug, Default)]
struct VmaSmaps {
    vmas: usize,
    perms: Vec<String>,
    rss_kib: usize,
    pss_kib: usize,
    shared_dirty_kib: usize,
    private_dirty_kib: usize,
}

#[cfg(target_os = "linux")]
fn smaps_for_range(base: usize, bytes: usize) -> VmaSmaps {
    let smaps = std::fs::read_to_string("/proc/self/smaps").expect("read /proc/self/smaps");
    let end_limit = base + bytes;
    let mut stats = VmaSmaps::default();
    let mut active = false;
    for line in smaps.lines() {
        let mut fields = line.split_whitespace();
        let Some(first) = fields.next() else {
            continue;
        };
        if let Some((start_hex, end_hex)) = first.split_once('-')
            && let (Ok(start), Ok(end)) = (
                usize::from_str_radix(start_hex, 16),
                usize::from_str_radix(end_hex, 16),
            )
        {
            active = start < end_limit && end > base;
            if active {
                stats.vmas += 1;
                if let Some(perms) = fields.next() {
                    stats.perms.push(perms.to_owned());
                }
            }
            continue;
        }
        if !active {
            continue;
        }
        let mut kib = || {
            fields
                .next()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0)
        };
        match first {
            "Rss:" => stats.rss_kib += kib(),
            "Pss:" => stats.pss_kib += kib(),
            "Shared_Dirty:" => stats.shared_dirty_kib += kib(),
            "Private_Dirty:" => stats.private_dirty_kib += kib(),
            _ => {}
        }
    }
    stats
}

#[cfg(target_os = "linux")]
#[test]
fn writer_vma_releases_ptes_after_publish_and_reclaim_preserving_wx_and_hot_swap() {
    const TEXT_BYTES: usize = 4 << 20;
    const COLD_OFFSET: usize = 2 << 20;
    const COLD_IDENTITY: ContentHash = ContentHash([0xbb; 32]);

    let build_wide = |k: u64| -> Vec<u8> {
        let mut module = image(k);
        let (body, base_fixups) = leaf();
        let mut text = vec![0x90u8; TEXT_BYTES];
        text[..body.len()].copy_from_slice(&body);
        text[COLD_OFFSET..COLD_OFFSET + body.len()].copy_from_slice(&body);
        let mut text_fixups = base_fixups.clone();
        for mut fix in base_fixups {
            fix.site += COLD_OFFSET as u32;
            text_fixups.push(fix);
        }
        module.text = text;
        module.text_fixups = text_fixups;
        module.spans = vec![
            Span {
                start: 0,
                length: COLD_OFFSET as u32,
            },
            Span {
                start: COLD_OFFSET as u32,
                length: (TEXT_BYTES - COLD_OFFSET) as u32,
            },
        ];
        module.names = vec!["hot".into(), "cold".into()];
        module.entries.push(Entry {
            role: hirsel_mod::EntryRole::Callable,
            identity: COLD_IDENTITY,
            signature: Leaf::DIGEST,
            text: COLD_OFFSET as u32,
            descriptor: NO_DESCRIPTOR,
            waits: false,
        });
        module.encode()
    };

    let loader = Loader::new(Config {
        band_bytes: 16 << 20,
        installed_bytes: 8 << 20,
        ..config()
    })
    .unwrap();
    let rx_base = loader.text_band().0;
    let writer_base = loader.0.writer;
    let band_bytes = loader.0.config.band_bytes;

    let assert_wx_and_clean_writer = |phase: &str| -> (VmaSmaps, VmaSmaps) {
        assert_eq!(loader.mappings(), Some((2, 0)), "{phase}: mappings");
        let rx = smaps_for_range(rx_base, band_bytes);
        let writer = smaps_for_range(writer_base, band_bytes);
        assert_eq!(rx.vmas, 1, "{phase}: rx VMA count");
        assert_eq!(writer.vmas, 1, "{phase}: writer VMA count");
        assert_eq!(rx.perms, ["r-xs"], "{phase}: rx must stay strictly r-xs");
        assert_eq!(
            writer.perms,
            ["rw-s"],
            "{phase}: writer must stay strictly rw-s"
        );
        assert_eq!(
            writer.rss_kib, 0,
            "{phase}: writer VMA must hold 0 KiB RSS after publish/reclaim"
        );
        assert_eq!(
            writer.pss_kib, 0,
            "{phase}: writer VMA must hold 0 KiB PSS after publish/reclaim"
        );
        assert_eq!(
            writer.private_dirty_kib, 0,
            "{phase}: writer VMA must hold 0 KiB Private_Dirty after publish/reclaim"
        );
        assert_eq!(
            rx.shared_dirty_kib, 0,
            "{phase}: rx VMA must not double-count shared dirty pages with writer"
        );
        assert_eq!(
            rx.private_dirty_kib, rx.rss_kib,
            "{phase}: executed rx pages should be uniquely mapped in rx"
        );
        assert_eq!(
            rx.pss_kib, rx.rss_kib,
            "{phase}: rx PSS must match rx RSS (single-mapped, no dual-map split)"
        );
        (rx, writer)
    };

    let (rx_init, _) = assert_wx_and_clean_writer("empty slab");
    assert_eq!(rx_init.rss_kib, 0);

    let first_bytes = build_wide(100);
    let first_module = Module::parse(&first_bytes).unwrap();
    loader.admit(first_module.header.key(), hirsel_mod::digest(&first_bytes));
    let hot = loader.load::<Leaf>(&first_bytes, &IDENTITY, true).unwrap();
    let first_text = hot.text();
    let (rx_installed, _) = assert_wx_and_clean_writer("after install before exec");
    assert_eq!(
        rx_installed.rss_kib, 0,
        "unexecuted band must not fault into rx RSS"
    );

    assert_eq!(call(&hot, 21), 142);
    let (rx_hot, _) = assert_wx_and_clean_writer("after hot exec");
    assert!(rx_hot.rss_kib > 0, "executed page must fault into rx RSS");
    assert!(
        rx_hot.rss_kib < 512,
        "cold/unexecuted pages inflated rx RSS: {} KiB out of 4096 KiB",
        rx_hot.rss_kib
    );

    let cold = loader
        .load::<Leaf>(&first_bytes, &COLD_IDENTITY, true)
        .unwrap();
    assert_eq!(call(&cold, 21), 142);
    let (rx_cold, _) = assert_wx_and_clean_writer("after cold exec");
    assert!(
        rx_cold.rss_kib > rx_hot.rss_kib,
        "executing the cold entry at 2 MiB should demand-fault additional rx pages"
    );
    assert!(
        rx_cold.rss_kib < 1024,
        "unexecuted tail pages should remain unfaulted: {} KiB",
        rx_cold.rss_kib
    );

    drop(hot);
    drop(cold);
    loader.reclaim().unwrap();
    assert_eq!(loader.installed(), 0);
    assert_wx_and_clean_writer("after reclaim");

    let second_bytes = build_wide(200);
    let second_module = Module::parse(&second_bytes).unwrap();
    loader.admit(
        second_module.header.key(),
        hirsel_mod::digest(&second_bytes),
    );
    let second = loader.load::<Leaf>(&second_bytes, &IDENTITY, true).unwrap();
    assert_eq!(second.text(), first_text);
    assert_eq!(call(&second, 21), 242);
    assert_wx_and_clean_writer("after hot-swap second install");
}

#[cfg(target_os = "macos")]
pub(super) fn check(loader: &Loader, replacement: Code<Leaf>) {
    let bytes = image(8).encode();
    let fresh = replacement.with_entry(|entry| {
        // SAFETY: `replacement` is live through the call.
        assert_eq!(unsafe { entry(1) }, 9);
        load(loader, &bytes)
    });
    assert_eq!(call(&fresh.unwrap(), 1), 10);
    drop(replacement);
    assert_eq!(loader.reclaim(), Ok(()));
    assert_eq!(loader.installed(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn a_publication_stops_running_threads_and_outlasts_exiting_ones() {
    use std::os::unix::thread::JoinHandleExt;
    use std::sync::atomic::AtomicBool;
    let running = Arc::new(AtomicBool::new(true));
    let spin = running.clone();
    let spinner = std::thread::spawn(move || {
        while spin.load(Ordering::Acquire) {
            std::hint::spin_loop();
        }
    });
    // SAFETY: the handle's thread is live.
    let port = unsafe { libc::pthread_mach_thread_np(spinner.as_pthread_t()) };
    assert_eq!(host::stopped(port), 0);
    let churn: Vec<_> = (0..2)
        .map(|_| {
            let churn = running.clone();
            std::thread::spawn(move || {
                while churn.load(Ordering::Acquire) {
                    std::thread::spawn(|| ()).join().unwrap();
                }
            })
        })
        .collect();
    for _ in 0..2000 {
        host::synchronize().unwrap();
    }
    running.store(false, Ordering::Release);
    spinner.join().unwrap();
    churn.into_iter().for_each(|thread| thread.join().unwrap());
}

#[cfg(target_os = "ios")]
pub(super) fn check(_: &Loader, _: Code<Leaf>) {
    unreachable!("iOS has no slab")
}
