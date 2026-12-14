//! Bounded per-thread chunks for passive runtime observation.
pub(crate) use hirsel_observation_format::Kind;
use hirsel_observation_format::{GapCause, HEADER_BYTES, MAGIC, RECORD_BYTES, payload_bytes};
use std::{
    cell::{Cell, RefCell, UnsafeCell},
    fs::File,
    io::{self, BufWriter, Write},
    mem::MaybeUninit,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use {
    crate::prof_sampler::{Stack, sampler},
    crate::tasks::State,
};

const DEFAULT_CHUNK_BYTES: usize = RECORD_BYTES;
const LIVE_MEMORY_CHUNK_BYTES: usize = 512 * 1024;

const MAX_CHUNK_BYTES: usize = 64 * 1024 * 1024;

thread_local! {
    static WRITER: RefCell<Option<Writer>> = const { RefCell::new(None) };
    /// Records emitted while this thread's writer was already in use, as by
    /// an allocation inside the runtime's own writer: count, first and last
    /// time. The writer stores them as an omitted gap.
    static NESTED: Cell<[u64; 3]> = const { Cell::new([0; 3]) };
    static TASKS: Cell<bool> = const { Cell::new(false) };
}

/// Make `writer` this thread's writer. The previous one retires after the
/// slot is released, so records it emits while retiring reach the new one.
fn install(writer: Option<Writer>) {
    TASKS.set(writer.as_ref().is_some_and(|writer| writer.tasks));
    drop(WRITER.replace(writer));
}
static RUN: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

pub struct Chunk {
    data: UnsafeCell<Box<[MaybeUninit<u8>]>>,
    /// Zero gives the producer custody. Publishing a length passes custody to
    /// the drain thread until it has copied the prefix and reset the length.
    len: AtomicUsize,
}

// SAFETY: after publishing len the one producer leaves the bytes untouched
// until the one consumer hands them back with a release store of zero.
unsafe impl Sync for Chunk {}

impl Chunk {
    fn new(bytes: usize) -> Result<Self, std::collections::TryReserveError> {
        let mut data = Vec::new();
        data.try_reserve_exact(bytes)?;
        data.resize_with(bytes, MaybeUninit::uninit);
        Ok(Self {
            data: UnsafeCell::new(data.into_boxed_slice()),
            len: AtomicUsize::new(0),
        })
    }

    pub fn drain(&self, output: &mut impl Write) -> io::Result<bool> {
        let len = self.len.load(Ordering::Acquire);
        if len != 0 {
            // SAFETY: the acquire takes the published prefix before releasing
            // this chunk back to the producer.
            output.write_all(unsafe {
                std::slice::from_raw_parts((&*self.data.get()).as_ptr().cast::<u8>(), len)
            })?;
            self.len.store(0, Ordering::Release);
        }
        Ok(len != 0)
    }
}

pub struct Thread {
    pub chunks: [Chunk; 2],
    dead: AtomicBool,
    pub lost: AtomicU64,
    memory_emitted: AtomicU64,
    tid: u32,
}

impl Thread {
    pub fn new(tid: u32, bytes: usize) -> Result<Self, std::collections::TryReserveError> {
        Ok(Self {
            chunks: [Chunk::new(bytes)?, Chunk::new(bytes)?],
            dead: AtomicBool::new(false),
            lost: 0.into(),
            memory_emitted: 0.into(),
            tid,
        })
    }
}

pub struct Writer {
    thread: Arc<Thread>,
    index: usize,
    used: usize,
    capacity: usize,
    tasks: bool,
    lost: u64,
    memory_emitted: u64,
    /// Drops not yet stored as a `Gap`, by cause: count, first and last time.
    gaps: [[u64; 3]; 2],
    /// The drain of a live run, woken as each chunk seals.
    drain: Option<Arc<Shared>>,
}

impl Writer {
    pub fn new(thread: Arc<Thread>, capacity: usize, tasks: bool) -> Self {
        Self {
            thread,
            index: 0,
            used: 0,
            capacity,
            tasks,
            lost: 0,
            memory_emitted: 0,
            gaps: [[0; 3]; 2],
            drain: None,
        }
    }

    fn seal(&mut self) {
        if self.used != 0 {
            let chunk = &self.thread.chunks[self.index];
            chunk.len.store(self.used, Ordering::Release);
            self.used = 0;
            self.index ^= 1;
            if let Some(shared) = &self.drain {
                shared.drain.unpark();
            }
        }
    }

    pub fn append(&mut self, kind: Kind, words: &[u64], bytes: &[u8]) {
        self.append_at(now_ns(), kind, words, bytes);
    }

    pub fn append_at(&mut self, now: u64, kind: Kind, words: &[u64], bytes: &[u8]) {
        self.memory_emitted += u64::from(kind.is_memory());
        let cause = if self.flush_gaps(now) {
            match self.write(now, kind, words, bytes) {
                Ok(()) => return,
                Err(cause) => cause,
            }
        } else {
            GapCause::Lost
        };
        self.dropped(cause, [1, now, now]);
    }

    fn dropped(&mut self, cause: GapCause, [count, first, last]: [u64; 3]) {
        let gap = &mut self.gaps[cause as usize - 1];
        if gap[0] == 0 {
            gap[1] = first;
        }
        gap[0] += count;
        gap[2] = gap[2].max(last);
        self.lost = self.lost.saturating_add(count);
    }

    #[inline]
    fn take_nested(&mut self) {
        if NESTED.get()[0] != 0 {
            self.dropped(GapCause::Omitted, NESTED.take());
        }
    }

    /// False when a pending gap could not be stored ahead of the next record.
    fn flush_gaps(&mut self, now: u64) -> bool {
        for cause in [GapCause::Lost, GapCause::Omitted] {
            let [count, first, last] = self.gaps[cause as usize - 1];
            if count != 0 {
                match self.write(now, Kind::Gap, &[cause as u64, count, first, last], &[]) {
                    Ok(()) | Err(GapCause::Omitted) => self.gaps[cause as usize - 1] = [0; 3],
                    Err(GapCause::Lost) => return false,
                }
            }
        }
        true
    }

    fn write(&mut self, ts: u64, kind: Kind, words: &[u64], bytes: &[u8]) -> Result<(), GapCause> {
        let (Ok(words_len), Ok(bytes_len), Some(payload)) = (
            u16::try_from(words.len()),
            u32::try_from(bytes.len()),
            payload_bytes(words.len(), bytes.len()),
        ) else {
            return Err(GapCause::Omitted);
        };
        let needed = HEADER_BYTES + payload;
        if needed > self.capacity.min(RECORD_BYTES) {
            return Err(GapCause::Omitted);
        }
        if needed > self.capacity - self.used {
            self.seal();
        }
        let chunk = &self.thread.chunks[self.index];
        if self.used == 0 && chunk.len.load(Ordering::Acquire) != 0 {
            return Err(GapCause::Lost);
        }
        // SAFETY: this writer is the only producer and owns this
        // chunk until seal gives custody to the drain thread.
        let data = unsafe { &mut *chunk.data.get() };
        let dst = &mut data[self.used..self.used + needed];
        dst[..HEADER_BYTES].write_copy_of_slice(&header(
            ts,
            self.thread.tid,
            kind as u16,
            words_len,
            bytes_len,
        ));
        for (dst, word) in dst[HEADER_BYTES..].chunks_exact_mut(8).zip(words) {
            dst.write_copy_of_slice(&word.to_le_bytes());
        }
        dst[HEADER_BYTES + words.len() * 8..].write_copy_of_slice(bytes);
        self.used += needed;
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.take_nested();
        self.flush_gaps(now_ns());
        self.seal();
        self.thread.lost.store(self.lost, Ordering::Relaxed);
        self.thread
            .memory_emitted
            .store(self.memory_emitted, Ordering::Relaxed);
        self.thread.dead.store(true, Ordering::Release);
    }
}

fn header(ts: u64, tid: u32, kind: u16, words: u16, bytes: u32) -> [u8; HEADER_BYTES] {
    let mut header = [0; HEADER_BYTES];
    header[..8].copy_from_slice(&ts.to_le_bytes());
    header[8..12].copy_from_slice(&tid.to_le_bytes());
    header[12..14].copy_from_slice(&kind.to_le_bytes());
    header[14..16].copy_from_slice(&words.to_le_bytes());
    header[16..].copy_from_slice(&bytes.to_le_bytes());
    header
}

/// A writer in use on this thread counts as present.
pub(crate) fn enabled() -> bool {
    WRITER.with(|slot| slot.try_borrow().map_or(true, |writer| writer.is_some()))
}

pub(crate) fn now_ns() -> u64 {
    crate::tasks::clock::monotonic_ns()
}

pub(crate) fn append(kind: Kind, words: &[u64], bytes: &[u8]) {
    WRITER.with(|slot| {
        let Ok(mut slot) = slot.try_borrow_mut() else {
            return nested(kind);
        };
        if let Some(writer) = slot.as_mut() {
            writer.take_nested();
            if writer.tasks || kind.is_untimed() {
                writer.append(kind, words, bytes);
            }
        }
    });
}

#[cold]
fn nested(kind: Kind) {
    if !(TASKS.get() || kind.is_untimed()) {
        return;
    }
    let now = now_ns();
    let [count, first, _] = NESTED.get();
    NESTED.set([count + 1, if count == 0 { now } else { first }, now]);
}

pub(super) fn task_state([unit, id]: [u64; 2], state: State, reason: Reason, object: u64) {
    let tag = match state {
        State::Ready => 0,
        State::Running => 1,
        State::Waiting | State::ChannelDeadline | State::CellChannelDeadline => 2,
        State::Provider => 3,
        State::Ended => 4,
    };
    append(Kind::State, &[unit, id, tag, reason as u64, object], &[]);
}

struct Shared {
    tasks: bool,
    chunk_bytes: usize,
    live_memory: bool,
    /// Workers publish their buffers at startup. Hooks access only TLS.
    new_threads: Mutex<Vec<Arc<Thread>>>,
    done: AtomicBool,
    /// The drain waits here between passes; the run's end wakes it.
    drain: crate::host::park::Parker,
}

/// Register before executing tasks. Nested schedulers reuse the same thread's
/// chunks. The guard closes that thread's final chunk outside program code.
pub struct Worker(bool);

impl Worker {
    pub fn enter() -> Self {
        if enabled() {
            return Self(false);
        }
        let Some(shared) = RUN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            return Self(false);
        };
        let tid = crate::host::sys::thread_id() as u32;
        let (thread, capacity) = match Thread::new(tid, shared.chunk_bytes) {
            Ok(thread) => (thread, shared.chunk_bytes),
            #[expect(clippy::unwrap_used, reason = "zero capacity allocates nothing")]
            Err(_) => (Thread::new(tid, 0).unwrap(), 0),
        };
        let slot = Arc::new(thread);
        shared
            .new_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(slot.clone());
        let mut writer = Writer::new(slot, capacity, shared.tasks);
        writer.drain = Some(shared.clone());
        install(Some(writer));
        Self(true)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if self.0 {
            install(None);
        }
    }
}

pub struct Run {
    shared: Arc<Shared>,
    drain: Option<JoinHandle<io::Result<()>>>,
    sampler: Option<(Arc<AtomicBool>, JoinHandle<()>)>,
}

/// Sample this process's running threads `hz` times a second as
/// [`Kind::CpuSample`] records until `stop`.
fn sample_cpu(hz: u64, stop: &AtomicBool) {
    let mut sampler = match sampler() {
        Ok(sampler) => sampler,
        Err(error) => {
            eprintln!("hirsel: cannot sample CPU: {error}");
            return;
        }
    };
    let _worker = Worker::enter();
    let interval = Duration::from_nanos(1_000_000_000 / hz);
    let mut stack = Box::new(Stack {
        tid: 0,
        truncated: false,
        len: 0,
        pcs: [0; Stack::DEPTH],
    });
    let mut words = vec![0u64; 3 + Stack::DEPTH];
    let mut frames = Vec::with_capacity(1 + 4 * Stack::DEPTH);
    let mut last = now_ns();
    while !stop.load(Ordering::Acquire) {
        thread::sleep(interval);
        let now = now_ns();
        let period = now - last;
        last = now;
        sampler.round(&mut stack, &mut |stack| {
            words[0] = stack.tid & u64::from(u32::MAX);
            words[1] = period;
            words[2] = u64::from(stack.truncated);
            words[3..3 + stack.len].copy_from_slice(&stack.pcs[..stack.len]);
            append(Kind::CpuSample, &words[..3 + stack.len], &[]);
            // The pair the PC table gives now: the image may be gone when the
            // profile is read.
            frames.clear();
            frames.push(words[0]);
            if crate::code::frames(&stack.pcs[..stack.len], &mut frames) > 0 {
                append(Kind::CodeFrames, &frames, &[]);
            }
        });
    }
}

impl Run {
    #[cfg(feature = "record")]
    pub fn start_replay() -> Option<Self> {
        Self::start_with(true)
    }

    /// Call before taking the environment grant snapshot. The generated
    /// process entry owns access to the environment at that point.
    pub fn start() -> Option<Self> {
        Self::start_with(false)
    }

    fn start_with(replay: bool) -> Option<Self> {
        let path = std::env::var_os("HIRSEL_PROFILE")?;
        let size = std::env::var_os("HIRSEL_PROFILE_CHUNK_BYTES");
        let memory = match crate::mem_prof::read_settings() {
            Ok(settings) => settings,
            Err(reason) => {
                eprintln!("hirsel: {reason}");
                return None;
            }
        };
        let rss_ns = memory.as_ref().map_or(0, |m| m.policy.rss_ms * 1_000_000);
        if !replay && memory.as_ref().is_some_and(|settings| !settings.sampled) {
            eprintln!(
                "hirsel: a live memory profile is sampled; record a tape and use 'hirsel prof replay --mem=exact'"
            );
            return None;
        }
        let tasks = std::env::var_os("HIRSEL_PROFILE_TASKS").is_none_or(|value| value != "0");
        let hz = std::env::var_os("HIRSEL_PROFILE_CPU_HZ");
        // SAFETY: the generated executable calls this at process entry.
        unsafe {
            std::env::remove_var("HIRSEL_PROFILE");
            std::env::remove_var("HIRSEL_PROFILE_CHUNK_BYTES");
            std::env::remove_var("HIRSEL_PROFILE_TASKS");
            std::env::remove_var("HIRSEL_PROFILE_CPU_HZ");
        }
        let hz = match hz {
            None => None,
            Some(value) => match value.to_str().and_then(|text| text.parse::<u64>().ok()) {
                Some(hz @ 1..=1_000_000) if !replay => Some(hz),
                _ => {
                    eprintln!(
                        "hirsel: HIRSEL_PROFILE_CPU_HZ requires 1 to 1000000 samples a second"
                    );
                    return None;
                }
            },
        };
        let live_memory = !replay && memory.is_some();
        let default_size = if live_memory {
            LIVE_MEMORY_CHUNK_BYTES
        } else {
            DEFAULT_CHUNK_BYTES
        };
        let size = size.map_or(Some(default_size), |value| {
            value
                .to_str()?
                .parse::<usize>()
                .ok()
                .filter(|size| (RECORD_BYTES..=MAX_CHUNK_BYTES).contains(size))
        });
        let Some(size) = size else {
            eprintln!(
                "hirsel: HIRSEL_PROFILE_CHUNK_BYTES requires {RECORD_BYTES} to {MAX_CHUNK_BYTES} bytes"
            );
            return None;
        };
        match Self::open(path, size, tasks, live_memory, rss_ns) {
            Ok(mut run) => {
                if let Some(hz) = hz {
                    let stop = Arc::new(AtomicBool::new(false));
                    let flag = stop.clone();
                    match thread::Builder::new()
                        .name("hirsel-sampler".into())
                        .spawn(move || sample_cpu(hz, &flag))
                    {
                        Ok(handle) => run.sampler = Some((stop, handle)),
                        Err(error) => eprintln!("hirsel: cannot sample CPU: {error}"),
                    }
                }
                match memory {
                    Some(settings) if replay => crate::mem_prof::start(settings),
                    Some(settings) => crate::mem_prof::start_live(settings),
                    None => {}
                }
                Some(run)
            }
            Err(error) => {
                eprintln!("hirsel: cannot start runtime profile: {error}");
                None
            }
        }
    }

    fn open(
        path: impl AsRef<std::path::Path>,
        chunk_bytes: usize,
        tasks: bool,
        live_memory: bool,
        rss_ns: u64,
    ) -> io::Result<Self> {
        let mut output = BufWriter::new(File::options().write(true).truncate(true).open(path)?);
        output.write_all(&MAGIC)?;
        if let Some(maps) = crate::host::sys::mappings() {
            let stamp = now_ns();
            let pid = std::process::id();
            for line in maps
                .split(|&byte| byte == b'\n')
                .filter(|line| !line.is_empty())
            {
                let len = u32::try_from(line.len()).map_err(io::Error::other)?;
                output.write_all(&header(stamp, pid, Kind::Mapping as u16, 0, len))?;
                output.write_all(line)?;
            }
        }
        output.flush()?;
        let shared = Arc::new(Shared {
            tasks,
            chunk_bytes,
            live_memory,
            new_threads: Mutex::default(),
            done: AtomicBool::new(false),
            drain: crate::host::park::Parker::new(),
        });
        let reader = shared.clone();
        let drain = thread::Builder::new()
            .name("hirsel-profile".into())
            .spawn(move || drain(&reader, output, rss_ns))?;
        *RUN.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(shared.clone());
        crate::prof_units::start_units(tasks);
        Ok(Self {
            shared,
            drain: Some(drain),
            sampler: None,
        })
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Some((stop, sampler)) = self.sampler.take() {
            stop.store(true, Ordering::Release);
            #[expect(
                clippy::disallowed_methods,
                reason = "a stopped sampler is reported, not unwrapped"
            )]
            let sampled = sampler.join();
            if sampled.is_err() {
                eprintln!("hirsel: CPU sampler stopped");
            }
        }
        // Every runtime worker has returned, so all registered chunks are sealed.
        if crate::mem_prof::enabled() {
            let _worker = Worker::enter();
            crate::mem_prof::finish();
        }
        crate::prof_units::stop_units();
        *RUN.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.shared.done.store(true, Ordering::Release);
        #[expect(clippy::unwrap_used, reason = "a run drops its drain thread once")]
        let drain = self.drain.take().unwrap();
        self.shared.drain.unpark();
        #[expect(
            clippy::disallowed_methods,
            reason = "a stopped writer is reported, not unwrapped"
        )]
        let drained = drain.join();
        match drained {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("hirsel: cannot finish runtime profile: {error}"),
            Err(_) => eprintln!("hirsel: runtime profile writer stopped"),
        }
    }
}

fn drain(shared: &Shared, mut output: impl Write, rss_ns: u64) -> io::Result<()> {
    let mut threads: Vec<(Arc<Thread>, usize)> = Vec::new();
    let mut next_rss = 0;
    let mut peak = None::<Arc<crate::mem_prof::Residency>>;
    let mut last = None;
    loop {
        let done = shared.done.load(Ordering::Acquire);
        threads.extend(
            shared
                .new_threads
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .drain(..)
                .map(|thread| (thread, 0)),
        );
        let mut index = 0;
        while index < threads.len() {
            let (worker, next) = &mut threads[index];
            let dead = worker.dead.load(Ordering::Acquire);
            for _ in 0..2 {
                if !worker.chunks[*next].drain(&mut output)? {
                    break;
                }
                *next ^= 1;
            }
            if dead {
                loss_footer(&mut output, worker)?;
                threads.swap_remove(index);
            } else {
                index += 1;
            }
        }
        if done {
            for (label, snapshot) in [peak, last].into_iter().enumerate() {
                if let Some(snapshot) = snapshot {
                    write_residency(&mut output, label as u64, &snapshot)?;
                }
            }
            output.write_all(&header(now_ns(), 0, Kind::End as u16, 0, 0))?;
            return output.flush();
        }
        if shared.live_memory {
            let now = now_ns();
            if now >= next_rss
                && let Some(read) = crate::mem_prof::residency()
            {
                next_rss = now.saturating_add(rss_ns);
                let read = Arc::new(read);
                if peak.as_ref().is_none_or(|peak| read.rss > peak.rss) {
                    peak = Some(read.clone());
                }
                last = Some(read);
            }
        }
        let pass = crate::tasks::clock::monotonic_ns().saturating_add(1_000_000);
        shared.drain.park(Some(pass));
    }
}

fn loss_footer(output: &mut impl Write, worker: &Thread) -> io::Result<()> {
    output.write_all(&header(now_ns(), worker.tid, Kind::Loss as u16, 2, 0))?;
    output.write_all(&worker.lost.load(Ordering::Relaxed).to_le_bytes())?;
    output.write_all(&worker.memory_emitted.load(Ordering::Relaxed).to_le_bytes())
}

fn write_residency(
    output: &mut impl Write,
    label: u64,
    read: &crate::mem_prof::Residency,
) -> io::Result<()> {
    output.write_all(&header(
        read.timestamp,
        0,
        Kind::ResidentSnapshot as u16,
        2,
        0,
    ))?;
    output.write_all(&label.to_le_bytes())?;
    output.write_all(&read.rss.to_le_bytes())?;
    for &(id, bytes) in &read.samples {
        output.write_all(&header(
            read.timestamp,
            0,
            Kind::ResidentMember as u16,
            3,
            0,
        ))?;
        output.write_all(&label.to_le_bytes())?;
        output.write_all(&id.to_le_bytes())?;
        output.write_all(&bytes.to_le_bytes())?;
    }
    Ok(())
}

static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

pub(crate) fn run_id() -> u64 {
    NEXT_RUN.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum Reason {
    None = 0,
    ChannelRecv = 1,
    ChannelSend = 2,
    Join = 3,
    Timer = 4,
    ProviderIo = 5,
    StepSlice = 6,
}

#[derive(Clone, Copy)]
#[repr(u64)]
pub enum WakeSource {
    Task = 1,
    Timer = 2,
    Net = 3,
    Cancel = 4,
    Unknown = 5,
}

pub struct HostInterval([u64; 3]);

impl HostInterval {
    pub fn begin([unit, task]: [u64; 2], site: u64) -> Self {
        let interval = Self([unit, task, site]);
        append(Kind::HostBegin, &interval.0, &[]);
        interval
    }
}

impl Drop for HostInterval {
    fn drop(&mut self) {
        append(Kind::HostEnd, &self.0, &[]);
    }
}

#[derive(Clone, Copy)]
#[repr(u64)]
pub enum Phase {
    Wait = 1,
    Issue = 2,
    Resume = 3,
    Deliver = 4,
    Abort = 5,
}

pub struct Callback {
    token: u64,
    phase: Phase,
    start: u64,
}

impl Callback {
    pub fn begin(token: u64, phase: Phase) -> Self {
        Self {
            token,
            phase,
            start: timing_start(),
        }
    }
}

impl Drop for Callback {
    fn drop(&mut self) {
        if self.start != 0 {
            append(
                Kind::IoCallback,
                &[
                    self.token,
                    self.phase as u64,
                    now_ns().saturating_sub(self.start),
                ],
                &[],
            );
        }
    }
}

pub(crate) fn timing_start() -> u64 {
    if WRITER.with(|slot| {
        slot.try_borrow().map_or(true, |writer| {
            writer.as_ref().is_some_and(|writer| writer.tasks)
        })
    }) {
        now_ns()
    } else {
        0
    }
}

pub(crate) fn pending(token: u64, start: u64) {
    if start != 0 {
        append(
            Kind::IoPending,
            &[token, now_ns().saturating_sub(start)],
            &[],
        );
    }
}

#[cfg(feature = "testing")]
pub mod testing {
    use super::*;

    /// Run `emit` while this thread's writer is in use, as code reached from
    /// inside the writer would.
    pub fn while_writing(emit: impl FnOnce()) {
        WRITER.with(|slot| {
            let _in_use = slot.borrow_mut();
            emit();
        });
    }

    /// A runtime stream built by the production chunk writer: one writer per
    /// worker TID, drained in the order the test chooses, then LOSS footers
    /// and END as the drain thread writes them.
    pub struct Stream {
        chunk_bytes: usize,
        workers: Vec<(Arc<Thread>, Option<Writer>)>,
        bytes: Vec<u8>,
    }

    impl Stream {
        pub fn new(chunk_bytes: usize) -> Self {
            Self {
                chunk_bytes,
                workers: Vec::new(),
                bytes: MAGIC.to_vec(),
            }
        }

        #[expect(clippy::unwrap_used, reason = "test helper: failure fails the test")]
        fn writer(&mut self, tid: u32) -> &mut Writer {
            let index = match self
                .workers
                .iter()
                .position(|(thread, _)| thread.tid == tid)
            {
                Some(index) => index,
                None => {
                    let thread = Arc::new(Thread::new(tid, self.chunk_bytes).unwrap());
                    let writer = Writer::new(thread.clone(), self.chunk_bytes, true);
                    self.workers.push((thread, Some(writer)));
                    self.workers.len() - 1
                }
            };
            self.workers[index].1.as_mut().unwrap()
        }

        /// Run `emit` with worker `tid`'s writer as this thread's writer.
        pub fn on_this_thread(&mut self, tid: u32, emit: impl FnOnce()) {
            self.writer(tid);
            #[expect(clippy::unwrap_used, reason = "writer(tid) registered it")]
            let (_, slot) = self
                .workers
                .iter_mut()
                .find(|(thread, _)| thread.tid == tid)
                .unwrap();
            install(slot.take());
            emit();
            TASKS.set(false);
            *slot = WRITER.take();
        }

        pub fn record(&mut self, tid: u32, ts: u64, kind: Kind, words: &[u64]) {
            self.writer(tid).append_at(ts, kind, words, &[]);
        }

        /// Copy each sealed chunk of every worker, as one drain pass does.
        #[expect(clippy::unwrap_used, reason = "test helper: failure fails the test")]
        pub fn drain(&mut self) {
            for (thread, _) in &self.workers {
                for chunk in &thread.chunks {
                    chunk.drain(&mut self.bytes).unwrap();
                }
            }
        }

        #[expect(clippy::unwrap_used, reason = "test helper: failure fails the test")]
        pub fn finish(mut self) -> Vec<u8> {
            for (_, writer) in &mut self.workers {
                drop(writer.take());
            }
            self.drain();
            for (thread, _) in &self.workers {
                loss_footer(&mut self.bytes, thread).unwrap();
            }
            self.bytes
                .extend_from_slice(&header(now_ns(), 0, Kind::End as u16, 0, 0));
            self.bytes
        }
    }

    /// Write mapping records through the production chunk writer, then end the
    /// stream cleanly. Cross-crate format tests use this to exercise the same
    /// writer the runtime uses; a record the writer refuses is absent.
    #[expect(clippy::unwrap_used, reason = "test helper: failure fails the test")]
    pub fn mapping_stream(chunk_bytes: usize, payloads: &[&[u8]]) -> Vec<u8> {
        let thread = Arc::new(Thread::new(3, chunk_bytes).unwrap());
        let mut writer = Writer::new(thread.clone(), chunk_bytes, true);
        for payload in payloads {
            writer.append(Kind::Mapping, &[], payload);
        }
        drop(writer);
        let mut stream = MAGIC.to_vec();
        for chunk in &thread.chunks {
            chunk.drain(&mut stream).unwrap();
        }
        stream.extend_from_slice(&header(now_ns(), 0, Kind::End as u16, 0, 0));
        stream
    }
}
