//! A neutral per-thread hardware counter shared by compiler drivers.

/// One pinned per-thread user-space retired-instruction counter.
pub struct InstructionCounter(i32);

#[cfg(target_os = "linux")]
mod sys {
    unsafe extern "C" {
        pub fn syscall(number: i64, ...) -> i64;
        pub fn read(fd: i32, buffer: *mut std::ffi::c_void, count: usize) -> isize;
        pub fn close(fd: i32) -> i32;
        pub fn ioctl(fd: i32, request: usize, ...) -> i32;
        pub fn sched_getcpu() -> i32;
    }
    #[cfg(target_arch = "x86_64")]
    pub const PERF_EVENT_OPEN: i64 = 298;
    #[cfg(target_arch = "aarch64")]
    pub const PERF_EVENT_OPEN: i64 = 241;
}

impl InstructionCounter {
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub fn open() -> Result<InstructionCounter, String> {
        // struct perf_event_attr, PERF_ATTR_SIZE_VER8 (136 bytes).
        let mut attr = [0u8; 136];
        attr[0..4].copy_from_slice(&0u32.to_ne_bytes()); // PERF_TYPE_HARDWARE
        attr[4..8].copy_from_slice(&136u32.to_ne_bytes());
        attr[8..16].copy_from_slice(&instruction_event()?.to_ne_bytes());
        // read_format: TOTAL_TIME_ENABLED | TOTAL_TIME_RUNNING.
        attr[32..40].copy_from_slice(&3u64.to_ne_bytes());
        // pinned | exclude_kernel | exclude_hv.
        attr[40..48].copy_from_slice(&((1u64 << 2) | (1 << 5) | (1 << 6)).to_ne_bytes());
        // SAFETY: `attr` is a complete, initialized perf_event_attr of the
        // declared size; pid 0 and cpu -1 count this thread on any CPU.
        let fd = unsafe {
            sys::syscall(
                sys::PERF_EVENT_OPEN,
                attr.as_ptr(),
                0i32,
                -1i32,
                -1i32,
                8u64, // PERF_FLAG_FD_CLOEXEC
            )
        };
        if fd < 0 {
            return Err(format!(
                "perf_event_open instructions:u unavailable: {}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(InstructionCounter(fd as i32))
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    pub fn open() -> Result<InstructionCounter, String> {
        Err("instruction counters need Linux perf events".into())
    }
    /// Suspend counting while the observer records its own bookkeeping.
    #[inline(always)]
    pub fn pause(&self) -> Result<(), String> {
        self.set_enabled(false)
    }
    /// Resume counting the compiler's work with the same pinned PMU slot.
    #[inline(always)]
    pub fn resume(&self) -> Result<(), String> {
        self.set_enabled(true)
    }
    #[cfg(target_os = "linux")]
    #[inline(always)]
    fn set_enabled(&self, enabled: bool) -> Result<(), String> {
        // SAFETY: self owns this perf-event fd. These ioctls take no pointer.
        let result = unsafe { sys::ioctl(self.0, if enabled { 0x2400 } else { 0x2401 }, 0usize) };
        if result == 0 {
            Ok(())
        } else {
            Err(format!(
                "instruction counter control refused: {}",
                std::io::Error::last_os_error()
            ))
        }
    }
    #[cfg(not(target_os = "linux"))]
    fn set_enabled(&self, _enabled: bool) -> Result<(), String> {
        Err("instruction counters need Linux perf events".into())
    }
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    pub fn read(&self) -> Result<u64, String> {
        let mut words = [0u64; 3];
        // SAFETY: the buffer is 24 writable bytes; `self.0` is our open fd.
        let n = unsafe { sys::read(self.0, words.as_mut_ptr().cast(), 24) };
        if n != 24 {
            return Err("pinned instruction counter lost its PMU slot".into());
        }
        let [value, enabled, running] = words;
        if enabled != running {
            return Err(format!(
                "instruction counter multiplexed (enabled {enabled} ns, running {running} ns)"
            ));
        }
        Ok(value)
    }
    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    pub fn read(&self) -> Result<u64, String> {
        Err("instruction counters need Linux perf events".into())
    }
}

impl Drop for InstructionCounter {
    fn drop(&mut self) {
        #[cfg(all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        ))]
        // SAFETY: closes the fd this counter owns, once.
        unsafe {
            sys::close(self.0);
        }
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn instruction_event() -> Result<u64, String> {
    use std::{fs, path::Path};
    const INSTRUCTIONS: u64 = 1; // PERF_COUNT_HW_INSTRUCTIONS
    let pmus = Path::new("/sys/bus/event_source/devices");
    let atom = pmus.join("cpu_atom");
    let exists = atom
        .try_exists()
        .map_err(|error| format!("probe {}: {error}", atom.display()))?;
    if !exists {
        return Ok(INSTRUCTIONS);
    }
    // SAFETY: sched_getcpu takes no arguments and returns a CPU number or -1.
    let cpu = unsafe { sys::sched_getcpu() };
    let cpu = u32::try_from(cpu).map_err(|_| std::io::Error::last_os_error().to_string())?;
    let read = |file: &Path| {
        fs::read_to_string(file).map_err(|error| format!("read {}: {error}", file.display()))
    };
    for pmu in [pmus.join("cpu_core"), atom] {
        let cpus = read(&pmu.join("cpus"))?;
        if cpus.trim().split(',').any(|range| cpu_in_range(cpu, range)) {
            let kind = read(&pmu.join("type"))?
                .trim()
                .parse::<u32>()
                .map_err(|error| format!("invalid {} PMU type: {error}", pmu.display()))?;
            // Linux's extended hardware events select a hybrid PMU in config[63:32].
            return Ok(INSTRUCTIONS | (u64::from(kind) << 32));
        }
    }
    Err(format!("no hybrid PMU owns CPU {cpu}"))
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn cpu_in_range(cpu: u32, range: &str) -> bool {
    let (first, last) = range.split_once('-').unwrap_or((range, range));
    matches!((first.parse::<u32>(), last.parse::<u32>()), (Ok(first), Ok(last))
        if (first..=last).contains(&cpu))
}
