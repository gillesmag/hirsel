#[cfg(feature = "mimalloc")]
mod allocator;
#[cfg(feature = "mimalloc")]
pub(crate) use allocator::limit_region;

#[cfg(target_arch = "x86_64")]
pub const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::X86_64Linux;
#[cfg(target_arch = "aarch64")]
pub const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::Aarch64Linux;

pub fn link_sdk(_target: hirsel_core_layout::Target) -> Option<std::ffi::OsString> {
    None
}

/// Current process anonymous and file-backed proportional set sizes in bytes.
pub(crate) fn current_process_pss() -> (Option<u64>, Option<u64>) {
    let smaps = std::fs::read_to_string("/proc/self/smaps_rollup").ok();
    let bytes = |key| {
        let line = smaps
            .as_ref()?
            .lines()
            .find_map(|line| line.strip_prefix(key))?;
        let mut fields = line.split_ascii_whitespace();
        let kib = fields.next()?.parse::<u64>().ok()?;
        (fields.next()? == "kB").then_some(kib.checked_mul(1024)?)
    };
    (bytes("Pss_Anon:"), bytes("Pss_File:"))
}

/// Process `pid`'s resident set in bytes (`/proc/{pid}/statm`), or `None` if unavailable.
pub fn process_resident_bytes(pid: u32) -> Option<u64> {
    let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages = statm.split_ascii_whitespace().nth(1)?.parse::<u64>().ok()?;
    // SAFETY: sysconf reads a constant.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    (page > 0).then(|| pages * page as u64)
}

/// Count of open file descriptors held by process `pid` (`/proc/{pid}/fd`).
pub fn process_fd_count(pid: u32) -> Option<usize> {
    Some(std::fs::read_dir(format!("/proc/{pid}/fd")).ok()?.count())
}

#[cfg(any(test, feature = "native-test-fixtures"))]
use std::{
    fs::File,
    os::fd::RawFd,
    path::{Path, PathBuf},
};

#[cfg(any(test, feature = "native-test-fixtures"))]
mod pack_laws;
#[cfg(any(test, feature = "native-test-fixtures"))]
mod report_laws;

#[cfg(any(test, feature = "native-test-fixtures"))]
pub(crate) const RUNS_DARWIN_IMAGES: bool = false;

/// Process `pid`'s open descriptors, each as `<n> <what it names>`, sorted.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_descriptors(pid: u32) -> Vec<String> {
    let mut open: Vec<String> = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .unwrap()
        .flatten()
        .map(|fd| {
            let target = std::fs::read_link(fd.path()).unwrap_or_default();
            format!("{} {}", fd.file_name().to_string_lossy(), target.display())
        })
        .collect();
    open.sort();
    open
}

#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_maps(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap()
}

/// The executable address range of process `pid`'s mapping of `image`.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_code_range(pid: u32, image: &Path) -> std::ops::Range<u64> {
    let maps = child_maps(pid);
    let hex = |at: &str| u64::from_str_radix(at, 16).unwrap();
    let range = maps
        .lines()
        .filter(|line| line.ends_with(image.to_str().unwrap()))
        .find_map(|line| {
            let mut fields = line.split_whitespace();
            let range = fields.next()?;
            fields.next()?.contains('x').then_some(range)
        })
        .unwrap();
    let (start, end) = range.split_once('-').unwrap();
    hex(start)..hex(end)
}

/// How many times `needle` appears in process `pid`'s readable memory. The
/// scan must cover more than 1 MiB, or it proves nothing.
#[cfg(any(test, feature = "native-test-fixtures"))]
pub fn child_memory_hits(pid: u32, needle: &[u8]) -> Option<usize> {
    use std::os::unix::fs::FileExt;
    let maps = child_maps(pid);
    let mem = File::open(format!("/proc/{pid}/mem"))
        .expect("the test must be able to read its child's memory (ptrace)");
    let (mut hits, mut scanned) = (0, 0);
    for map in maps.lines() {
        let mut fields = map.split_whitespace();
        let (range, perms) = (fields.next().unwrap(), fields.next().unwrap());
        if !perms.starts_with('r') {
            continue;
        }
        let (start, end) = range.split_once('-').unwrap();
        let start = u64::from_str_radix(start, 16).unwrap();
        let end = u64::from_str_radix(end, 16).unwrap();
        let mut region = vec![0; (end - start) as usize];
        // [vvar] and similar special mappings refuse reads.
        if mem.read_exact_at(&mut region, start).is_err() {
            continue;
        }
        scanned += region.len();
        hits += region
            .windows(needle.len())
            .filter(|w| *w == needle)
            .count();
    }
    assert!(scanned > 1 << 20, "scanned only {scanned} bytes");
    Some(hits)
}
