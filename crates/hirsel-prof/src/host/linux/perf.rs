use std::collections::VecDeque;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::profile::Result;
pub(crate) use crate::record::{CPU_CLOCK, Event, Kind, Mapping, RUNTIME, Record, Sample};
use crate::unwind::Registers;

const RECORD_ID: u64 = (1 << 1) | (1 << 2) | (1 << 7); // TID, TIME, CPU
const SAMPLE_FIELDS: u64 = RECORD_ID | (1 << 0) // IP
    | (1 << 5) // CALLCHAIN
    | (1 << 8) // PERIOD
    | (1 << 12) // REGS_USER
    | (1 << 13); // STACK_USER

const PERF_RECORD_MISC_CPUMODE_MASK: u16 = 7;
const PERF_RECORD_MISC_KERNEL: u16 = 1;

#[cfg(target_arch = "x86_64")]
const REGISTERS: u64 = (1 << 6) | (1 << 7) | (1 << 8) | (1 << 19); // BP, SP, IP, R11
#[cfg(target_arch = "aarch64")]
const REGISTERS: u64 = (1 << 9) | (1 << 29) | (1 << 30) | (1 << 31) | (1 << 32); // X9, X29, LR, SP, PC

const PERF_FLAG_FD_CLOEXEC: libc::c_ulong = 1 << 3;
const PERF_ENABLE: libc::c_ulong = 0x2400;
const PERF_DISABLE: libc::c_ulong = 0x2401;

// Linux perf_event_attr, through PERF_ATTR_SIZE_VER3 (96 bytes).
#[repr(C)]
struct PerfAttr {
    kind: u32,
    size: u32,
    config: u64,
    freq: u64,
    sample_type: u64,
    read_format: u64,
    flags: u64,
    wakeup_events: u32,
    bp_type: u32,
    config1: u64,
    config2: u64,
    branch_sample_type: u64,
    sample_regs_user: u64,
    sample_stack_user: u32,
    clockid: i32,
}

// PERF_COUNT_SW_DUMMY does not sample. An enabled event still delivers mmap,
// comm and task records, including while the sampling events are disabled.
pub(crate) const TRACKING: Event = Event {
    name: "mapping tracking",
    unit: "",
    kind: 1,
    config: 9,
};

pub(crate) fn events(list: &str) -> Result<Vec<Event>> {
    let mut result = Vec::new();
    for name in list.split(',') {
        let (name, config) = match name.trim() {
            "cycles" => ("cycles", 0),
            "instructions" => ("instructions", 1),
            "cache-references" => ("cache-references", 2),
            "cache-misses" => ("cache-misses", 3),
            "branches" => ("branches", 4),
            "branch-misses" => ("branch-misses", 5),
            "bus-cycles" => ("bus-cycles", 6),
            "ref-cycles" => ("ref-cycles", 9),
            "cpu-clock" => {
                if result
                    .iter()
                    .any(|event: &Event| event.name == CPU_CLOCK.name)
                {
                    return Err("repeated --pmu event cpu-clock".into());
                }
                result.push(CPU_CLOCK);
                continue;
            }
            _ => return Err(format!("unknown --pmu event {name:?}").into()),
        };
        if result.iter().any(|event: &Event| event.name == name) {
            return Err(format!("repeated --pmu event {name}").into());
        }
        result.push(Event {
            name,
            unit: name,
            kind: 0,
            config,
        });
    }
    Ok(result)
}

pub(crate) fn monotonic_ns() -> io::Result<u64> {
    // SAFETY: zero is a valid initialization and clock_gettime fills the buffer.
    let mut ts: libc::timespec = unsafe { zeroed() };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64)
}

/// The user stack bytes each sample copies when `host.prof.stack_bytes` is absent.
pub(crate) const STACK_BYTES: u32 = hirsel_core_ids::prof_settings::STACK_BYTES.default as u32;

pub(crate) fn validate_settings(freq: u64, bytes: Option<u32>) -> Result<()> {
    let bytes = bytes.unwrap_or(STACK_BYTES);
    if freq == 0 {
        return Err("host.prof.cpu_hz must be positive".into());
    }
    let path = "/proc/sys/kernel/perf_event_max_sample_rate";
    if let Some(max) = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| text.trim().parse::<u64>().ok())
        && freq > max
    {
        return Err(format!(
            "host.prof.cpu_hz {freq} exceeds {path} ({max}); lower host.prof.cpu_hz"
        )
        .into());
    }
    if bytes == 0 || bytes > 65_408 || !bytes.is_multiple_of(8) {
        return Err("host.prof.stack_bytes must be a multiple of 8 between 8 and 65408".into());
    }
    Ok(())
}

pub(crate) fn open_error(err: io::Error, event: Event) -> String {
    let mut result = format!("perf_event_open({}): {err}", event.name);
    match err.raw_os_error() {
        Some(libc::EACCES | libc::EPERM | libc::ENOSYS) => {
            let paranoid = std::fs::read_to_string("/proc/sys/kernel/perf_event_paranoid");
            if let Ok(value) = paranoid {
                result.push_str(&format!("; perf_event_paranoid={}", value.trim()));
            }
            let seccomp = std::fs::read_to_string("/proc/thread-self/status").is_ok_and(|status| {
                status.lines().any(|line| {
                    line.strip_prefix("Seccomp:")
                        .is_some_and(|mode| mode.trim() != "0")
                })
            });
            if seccomp {
                result
                    .push_str("; a seccomp filter is active, check that it allows perf_event_open");
            }
            result.push_str("; confirm target access and request CAP_PERFMON or a host perf policy that permits user-space sampling");
        }
        Some(libc::EINVAL) => {
            result.push_str("; check the PMU event and /proc/sys/kernel/perf_event_max_sample_rate")
        }
        _ => {}
    }
    result
}

pub(crate) fn online_cpus() -> Result<Vec<i32>> {
    let contents = std::fs::read_to_string("/sys/devices/system/cpu/online")?;
    let mut cpus = Vec::new();
    for entry in contents.trim().split(',') {
        let (first, last) = entry.split_once('-').unwrap_or((entry, entry));
        cpus.extend(first.parse::<i32>()?..=last.parse::<i32>()?);
    }
    if cpus.is_empty() {
        return Err("no online CPUs for perf_event_open".into());
    }
    Ok(cpus)
}

pub(crate) struct PerfSettings {
    pub(crate) freq: u64,
    pub(crate) stack_bytes: u32,
    pub(crate) kernel: bool,
    pub(crate) sideband: bool,
    pub(crate) enable_on_exec: bool,
}

/// Decoded records the drain thread may hold for the importer. Past this the
/// drain stops reading, so the kernel rings overflow and count the loss in
/// PERF_RECORD_LOST, which the profile reports as samples_lost.
const BACKLOG_BYTES: usize = 64 << 20;

/// The perf rings of one capture. A drain thread empties them as they fill,
/// as `perf record` does, so the importer's unwinding and symbolization never
/// hold up the kernel's producer: each ring holds only a few samples of
/// copied user stack.
pub(crate) struct PerfGroup {
    rings: Arc<Mutex<Vec<Ring>>>,
    backlog: Arc<Backlog>,
    drain: Option<JoinHandle<()>>,
    sorter: EventSorter,
}

#[derive(Default)]
struct Backlog {
    state: Mutex<Drained>,
    ready: Condvar,
    room: Condvar,
}

/// What the drain passes since the last collect read, and the clock the
/// newest of them read before it read the rings.
#[derive(Default)]
struct Drained {
    records: Vec<Record>,
    watermark: u64,
    bytes: usize,
    error: Option<String>,
    stop: bool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn record_bytes(record: &Record) -> usize {
    size_of::<Record>()
        + match &record.kind {
            Kind::Sample(sample) => sample.stack.len() + size_of_val(sample.callers.as_slice()),
            _ => 0,
        }
}

fn poll_rings(rings: &Mutex<Vec<Ring>>, timeout: libc::c_int) -> io::Result<()> {
    let mut fds: Vec<_> = lock(rings)
        .iter()
        .map(|ring| libc::pollfd {
            fd: ring.fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    // A ring closed while this polls reports POLLNVAL; the next pass drops it.
    // SAFETY: poll gets the current vector length and never retains its pointer.
    if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) } < 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

fn drain(rings: &Mutex<Vec<Ring>>, backlog: &Backlog) -> Result<()> {
    loop {
        poll_rings(rings, 10)?;
        let watermark = monotonic_ns()?;
        let mut records = Vec::new();
        for ring in lock(rings).iter_mut() {
            ring.read(&mut records)?;
        }
        if records.is_empty() {
            // An exited target's ring polls as hung up until the group drops it.
            std::thread::sleep(Duration::from_millis(1));
        }
        let bytes = records.iter().map(record_bytes).sum::<usize>();
        let mut state = lock(&backlog.state);
        while state.bytes > BACKLOG_BYTES && !state.stop {
            state = backlog
                .room
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        // After a stop the final collect reads what is still in the rings,
        // so this pass goes ahead of it.
        state.records.extend(records);
        state.watermark = watermark;
        state.bytes += bytes;
        if state.stop {
            return Ok(());
        }
        backlog.ready.notify_one();
    }
}

impl PerfGroup {
    pub(crate) fn new() -> Self {
        Self {
            rings: Arc::default(),
            backlog: Arc::default(),
            drain: None,
            sorter: EventSorter::default(),
        }
    }

    fn start(&mut self) -> io::Result<()> {
        if self.drain.is_some() {
            return Ok(());
        }
        let (rings, backlog) = (self.rings.clone(), self.backlog.clone());
        self.drain = Some(
            std::thread::Builder::new()
                .name("hirsel-prof-drain".into())
                .spawn(move || {
                    if let Err(error) = drain(&rings, &backlog) {
                        lock(&backlog.state).error = Some(error.to_string());
                        backlog.ready.notify_one();
                    }
                })?,
        );
        Ok(())
    }

    fn stop(&mut self) {
        let Some(thread) = self.drain.take() else {
            return;
        };
        lock(&self.backlog.state).stop = true;
        self.backlog.room.notify_one();
        // The drain thread reports its failures through the backlog.
        #[expect(
            clippy::disallowed_methods,
            reason = "the drain thread reports its failures through the backlog; its join result carries nothing more"
        )]
        let _ = thread.join();
    }

    pub(crate) fn open(
        &mut self,
        tid: i32,
        cpu: i32,
        event: Event,
        settings: PerfSettings,
    ) -> io::Result<()> {
        self.add(tid, cpu, event, Some(settings))
    }

    pub(crate) fn open_tracking(&mut self, tid: i32) -> io::Result<()> {
        self.add(tid, -1, TRACKING, None)?;
        lock(&self.rings)
            .last()
            .expect("new tracking ring")
            .control(PERF_ENABLE)
    }

    fn add(
        &mut self,
        tid: i32,
        cpu: i32,
        event: Event,
        settings: Option<PerfSettings>,
    ) -> io::Result<()> {
        let mut flags = (1 << 0) | (1 << 6) | (1 << 18) | (1 << 25);
        if !settings.as_ref().is_some_and(|settings| settings.kernel) {
            flags |= 1 << 5; // exclude_kernel
        }
        if settings.as_ref().is_none_or(|settings| settings.sideband) {
            flags |= (1 << 8) | (1 << 9) | (1 << 13) | (1 << 23) | (1 << 24);
        }
        let (freq, sample_type, sample_regs_user, sample_stack_user) =
            if let Some(settings) = settings {
                flags |= (1 << 10) | (1 << 21); // Frequency mode, user callchain only.
                if settings.enable_on_exec {
                    flags |= 1 << 12;
                    if cpu != -1 {
                        flags |= (1 << 1) | (1 << 35); // Inherit within the thread group.
                    }
                }
                (
                    settings.freq,
                    SAMPLE_FIELDS,
                    REGISTERS,
                    settings.stack_bytes,
                )
            } else {
                (0, RECORD_ID, 0, 0)
            };
        let attr = PerfAttr {
            kind: event.kind,
            size: size_of::<PerfAttr>() as u32,
            config: event.config,
            freq,
            sample_type,
            read_format: 0,
            flags,
            wakeup_events: 1,
            bp_type: 0,
            config1: 0,
            config2: 0,
            branch_sample_type: 0,
            sample_regs_user,
            sample_stack_user,
            clockid: libc::CLOCK_MONOTONIC,
        };
        // SAFETY: the kernel reads a properly laid out, initialized attribute.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_perf_event_open,
                &attr,
                tid,
                cpu,
                -1,
                PERF_FLAG_FD_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a successful syscall transfers the descriptor to this process.
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        lock(&self.rings).push(Ring::map(tid, fd, event)?);
        // Drain from the first ring on, before the target runs.
        self.start()
    }

    /// The records every drain pass so far has made safe to apply in time
    /// order; with `done`, stop draining and return everything left.
    pub(crate) fn collect(&mut self, done: bool) -> Result<VecDeque<Record>> {
        if done {
            self.stop();
        }
        let (records, watermark, error) = {
            let mut state = lock(&self.backlog.state);
            state.bytes = 0;
            (
                std::mem::take(&mut state.records),
                state.watermark,
                state.error.take(),
            )
        };
        self.backlog.room.notify_one();
        if let Some(error) = error {
            return Err(error.into());
        }
        self.sorter.pending.extend(records);
        if done {
            for ring in lock(&self.rings).iter_mut() {
                ring.read(&mut self.sorter.pending)?;
            }
        }
        Ok(self.sorter.advance(watermark, done))
    }

    pub(crate) fn wait(&self) -> io::Result<()> {
        let state = lock(&self.backlog.state);
        if state.records.is_empty() && state.error.is_none() {
            drop(
                self.backlog
                    .ready
                    .wait_timeout(state, Duration::from_millis(10))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
        Ok(())
    }

    pub(crate) fn enable(&self, from: usize) -> io::Result<()> {
        for ring in &lock(&self.rings)[from..] {
            ring.control(PERF_ENABLE)?;
        }
        Ok(())
    }

    pub(crate) fn size(&self) -> usize {
        lock(&self.rings).len()
    }

    pub(crate) fn disable(&self) -> io::Result<()> {
        for ring in lock(&self.rings).iter() {
            ring.control(PERF_DISABLE)?;
        }
        Ok(())
    }
    pub(crate) fn truncate(&mut self, len: usize) {
        lock(&self.rings).truncate(len);
    }

    pub(crate) fn remove_tid(&mut self, tid: u32) -> Result<()> {
        let mut rings = lock(&self.rings);
        let mut index = 0;
        while index < rings.len() {
            if rings[index].tid as u32 == tid {
                let mut ring = rings.swap_remove(index);
                ring.read(&mut self.sorter.pending)?;
            } else {
                index += 1;
            }
        }
        Ok(())
    }
}

impl Drop for PerfGroup {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Ring {
    tid: i32,
    fd: OwnedFd,
    base: NonNull<u8>,
    map_len: usize,
    data_offset: usize,
    data_size: usize,
    tail: u64,
    event: Event,
}

// data_head, data_tail, data_offset and data_size in perf_event_mmap_page.
const HEAD: usize = 1024;
const TAIL: usize = 1032;
const OFFSET: usize = 1040;
const SIZE: usize = 1048;

impl Ring {
    fn map(tid: i32, fd: OwnedFd, event: Event) -> io::Result<Self> {
        // SAFETY: sysconf has no pointer argument.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        let page = usize::try_from(page).map_err(|_| io::Error::last_os_error())?;
        let map_len = page * 65;
        // SAFETY: this maps the kernel-owned perf metadata and ring at offset zero.
        let raw = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                map_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let base: NonNull<u8> = NonNull::new(raw.cast()).expect("mmap with a null hint");
        // SAFETY: the mapping is live, page-aligned, and both fields lie in its metadata page.
        let (offset, size) = unsafe {
            (
                base.as_ptr().add(OFFSET).cast::<u64>().read_volatile() as usize,
                base.as_ptr().add(SIZE).cast::<u64>().read_volatile() as usize,
            )
        };
        let ring = Self {
            tid,
            fd,
            base,
            map_len,
            data_offset: offset,
            data_size: size,
            tail: 0,
            event,
        };
        if offset < page || !size.is_power_of_two() || offset.checked_add(size) != Some(map_len) {
            return Err(io::Error::other("unexpected perf mmap ring layout"));
        }
        Ok(ring)
    }

    fn control(&self, request: libc::c_ulong) -> io::Result<()> {
        // SAFETY: these perf ioctls take a zero argument and a live perf descriptor.
        if unsafe { libc::ioctl(self.fd.as_raw_fd(), request, 0) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn copy(&self, tail: u64, out: &mut [u8]) {
        let index = (tail as usize) & (self.data_size - 1);
        let first = out.len().min(self.data_size - index);
        // SAFETY: each segment is in the mmap ring. Its producer cannot reuse
        // these bytes until we release data_tail after completing the copies.
        unsafe {
            let data = self.base.as_ptr().add(self.data_offset);
            std::ptr::copy_nonoverlapping(data.add(index), out.as_mut_ptr(), first);
            std::ptr::copy_nonoverlapping(data, out.as_mut_ptr().add(first), out.len() - first);
        }
    }

    fn read(&mut self, records: &mut Vec<Record>) -> Result<()> {
        // SAFETY: the aligned ABI fields live in the metadata page.
        let head = unsafe { AtomicU64::from_ptr(self.base.as_ptr().add(HEAD).cast()) }
            .load(Ordering::Acquire);
        if head.wrapping_sub(self.tail) > self.data_size as u64 {
            return Err("invalid kernel perf ring head".into());
        }
        loop {
            let remaining = head.wrapping_sub(self.tail);
            if remaining == 0 {
                break;
            }
            let mut header = [0u8; 8];
            if remaining < header.len() as u64 {
                return Err("short kernel perf record header".into());
            }
            self.copy(self.tail, &mut header);
            let kind = u32::from_ne_bytes(header[..4].try_into()?);
            let misc = u16::from_ne_bytes(header[4..6].try_into()?);
            let size = u16::from_ne_bytes(header[6..].try_into()?) as usize;
            if size < header.len() || size as u64 > remaining {
                return Err("invalid kernel perf record size".into());
            }
            let mut payload = vec![0; size - header.len()];
            self.copy(self.tail.wrapping_add(header.len() as u64), &mut payload);
            self.tail = self.tail.wrapping_add(size as u64);
            if let Some(record) = decode(kind, misc, &payload, self.event)? {
                records.push(record);
            }
        }
        // SAFETY: tail is an aligned, writable ABI field in the metadata page.
        unsafe { AtomicU64::from_ptr(self.base.as_ptr().add(TAIL).cast()) }
            .store(self.tail, Ordering::Release);
        Ok(())
    }
}

// SAFETY: a ring owns its mapping and descriptor, and the group reaches it
// only through the mutex that holds every ring.
unsafe impl Send for Ring {}

impl Drop for Ring {
    fn drop(&mut self) {
        // SAFETY: this ring owns exactly this mapping.
        unsafe { libc::munmap(self.base.as_ptr().cast(), self.map_len) };
    }
}

#[derive(Default)]
struct EventSorter {
    pending: Vec<Record>,
    previous: u64,
}

impl EventSorter {
    fn advance(&mut self, watermark: u64, done: bool) -> VecDeque<Record> {
        // Let a different CPU publish records through the following round.
        // For equal timestamps, apply metadata before using it for a sample.
        self.pending
            .sort_by_key(|record| (record.time, matches!(record.kind, Kind::Sample(_))));
        let ready = if done {
            self.pending.len()
        } else {
            self.pending
                .partition_point(|record| record.time < self.previous)
        };
        self.previous = watermark;
        self.pending.drain(..ready).collect()
    }
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn read(&mut self, count: usize) -> Result<&'a [u8]> {
        let (prefix, rest) = self
            .0
            .split_at_checked(count)
            .ok_or("short kernel perf record")?;
        self.0 = rest;
        Ok(prefix)
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_ne_bytes(self.read(8)?.try_into()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_ne_bytes(self.read(4)?.try_into()?))
    }
    fn name(&self) -> &'a [u8] {
        self.0.split(|&byte| byte == 0).next().unwrap_or_default()
    }
}

pub(super) fn decode(kind: u32, misc: u16, bytes: &[u8], event: Event) -> Result<Option<Record>> {
    let mut payload = Bytes(bytes);
    if kind == 9 {
        let pc = payload.u64()?;
        let pid = payload.u32()?;
        let tid = payload.u32()?;
        let time = payload.u64()?;
        let cpu = payload.u32()?;
        payload.u32()?; // reserved
        let period = payload.u64()?;
        let count = usize::try_from(payload.u64()?)?;
        let chain = payload.read(
            count
                .checked_mul(8)
                .ok_or("perf callchain length overflow")?,
        )?;
        let mut ips = chain
            .as_chunks::<8>()
            .0
            .iter()
            .copied()
            .map(u64::from_ne_bytes);
        // PERF_CONTEXT_USER begins the user segment with the interrupted PC.
        let callers = if ips.any(|ip| ip == (-512i64) as u64) && ips.next() == Some(pc) {
            ips.take_while(|ip| *ip < (-4095i64) as u64).collect()
        } else {
            Vec::new()
        };
        let abi = payload.u64()?;
        let registers = if abi == 0 {
            None
        } else {
            #[cfg(target_arch = "aarch64")]
            let probe = payload.u64()?;
            let bp = payload.u64()?;
            let second = payload.u64()?;
            let third = payload.u64()?;
            #[cfg(target_arch = "x86_64")]
            let probe = payload.u64()?;
            #[cfg(target_arch = "x86_64")]
            let (sp, pc_or_lr) = (second, third);
            #[cfg(target_arch = "aarch64")]
            let (sp, pc_or_lr) = {
                payload.u64()?; // PC is also the unadjusted PERF_SAMPLE_IP.
                (third, second)
            };
            (abi == 2).then_some(Registers {
                probe: Some(probe),
                ..Registers::new(pc, sp, bp, pc_or_lr)
            })
        };
        let saved = usize::try_from(payload.u64()?)?;
        let stack = if saved > 0 {
            let raw = payload.read(saved)?;
            let count = usize::try_from(payload.u64()?)?;
            raw.get(..count)
                .ok_or("invalid perf stack capture size")?
                .to_vec()
        } else {
            Vec::new()
        };
        return Ok(Some(Record {
            time,
            pid,
            tid,
            kind: Kind::Sample(Sample {
                pc,
                kernel: misc & PERF_RECORD_MISC_CPUMODE_MASK == PERF_RECORD_MISC_KERNEL,
                cpu: Some(cpu),
                period,
                event,
                registers,
                stack,
                callers,
            }),
        }));
    }
    if !matches!(kind, 1 | 2 | 3 | 4 | 7 | 10) {
        return Ok(None);
    }
    let trailer_size = 24; // TID, TIME, CPU.
    let split = bytes
        .len()
        .checked_sub(trailer_size)
        .ok_or("short perf record trailer")?;
    let mut trailer = Bytes(&bytes[split..]);
    let pid = trailer.u32()?;
    let tid = trailer.u32()?;
    let time = trailer.u64()?;
    let mut payload = Bytes(&bytes[..split]);
    let (pid, tid, kind) = match kind {
        1 | 10 => {
            let pid = payload.u32()?;
            let tid = payload.u32()?;
            let start = payload.u64()?;
            let end = start
                .checked_add(payload.u64()?)
                .ok_or("perf mapping overflows the address space")?;
            let offset = payload.u64()?;
            let (dev, inode) = if kind == 10 {
                let major = payload.u32()?;
                let minor = payload.u32()?;
                let inode = payload.u64()?;
                payload.read(16)?; // inode generation, prot, flags.
                (Some((major, minor)), inode)
            } else {
                (None, 0)
            };
            use std::os::unix::ffi::OsStrExt;
            let path = Path::new(std::ffi::OsStr::from_bytes(payload.name())).to_owned();
            (
                pid,
                tid,
                Kind::Mapping(Mapping {
                    start,
                    end,
                    offset,
                    path,
                    dev,
                    inode,
                }),
            )
        }
        2 => {
            payload.u64()?;
            (pid, tid, Kind::Lost(payload.u64()?))
        }
        3 => {
            let pid = payload.u32()?;
            let tid = payload.u32()?;
            let name = String::from_utf8_lossy(payload.name()).into_owned();
            (
                pid,
                tid,
                Kind::Comm {
                    name,
                    exec: misc & (1 << 13) != 0,
                },
            )
        }
        4 | 7 => {
            let pid = payload.u32()?;
            payload.u32()?; // parent process
            let tid = payload.u32()?;
            let parent = payload.u32()?;
            (
                pid,
                tid,
                if kind == 4 {
                    Kind::Exit
                } else {
                    Kind::Fork { parent }
                },
            )
        }
        _ => unreachable!(),
    };
    Ok(Some(Record {
        time,
        pid,
        tid,
        kind,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_the_probe_register_and_the_following_stack_bytes() {
        #[cfg(target_arch = "x86_64")]
        let regs = [0x8000, 0x7000, 0x2000, 0x6000];
        #[cfg(target_arch = "aarch64")]
        let regs = [0x6000, 0x8000, 0x3000, 0x7000, 0x2000];
        let pid_tid = (1u64 << 32) | 1;
        let payload: Vec<u8> = [0x2000, pid_tid, 1, 0, 17, 0, 2]
            .into_iter()
            .chain(regs)
            .chain([8, 0xaaff, 8])
            .flat_map(u64::to_ne_bytes)
            .collect();
        let Kind::Sample(sample) = decode(9, 2, &payload, CPU_CLOCK).unwrap().unwrap().kind else {
            panic!("expected a CPU sample");
        };
        let registers = sample.registers.unwrap();
        assert_eq!(
            (registers.pc, registers.sp, registers.fp, registers.probe),
            (0x2000, 0x7000, Some(0x8000), Some(0x6000))
        );
        #[cfg(target_arch = "x86_64")]
        assert_eq!(registers.link, Some(0x2000));
        #[cfg(target_arch = "aarch64")]
        assert_eq!(registers.link, Some(0x3000));
        assert_eq!(sample.stack, 0xaaffu64.to_ne_bytes());
    }

    #[test]
    fn perf_permission_errors_include_host_settings_for_a_blocked_syscall() {
        const CASE: &str = "host::linux::perf::tests::perf_permission_errors_include_host_settings_for_a_blocked_syscall";
        const CHILD: &str = "HIRSEL_PROF_TEST_PERF_DENIED";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([CASE, "--exact", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            // Verify the child executed this body rather than reporting an empty filter.
            assert!(String::from_utf8_lossy(&output.stdout).contains("checked perf refusal"));
            return;
        }

        // The child blocks one syscall and leaves the host's perf policy intact.
        let mut instructions = [
            libc::sock_filter {
                code: 0x20,
                jt: 0,
                jf: 0,
                k: 0,
            }, // seccomp_data.nr
            libc::sock_filter {
                code: 0x15,
                jt: 0,
                jf: 1,
                k: libc::SYS_perf_event_open as u32,
            },
            libc::sock_filter {
                code: 0x06,
                jt: 0,
                jf: 0,
                k: libc::SECCOMP_RET_ERRNO | libc::EACCES as u32,
            },
            libc::sock_filter {
                code: 0x06,
                jt: 0,
                jf: 0,
                k: libc::SECCOMP_RET_ALLOW,
            },
        ];
        let program = libc::sock_fprog {
            len: instructions.len() as u16,
            filter: instructions.as_mut_ptr(),
        };
        // SAFETY: the filter points to initialized instructions. The changes
        // apply to this isolated test thread and its descendants.
        unsafe {
            assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
            assert_eq!(
                libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &program),
                0
            );
        }
        let mut group = PerfGroup::new();
        let failure = group
            .open(
                0,
                -1,
                CPU_CLOCK,
                PerfSettings {
                    freq: 997,
                    stack_bytes: 32768,
                    kernel: false,
                    sideband: false,
                    enable_on_exec: false,
                },
            )
            .unwrap_err();
        assert_eq!(failure.raw_os_error(), Some(libc::EACCES));
        let diagnostic = open_error(failure, CPU_CLOCK);
        assert!(diagnostic.contains("perf_event_paranoid="), "{diagnostic}");
        assert!(
            diagnostic.contains("seccomp filter is active"),
            "{diagnostic}"
        );
        assert!(diagnostic.contains("CAP_PERFMON"), "{diagnostic}");
        println!("checked perf refusal");
    }
}
