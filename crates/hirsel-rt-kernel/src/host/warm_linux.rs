//! Process counters for the warm coverage worker.

pub const SUPPORTED: bool = true;

/// Bytes the allocator holds for the program, its arena, mapped regions,
/// resident pages, open descriptors and threads.
#[inline]
pub fn counters() -> [u64; 6] {
    #[cfg(target_env = "gnu")]
    // SAFETY: mallinfo has no preconditions.
    let (held, arena) = {
        #[allow(deprecated)]
        let info = unsafe { libc::mallinfo() };
        let field = |value: libc::c_int| u64::from(value as u32);
        (
            field(info.uordblks) + field(info.hblkhd),
            field(info.arena) + field(info.hblkhd),
        )
    };
    #[cfg(not(target_env = "gnu"))]
    let (held, arena) = (0, 0);
    let maps = std::fs::read("/proc/self/maps").map_or(0, |maps| {
        maps.iter().filter(|&&byte| byte == b'\n').count() as u64
    });
    let resident = std::fs::read_to_string("/proc/self/statm")
        .ok()
        .and_then(|statm| statm.split(' ').nth(1)?.parse().ok())
        .unwrap_or(0);
    let entries = |path| std::fs::read_dir(path).map_or(0, |dir| dir.count() as u64);
    // The listing's own descriptor is open while it reads.
    let descriptors = entries("/proc/self/fd").saturating_sub(1);
    [
        held,
        arena,
        maps,
        resident,
        descriptors,
        entries("/proc/self/task"),
    ]
}
