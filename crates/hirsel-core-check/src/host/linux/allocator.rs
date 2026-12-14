//! Linux arenas for mimalloc whose purged pages leave `RLIMIT_DATA`'s count.
type CommitFun = unsafe extern "C" fn(
    commit: bool,
    start: *mut libc::c_void,
    size: usize,
    is_zero: *mut bool,
    arg: *mut libc::c_void,
) -> bool;

unsafe extern "C" {
    fn mi_manage_memory(
        start: *mut libc::c_void,
        size: usize,
        is_committed: bool,
        is_pinned: bool,
        is_zero: bool,
        numa_node: libc::c_int,
        exclusive: bool,
        commit_fun: Option<CommitFun>,
        commit_fun_arg: *mut libc::c_void,
        arena_id: *mut libc::c_void,
    ) -> bool;
}

/// Give mimalloc arenas whose freed pages leave the data limit's count.
///
/// mimalloc's Linux purge only discards a free range's pages (`MADV_DONTNEED`);
/// the range stays writable, so `RLIMIT_DATA` goes on counting it up to the
/// process high-water mark. These arenas commit through [`commit`], which makes
/// purged ranges `PROT_NONE` again so the limit tracks memory in use. The build
/// sets `MI_DEFAULT_ARENA_RESERVE=0` (`third-party/fixups/libmimalloc-sys`), so
/// mimalloc reserves no arena of its own. Before this runs, and for any block
/// these arenas cannot place, it maps memory from the OS and unmaps it when
/// freed. A reserved `PROT_NONE` range is not counted against `RLIMIT_DATA`.
pub(crate) fn limit_region() {
    // mimalloc takes arenas below 16 GiB.
    const PIECE: u64 = 8 << 30;
    let mut left = hirsel_guard::limit()
        .unwrap_or(hirsel_guard::DEFAULT_LIMIT)
        .next_multiple_of(1 << 30);
    while left > 0 {
        let size = left.min(PIECE) as usize;
        // SAFETY: a fresh anonymous reservation; nothing else maps it.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if start == libc::MAP_FAILED {
            return;
        }
        // SAFETY: the range is this process's own reservation, handed to
        // mimalloc for good, uncommitted and zero; `commit` is thread-safe.
        let managed = unsafe {
            mi_manage_memory(
                start,
                size,
                false,
                false,
                true,
                -1,
                false,
                Some(commit),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if !managed {
            // SAFETY: mimalloc refused the range, so this process alone holds it.
            unsafe { libc::munmap(start, size) };
            return;
        }
        left -= size as u64;
    }
}

/// Commit a range of a [`limit_region`] arena, which the data limit then
/// counts and may refuse; or discard a free range's pages and stop counting
/// them. The caller's `is_zero` stays false: a recommitted range may hold
/// pages a partial purge kept.
unsafe extern "C" fn commit(
    commit: bool,
    start: *mut libc::c_void,
    size: usize,
    _is_zero: *mut bool,
    _arg: *mut libc::c_void,
) -> bool {
    // SAFETY: mimalloc passes a page-aligned range of an arena it manages.
    unsafe {
        if commit {
            return libc::mprotect(start, size, libc::PROT_READ | libc::PROT_WRITE) == 0;
        }
        libc::madvise(start, size, libc::MADV_DONTNEED);
        // A failure leaves the range writable, and still counted; mimalloc
        // commits it again before use either way.
        libc::mprotect(start, size, libc::PROT_NONE);
    }
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn freed_memory_leaves_the_data_limit_count() {
        const HELD: u64 = 1 << 30;
        crate::working_sets::configure_allocator();
        let counted = || hirsel_guard::data_used().unwrap();
        let before = counted();
        let blocks = (0..HELD >> 19)
            .map(|i| vec![1u8; if i % 2 == 0 { 1 << 20 } else { 16 << 10 }])
            .collect::<Vec<_>>();
        let held = counted();
        assert!(held >= before + HELD / 2, "{before} {held}");
        drop(blocks);
        crate::working_sets::release_unused_pages();
        let after = counted();
        assert!(
            after < before + HELD / 4,
            "counted {} MiB before, {} MiB holding, {} MiB after freeing",
            before >> 20,
            held >> 20,
            after >> 20
        );
    }
}
