#[cfg(target_arch = "x86_64")]
pub(crate) const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::X86_64Linux;
#[cfg(target_arch = "aarch64")]
pub(crate) const HOST_TARGET: hirsel_core_layout::Target = hirsel_core_layout::Target::Aarch64Linux;

pub(crate) fn link_sdk(_target: hirsel_core_layout::Target) -> Option<std::ffi::OsString> {
    None
}

pub(crate) mod spawn;

#[cfg(test)]
use std::{
    fs::File,
    os::fd::RawFd,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod report_laws;

/// Linux cannot run or verify an arm64 Darwin image.
#[cfg(test)]
pub(crate) const RUNS_DARWIN_IMAGES: bool = false;

/// What a C driver links after the runtime archive for a program the launcher
/// laws build by hand: the C library's split-out parts.
#[cfg(test)]
pub(crate) const RUNTIME_LIBRARIES: &[&str] =
    &["-lgcc_s", "-lpthread", "-ldl", "-lm", "-lrt", "-lutil"];

/// A shell fragment that appends `<n> <kind>:[<id>]` to `$out` for each open
/// descriptor `$n` (launcher laws).
#[cfg(test)]
pub(crate) const FD_REPORT: &str =
    "[ -e /proc/$$/fd/$n ] && echo \"$n $(readlink /proc/$$/fd/$n)\" >> \"$out\"";

/// Process `pid` as the launcher laws watch it: `None` once it no longer exists,
/// `Some(true)` while it is a zombie its parent has not reaped, `Some(false)` while it runs.
#[cfg(test)]
pub(crate) fn zombie(pid: libc::pid_t) -> Option<bool> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(
        stat.rsplit_once(") ")
            .is_some_and(|(_, state)| state.starts_with('Z')),
    )
}

/// `<kind>:[<id>]` of this process's descriptor `fd`, as FD_REPORT writes it.
#[cfg(test)]
pub(crate) fn fd_report(fd: RawFd) -> String {
    std::fs::read_link(format!("/proc/self/fd/{fd}"))
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// A shell fragment that exits 24 unless the shell running it leads its own
/// session (launcher laws).
#[cfg(test)]
pub(crate) const SESSION_LEADER: &str = "read -r pid name state parent pgrp sid rest < /proc/$$/stat; test \"$sid\" = \"$$\" || exit 24";

/// The paths this process holds open, one entry per descriptor that names one.
#[cfg(test)]
pub(crate) fn open_paths() -> Vec<PathBuf> {
    std::fs::read_dir("/proc/self/fd")
        .unwrap()
        .filter_map(|fd| std::fs::read_link(fd.unwrap().path()).ok())
        .collect()
}

/// Process `pid`'s open descriptors, each as `<n> <what it names>`, sorted.
#[cfg(test)]
pub(crate) fn child_descriptors(pid: u32) -> Vec<String> {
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

/// The executable address range of process `pid`'s mapping of `image`.
#[cfg(test)]
pub(crate) fn child_code_range(pid: u32, image: &Path) -> std::ops::Range<u64> {
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap();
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
#[cfg(test)]
pub(crate) fn child_memory_hits(pid: u32, needle: &[u8]) -> Option<usize> {
    use std::os::unix::fs::FileExt;
    let maps = std::fs::read_to_string(format!("/proc/{pid}/maps")).unwrap();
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
