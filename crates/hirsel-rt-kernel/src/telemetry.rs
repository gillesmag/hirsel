//! The telemetry sink (TEL-1..9). Each unit owns three fixed structures in host
//! memory outside every program budget: a ring of whole records, a table of open
//! spans, and cells. The memory is the process's sink region, which the launcher makes
//! and the bootstrap maps (launch.md "The Telemetry Unit"); a process started without
//! one has no sink, and each of the four rows is one load and a return. A row reveals
//! nothing to its caller, takes no step, starts no provider operation and persists
//! nothing.
//!
//! A sink has one writer, the executing unit, and one reader, the Telemetry Unit,
//! which maps the same region in its own process. Every word is an atomic, so the
//! reader sees whole values; only the ring's head and tail order the two sides.

use crate::unit;
use std::cell::Cell;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::sync::RwLock;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

const RELAXED: Ordering = Ordering::Relaxed;

mod record;
pub use record::decode;

/// The bit of a name that marks a record reporting a failed status. The ring
/// admits such a record into its reserved eighth.
pub const FAILED: u32 = 1 << 31;
/// The longest record body in bytes (TEL-4).
pub const MAX_BODY: usize = 240;
/// A histogram's buckets. Bucket `i` counts the durations in
/// `(2^(i-1), 2^i]` nanoseconds: the OTLP exponential histogram of scale 0
/// with offset -1.
pub const BUCKETS: usize = 65;

/// A record's header in ring words: `kind | flags << 8 | len << 16 | name << 32`,
/// then its stamp. `len` is the bytes that follow the header.
const HEADER: u64 = 2;
const LOSS_WORDS: u64 = HEADER + 4;
const EVENT: u64 = 1;
const SPAN: u64 = 2;
const LOSS: u64 = 3;
const START_LOST: u64 = 1;
/// A span lives in one of this many slots from its home, so `open` and `close`
/// read a bounded number of words.
const PROBE: usize = 8;
/// Sum, zero count, then the buckets.
const HISTOGRAM: usize = BUCKETS + 2;
/// The words before the counters in [`Sink::cell`]: spans lost at `open`,
/// updates past the cell bounds, unreported drops by class, ring bytes in use,
/// ring bytes, counters, histograms.
pub const STATS: usize = 8;

/// The bytes of a sink region's header: [`Config::words`] as little-endian words.
pub const REGION_HEADER: u64 = 6 * 8;
/// The region's words after its header: the operations that had no sink, then the
/// tied sinks handed out.
const PROCESS_WORDS: usize = 3;
const WRITER_ATTACHED: usize = 2;
/// A sink's words before its ring: head and tail (words ever written and drained),
/// unreported drops by class, the stamps of the first and last drop, spans lost at
/// `open` and updates past the cell bounds.
const CONTROL: usize = 8;

/// The geometry of a sink region: every sink of a process has these bounds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Config {
    /// Sinks for units, indexed by directory slot.
    pub units: u32,
    /// Sinks for executions tied to their thread.
    pub tied: u32,
    /// Ring bytes, rounded up to a power of two of words.
    pub ring_bytes: u32,
    /// Open-span slots, rounded up to a power of two.
    pub open_spans: u32,
    pub counters: u32,
    /// Latency histograms, indexed by name.
    pub histograms: u32,
}

impl Config {
    fn ring_words(&self) -> Option<usize> {
        (self.ring_bytes as usize)
            .div_ceil(8)
            .checked_next_power_of_two()
    }

    fn span_slots(&self) -> Option<usize> {
        match self.open_spans as usize {
            0 => Some(0),
            n => n.checked_next_power_of_two(),
        }
    }

    /// One sink's words: its control words, ring, span table and cells.
    fn sink_words(&self) -> Option<usize> {
        CONTROL
            .checked_add(self.ring_words()?)?
            .checked_add(self.span_slots()?.checked_mul(2)?)?
            .checked_add(self.counters as usize)?
            .checked_add((self.histograms as usize).checked_mul(HISTOGRAM)?)
    }

    /// The six geometry words a sink region's header and the launcher's `Attach` carry
    /// (launch.md "The Telemetry Unit"), in field order.
    pub fn words(&self) -> [u64; 6] {
        [
            self.units,
            self.tied,
            self.ring_bytes,
            self.open_spans,
            self.counters,
            self.histograms,
        ]
        .map(u64::from)
    }

    /// The geometry six words name, or none when one does not fit its field.
    pub fn from_words(words: [u64; 6]) -> Option<Self> {
        let [units, tied, ring_bytes, open_spans, counters, histograms] =
            words.map(|w| u32::try_from(w).ok());
        Some(Self {
            units: units?,
            tied: tied?,
            ring_bytes: ring_bytes?,
            open_spans: open_spans?,
            counters: counters?,
            histograms: histograms?,
        })
    }

    /// A sink region's size: its header of geometry words, the process words, then
    /// every sink. `None` when the sum does not fit.
    pub fn region_bytes(&self) -> Option<u64> {
        let sinks = (self.units as usize).checked_add(self.tied as usize)?;
        let words = (REGION_HEADER as usize / 8)
            .checked_add(PROCESS_WORDS)?
            .checked_add(self.sink_words()?.checked_mul(sinks)?)?;
        u64::try_from(words).ok()?.checked_mul(8)
    }
}

/// One drained record. A name keeps its [`FAILED`] bit.
#[derive(Debug, Eq, PartialEq)]
pub enum Record<'a> {
    Event {
        name: u32,
        stamp: u64,
        body: &'a [u8],
    },
    /// `start` is absent when the span table had no room at `open`, or the span
    /// was never opened in this unit.
    Span {
        id: u64,
        name: u32,
        start: Option<u64>,
        end: u64,
        body: &'a [u8],
    },
    /// The records dropped since the previous admitted one.
    Loss(Loss),
}

/// Dropped records by class (ordinary, then failed status), with the stamps of
/// the first and the last drop.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Loss {
    pub dropped: [u64; 2],
    pub first: u64,
    pub last: u64,
}

/// A latency histogram's cells (see [`BUCKETS`]).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Histogram {
    pub sum: u64,
    pub zero: u64,
    pub buckets: [u64; BUCKETS],
}

/// One sink: views of its words in a region.
#[derive(Clone, Copy)]
pub struct Sink<'a> {
    control: &'a [AtomicU64; CONTROL],
    ring: &'a [AtomicU64],
    span_ids: &'a [AtomicU64],
    span_starts: &'a [AtomicU64],
    counters: &'a [AtomicU64],
    histograms: &'a [AtomicU64],
}

const HEAD: usize = 0;
const TAIL: usize = 1;
const DROPPED: usize = 2;
const FIRST_DROP: usize = 4;
const LAST_DROP: usize = 5;
const OPEN_LOST: usize = 6;
const CELL_LOST: usize = 7;

fn bump(cell: &AtomicU64, by: u64) {
    cell.store(cell.load(RELAXED).wrapping_add(by), RELAXED);
}

/// A sink region: its header, the process words, then the unit sinks by directory
/// slot and the tied ones, each laid out as [`Config::sink_words`] says.
#[derive(Clone, Copy)]
pub struct Region<'a> {
    words: &'a [AtomicU64],
    config: Config,
    ring: usize,
    spans: usize,
    sink: usize,
}

impl<'a> Region<'a> {
    /// The region of `config` over `words`, the whole mapping from its header on.
    /// `None` when `words` is not exactly that region's size. The header is not read.
    pub fn new(words: &'a [AtomicU64], config: Config) -> Option<Self> {
        let bytes = config.region_bytes()?;
        (words.len() as u64)
            .checked_mul(8)
            .filter(|&b| b == bytes)?;
        Some(Self {
            words,
            config,
            ring: config.ring_words()?,
            spans: config.span_slots()?,
            sink: config.sink_words()?,
        })
    }

    pub fn config(&self) -> Config {
        self.config
    }

    fn process(&self, word: usize) -> &'a AtomicU64 {
        &self.words[REGION_HEADER as usize / 8 + word]
    }

    /// Whether a recording runtime mapped the region for writing.
    pub fn writer_attached(&self) -> bool {
        self.process(WRITER_ATTACHED).load(RELAXED) == 1
    }

    /// The operations that had no sink.
    pub fn unit_lost(&self) -> u64 {
        self.process(0).load(RELAXED)
    }

    /// The sinks: the units by directory slot from 0, then the tied ones.
    pub fn sinks(&self) -> usize {
        self.config.units as usize + self.config.tied as usize
    }

    /// Sink `at` of [`Self::sinks`].
    pub fn sink(&self, at: usize) -> Option<Sink<'a>> {
        if at >= self.sinks() {
            return None;
        }
        let from = REGION_HEADER as usize / 8 + PROCESS_WORDS + at * self.sink;
        let words = &self.words[from..from + self.sink];
        let (control, rest) = words.split_at(CONTROL);
        let (ring, rest) = rest.split_at(self.ring);
        let (span_ids, rest) = rest.split_at(self.spans);
        let (span_starts, rest) = rest.split_at(self.spans);
        let (counters, histograms) = rest.split_at(self.config.counters as usize);
        Some(Sink {
            control: control.try_into().expect("CONTROL words"),
            ring,
            span_ids,
            span_starts,
            counters,
            histograms,
        })
    }

    /// The sink of the unit in directory slot `slot`.
    pub fn unit(&self, slot: u32) -> Option<Sink<'a>> {
        (slot < self.config.units)
            .then(|| self.sink(slot as usize))
            .flatten()
    }

    /// Hand out the next tied sink, or none when every one is taken.
    fn next_tied(&self) -> Option<u32> {
        let tied = u64::from(self.config.tied);
        self.process(1)
            .fetch_update(RELAXED, RELAXED, |next| (next < tied).then_some(next + 1))
            .ok()
            .map(|at| at as u32)
    }
}

impl Sink<'_> {
    /// Append one record, or count it dropped.
    pub fn emit(&self, name: u32, body: &[u8], stamp: u64) {
        self.append(EVENT, name, stamp, None, body);
    }

    /// Stamp the start of `span`. Zero names no span.
    pub fn open(&self, span: u64, stamp: u64) {
        if span == 0 {
            return;
        }
        let slot = self
            .span_slot(span, span)
            .or_else(|| self.span_slot(span, 0));
        match slot {
            Some(at) => {
                self.span_ids[at].store(span, RELAXED);
                self.span_starts[at].store(stamp, RELAXED);
            }
            None => bump(&self.control[OPEN_LOST], 1),
        }
    }

    /// Finish `span`: one record with both stamps, and its duration in the
    /// latency histogram of `name`. The histogram is fed even when the ring
    /// drops the record (TEL-6).
    pub fn close(&self, span: u64, name: u32, body: &[u8], stamp: u64) {
        let slot = (span != 0).then(|| self.span_slot(span, span)).flatten();
        let start = slot.map(|at| {
            self.span_ids[at].store(0, RELAXED);
            self.span_starts[at].load(RELAXED)
        });
        if let Some(start) = start {
            match self.histogram_cells(name) {
                Some(cells) => {
                    let duration = stamp.saturating_sub(start);
                    bump(&cells[0], duration);
                    let bucket = match duration {
                        0 => 1,
                        d => 2 + (64 - (d - 1).leading_zeros()) as usize,
                    };
                    bump(&cells[bucket], 1);
                }
                None => bump(&self.control[CELL_LOST], 1),
            }
        }
        self.append(SPAN, name, stamp, Some((start, span)), body);
    }

    /// Add to a counter, wrapping.
    pub fn add(&self, cell: u32, n: u64) {
        match self.counters.get(cell as usize) {
            Some(counter) => bump(counter, n),
            None => bump(&self.control[CELL_LOST], 1),
        }
    }

    /// The slot holding `id` among the `PROBE` slots of `span`. Zero finds a
    /// free one.
    fn span_slot(&self, span: u64, id: u64) -> Option<usize> {
        let mask = self.span_ids.len().checked_sub(1)?;
        let home = (span.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as usize;
        (0..PROBE.min(mask + 1))
            .map(|i| (home + i) & mask)
            .find(|&at| self.span_ids[at].load(RELAXED) == id)
    }

    /// `start` is present for a span record, and holds its start when known.
    fn append(
        &self,
        kind: u64,
        name: u32,
        stamp: u64,
        span: Option<(Option<u64>, u64)>,
        body: &[u8],
    ) {
        let failed = usize::from(name & FAILED != 0);
        let size = self.ring.len() as u64;
        let limit = if failed == 1 { size } else { size - size / 8 };
        let lost = [
            self.control[DROPPED + 0].load(RELAXED),
            self.control[DROPPED + 1].load(RELAXED),
        ];
        let pending = lost != [0, 0];
        let prefix = u64::from(span.is_some()) * 16;
        let need = HEADER
            + (prefix + body.len() as u64).div_ceil(8)
            + if pending { LOSS_WORDS } else { 0 };
        let head = self.control[HEAD].load(RELAXED);
        let used = head - self.control[TAIL].load(Ordering::Acquire);
        if body.len() > MAX_BODY || used + need > limit {
            if !pending {
                self.control[FIRST_DROP].store(stamp, RELAXED);
            }
            self.control[LAST_DROP].store(stamp, RELAXED);
            self.control[DROPPED + failed].store(lost[failed] + 1, RELAXED);
            return;
        }
        let mut at = head;
        let mut put = |word: u64| {
            self.ring[at as usize & (self.ring.len() - 1)].store(word, RELAXED);
            at += 1;
        };
        if pending {
            put(LOSS | 32 << 16);
            put(stamp);
            put(lost[0]);
            put(lost[1]);
            put(self.control[FIRST_DROP].load(RELAXED));
            put(self.control[LAST_DROP].load(RELAXED));
            self.control[DROPPED + 0].store(0, RELAXED);
            self.control[DROPPED + 1].store(0, RELAXED);
        }
        let flags = u64::from(span.is_some_and(|(start, _)| start.is_none())) * START_LOST;
        put(kind | flags << 8 | (prefix + body.len() as u64) << 16 | u64::from(name) << 32);
        put(stamp);
        if let Some((start, id)) = span {
            put(start.unwrap_or(0));
            put(id);
        }
        for chunk in body.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            put(u64::from_le_bytes(word));
        }
        self.control[HEAD].store(at, Ordering::Release);
    }

    fn word(&self, at: u64) -> u64 {
        self.ring[at as usize & (self.ring.len() - 1)].load(RELAXED)
    }

    /// Hand every record written so far to `each`, oldest first, and free its
    /// ring space.
    pub fn drain(&self, mut each: impl FnMut(Record<'_>)) {
        let head = self.control[HEAD].load(Ordering::Acquire);
        let mut at = self.control[TAIL].load(RELAXED);
        let mut bytes = [0; 32 + MAX_BODY];
        while at != head {
            let len = (self.word(at) >> 16) as u16;
            let words = HEADER + u64::from(len).div_ceil(8);
            let raw = &mut bytes[..words as usize * 8];
            for (i, chunk) in raw.chunks_exact_mut(8).enumerate() {
                chunk.copy_from_slice(&self.word(at + i as u64).to_le_bytes());
            }
            each(decode(raw).expect("the sink writes whole records").0);
            at += words;
            self.control[TAIL].store(at, Ordering::Release);
        }
    }

    /// Whether the ring holds no record.
    pub fn is_empty(&self) -> bool {
        self.control[HEAD].load(Ordering::Acquire) == self.control[TAIL].load(RELAXED)
    }

    /// Copy whole records, oldest first, into `out` as their ring words in
    /// little-endian order, free their ring space, and return the bytes
    /// written. A record that does not fit `out` whole stays in the ring.
    ///
    /// The ring's words are its writer's, which may be foreign code. A backlog
    /// larger than the ring, or a record longer than any record or than the
    /// backlog left, ends the drain and discards the backlog; the second result
    /// says so.
    pub fn drain_into(&self, out: &mut [u8]) -> (usize, bool) {
        let longest = HEADER + (MAX_BODY as u64 + 16).div_ceil(8);
        let head = self.control[HEAD].load(Ordering::Acquire);
        let mut at = self.control[TAIL].load(RELAXED);
        let mut wrote = 0;
        let discard = || {
            self.control[TAIL].store(head, Ordering::Release);
        };
        if head.wrapping_sub(at) > self.ring.len() as u64 {
            discard();
            return (0, true);
        }
        while at != head {
            let len = u64::from((self.word(at) >> 16) as u16);
            let words = HEADER + len.div_ceil(8);
            if words > longest || words > head - at {
                discard();
                return (wrote, true);
            }
            let Some(into) = out.get_mut(wrote..wrote + words as usize * 8) else {
                break;
            };
            for (i, chunk) in into.chunks_exact_mut(8).enumerate() {
                chunk.copy_from_slice(&self.word(at + i as u64).to_le_bytes());
            }
            wrote += into.len();
            at += words;
            self.control[TAIL].store(at, Ordering::Release);
        }
        (wrote, false)
    }

    /// The sink's cells as one array of words: [`STATS`] counts, then the
    /// counters, then each histogram's sum, zero count and buckets. `None`
    /// past the end.
    pub fn cell(&self, at: u64) -> Option<u64> {
        let at = usize::try_from(at).ok()?;
        let stats = [
            self.open_lost(),
            self.cell_lost(),
            self.control[DROPPED + 0].load(RELAXED),
            self.control[DROPPED + 1].load(RELAXED),
            (self.control[HEAD].load(RELAXED))
                .wrapping_sub(self.control[TAIL].load(RELAXED))
                .min(self.ring.len() as u64)
                * 8,
            self.ring.len() as u64 * 8,
            self.counters.len() as u64,
            (self.histograms.len() / HISTOGRAM) as u64,
        ];
        if let Some(&stat) = stats.get(at) {
            return Some(stat);
        }
        let at = at - STATS;
        let cell = match at.checked_sub(self.counters.len()) {
            None => &self.counters[at],
            Some(at) => self.histograms.get(at)?,
        };
        Some(cell.load(RELAXED))
    }

    /// The drops no `Loss` record reports yet. Exact once the writer is quiet.
    pub fn unreported(&self) -> Loss {
        Loss {
            dropped: [
                self.control[DROPPED + 0].load(RELAXED),
                self.control[DROPPED + 1].load(RELAXED),
            ],
            first: self.control[FIRST_DROP].load(RELAXED),
            last: self.control[LAST_DROP].load(RELAXED),
        }
    }

    pub fn counter(&self, cell: u32) -> Option<u64> {
        Some(self.counters.get(cell as usize)?.load(RELAXED))
    }

    pub fn histogram(&self, name: u32) -> Option<Histogram> {
        let cells = self.histogram_cells(name)?;
        Some(Histogram {
            sum: cells[0].load(RELAXED),
            zero: cells[1].load(RELAXED),
            buckets: std::array::from_fn(|i| cells[2 + i].load(RELAXED)),
        })
    }

    fn histogram_cells(&self, name: u32) -> Option<&[AtomicU64]> {
        let at = ((name & !FAILED) as usize).checked_mul(HISTOGRAM)?;
        self.histograms.get(at..at.checked_add(HISTOGRAM)?)
    }

    /// Spans whose start found no table slot.
    pub fn open_lost(&self) -> u64 {
        self.control[OPEN_LOST].load(RELAXED)
    }

    /// Updates aimed past the counter or histogram bound.
    pub fn cell_lost(&self) -> u64 {
        self.control[CELL_LOST].load(RELAXED)
    }
}

/// A mapped sink region, unmapped when dropped.
pub struct Mapping {
    base: *mut AtomicU64,
    len: usize,
    config: Config,
}

// SAFETY: the mapping is shared memory of atomics; every access is atomic.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

fn refused(detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("the telemetry sink region is refused: {detail}"),
    )
}

impl Mapping {
    /// Make a sealed shared-memory region initialized with `config`.
    pub fn create(config: Config) -> io::Result<OwnedFd> {
        let bytes = config
            .region_bytes()
            .ok_or_else(|| refused("size overflow"))?;
        let fd = crate::host::sys::shared_memory(bytes)?;
        let mapping = Self::open(fd.as_fd(), Some(config))?;
        for (word, value) in mapping.words().iter().zip(config.words()) {
            word.store(value, RELAXED);
        }
        Ok(fd)
    }

    /// Map the region `fd` holds. Its geometry is `config` when given, else its
    /// header's, and the object must be a shared memory object of exactly that
    /// region's size (sealed against resizing on Linux).
    pub fn open(fd: BorrowedFd<'_>, config: Option<Config>) -> io::Result<Self> {
        let raw = fd.as_raw_fd();
        // SAFETY: a stat record is plain data, valid when zeroed.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fstat writes one stat record.
        if unsafe { libc::fstat(raw, &mut stat) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(refused("not a shared memory object"));
        }
        if !crate::host::sys::shared_memory_fixed(raw) {
            return Err(refused("not sealed against resizing"));
        }
        let size = u64::try_from(stat.st_size).map_err(|_| refused("a negative size"))?;
        let len = usize::try_from(size).map_err(|_| refused("too large"))?;
        if size < REGION_HEADER {
            return Err(refused("smaller than its header"));
        }
        // SAFETY: a fresh shared mapping of the whole object, owned by the result.
        let base = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                raw,
                0,
            )
        };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut mapping = Self {
            base: base.cast(),
            len,
            config: Config::from_words([0; 6]).expect("zero fits"),
        };
        let config = match config {
            Some(config) => config,
            None => {
                let header = std::array::from_fn(|i| mapping.words()[i].load(RELAXED));
                Config::from_words(header).ok_or_else(|| refused("a header out of range"))?
            }
        };
        let bytes = config
            .region_bytes()
            .ok_or_else(|| refused("a size past the address space"))?;
        if size != crate::host::sys::shared_memory_size(bytes) {
            return Err(refused("not the size its geometry states"));
        }
        mapping.config = config;
        Ok(mapping)
    }

    fn words(&self) -> &[AtomicU64] {
        // SAFETY: the mapping holds `len` bytes of page-aligned shared memory until drop.
        unsafe { std::slice::from_raw_parts(self.base, self.len / 8) }
    }

    pub fn region(&self) -> Region<'_> {
        let bytes = self.config.region_bytes().expect("checked at open") as usize;
        Region::new(&self.words()[..bytes / 8], self.config).expect("checked at open")
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: the mapping is this value's and no view outlives it.
        unsafe { libc::munmap(self.base.cast(), self.len) };
    }
}

/// The process's region, mapped for the process by [`bootstrap`]: its first word and
/// geometry. A null base is a process with no sink.
static BASE: AtomicPtr<AtomicU64> = AtomicPtr::new(std::ptr::null_mut());
static WORDS: AtomicUsize = AtomicUsize::new(0);
static GEOMETRY: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];

thread_local! {
    /// This thread's tied sink: unassigned, an index, or `NO_SINK`.
    static TIED: Cell<u32> = const { Cell::new(UNASSIGNED) };
}
const UNASSIGNED: u32 = u32::MAX;
const NO_SINK: u32 = u32::MAX - 1;

fn region() -> Option<Region<'static>> {
    let base = BASE.load(Ordering::Acquire);
    if base.is_null() {
        return None;
    }
    let config = Config::from_words(GEOMETRY.each_ref().map(|w| u64::from(w.load(RELAXED))))?;
    // SAFETY: `bootstrap` mapped these words for the rest of the process.
    let words = unsafe { std::slice::from_raw_parts(base, WORDS.load(RELAXED)) };
    Region::new(words, config)
}

/// Map the region the launcher gave this process, named in
/// [`hirsel_core_ids::launch::TELEMETRY_SINK_ENV`] as `PPID:FD`, and remove the
/// variable. Without the variable the process has no sink. A variable that does not
/// name the parent and a sink descriptor, or a descriptor that is not a region of the
/// size its header states, is an error that ends the start.
///
/// # Safety
/// No other thread exists.
#[cfg_attr(hirsel_runtime_size, optimize(size))]
pub unsafe fn bootstrap() -> io::Result<()> {
    use hirsel_core_ids::launch::{
        INGRESS_TELEMETRY_SINK_FD, TELEMETRY_SINK_ENV, TELEMETRY_SINK_FD,
    };
    let Some(value) = std::env::var_os(TELEMETRY_SINK_ENV) else {
        return Ok(());
    };
    // SAFETY: the environment is read before any other thread starts.
    unsafe { std::env::remove_var(TELEMETRY_SINK_ENV) };
    // SAFETY: getppid has no failure.
    let parent = unsafe { libc::getppid() };
    let fd = value
        .to_str()
        .and_then(|value| value.split_once(':'))
        .filter(|(pid, _)| pid.parse::<i32>().ok() == Some(parent))
        .and_then(|(_, fd)| fd.parse::<i32>().ok())
        .filter(|fd| [TELEMETRY_SINK_FD, INGRESS_TELEMETRY_SINK_FD].contains(fd))
        .ok_or_else(|| refused("HIRSEL_TELEMETRY_SINK does not name the parent's descriptor"))?;
    // SAFETY: F_GETFD only reads the descriptor's flags.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return Err(refused("its descriptor is not open"));
    }
    // SAFETY: the launcher transferred this descriptor to the process alone.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mapping = Mapping::open(fd.as_fd(), None)?;
    let region = mapping.region();
    for (word, value) in GEOMETRY.iter().zip(region.config.words()) {
        word.store(value as u32, RELAXED);
    }
    WORDS.store(region.words.len(), RELAXED);
    BASE.store(region.words.as_ptr().cast_mut(), Ordering::Release);
    // The process keeps the mapping and lets the descriptor go.
    std::mem::forget(mapping);
    Ok(())
}

/// Let the replay reader distinguish an empty stream from an uninstrumented image.
pub fn acknowledge_recording_writer() {
    if let Some(region) = region() {
        region.process(WRITER_ATTACHED).store(1, RELAXED);
    }
}

fn sink() -> Option<Sink<'static>> {
    let region = region()?;
    let key = unit::current_key();
    let sink = if key == unit::UnitKey::NONE {
        let mut at = TIED.get();
        if at == UNASSIGNED {
            at = region.next_tied().unwrap_or(NO_SINK);
            TIED.set(at);
        }
        (at < region.config.tied)
            .then(|| region.sink(region.config.units as usize + at as usize))
            .flatten()
    } else {
        region.unit(key.slot())
    };
    if sink.is_none() {
        region.process(0).fetch_add(1, RELAXED);
    }
    sink
}

fn now() -> u64 {
    crate::tasks::clock::monotonic_ns()
}

/// # Safety
/// `data` is readable for `len` bytes, or `len` is zero.
unsafe fn body<'a>(data: *const u8, len: u64) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: the caller passes a live plain value of `len` bytes.
    unsafe { std::slice::from_raw_parts(data, len as usize) }
}

/// # Safety
/// `data` is readable for `len` bytes, or `len` is zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_telemetry_emit(name: u32, data: *const u8, len: u64) {
    if name >= crate::wake_phases::DIAG_NAME_BASE {
        if crate::wake_phases::enabled() {
            // SAFETY: the caller's contract is this function's.
            crate::wake_phases::handle_diag(name, unsafe { body(data, len) });
        }
        return;
    }
    if let Some(sink) = sink() {
        // SAFETY: the caller's contract is this function's.
        sink.emit(name, unsafe { body(data, len) }, now());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_telemetry_open(span: u64) {
    if let Some(sink) = sink() {
        sink.open(span, now());
    }
}

/// # Safety
/// `data` is readable for `len` bytes, or `len` is zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_telemetry_close(
    span: u64,
    name: u32,
    data: *const u8,
    len: u64,
) {
    if let Some(sink) = sink() {
        // SAFETY: the caller's contract is this function's.
        sink.close(span, name, unsafe { body(data, len) }, now());
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_telemetry_add(cell: u32, n: u64) {
    if let Some(sink) = sink() {
        sink.add(cell, n);
    }
}

/// A region the Telemetry Unit holds under a transfer, mapped with the geometry the
/// launcher's `Attach` named and never its header's (launch.md "The Telemetry Unit").
struct Held {
    transfer: u64,
    kind: u64,
    mapping: Mapping,
    detaching: bool,
    /// Backlogs discarded because a record did not fit what its ring holds.
    discarded: AtomicU64,
}

/// The regions the Telemetry Unit holds, by slot. A released slot is reused.
static HELD: RwLock<Vec<Option<Held>>> = RwLock::new(Vec::new());
/// The launcher's count of processes started with no region.
static UNFUNDED: AtomicU64 = AtomicU64::new(0);

fn held() -> std::sync::RwLockReadGuard<'static, Vec<Option<Held>>> {
    HELD.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn held_mut() -> std::sync::RwLockWriteGuard<'static, Vec<Option<Held>>> {
    HELD.write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Hold the region `fd` under `transfer` for a process of `kind`, mapped as `config`.
/// The object must be a region of exactly the size `config` gives.
pub fn attach(transfer: u64, kind: u64, config: Config, fd: BorrowedFd<'_>) -> io::Result<()> {
    let mapping = Mapping::open(fd, Some(config))?;
    let held = Held {
        transfer,
        kind,
        mapping,
        detaching: false,
        discarded: AtomicU64::new(0),
    };
    let mut slots = held_mut();
    match slots.iter_mut().find(|slot| slot.is_none()) {
        Some(slot) => *slot = Some(held),
        None => slots.push(Some(held)),
    }
    Ok(())
}

/// The process of the region held under `transfer` has ended: release the region once
/// its rings are drained.
pub fn detach(transfer: u64) {
    for held in held_mut().iter_mut().flatten() {
        if held.transfer == transfer {
            held.detaching = true;
        }
    }
}

/// Release every detaching region whose rings are empty, handing `each` its transfer.
/// Returns whether a detaching region still holds records.
pub fn release(mut each: impl FnMut(u64)) -> bool {
    let mut waiting = false;
    for slot in held_mut().iter_mut() {
        let Some(held) = slot.as_ref().filter(|held| held.detaching) else {
            continue;
        };
        let region = held.mapping.region();
        if (0..region.sinks())
            .filter_map(|at| region.sink(at))
            .all(|sink| sink.is_empty())
        {
            each(held.transfer);
            *slot = None;
        } else {
            waiting = true;
        }
    }
    waiting
}

/// The launcher's count of processes started with no region.
pub fn unfunded(count: u64) {
    UNFUNDED.store(count, RELAXED);
}

/// Drain sink `at` of the region in slot `region` into `data` ([`Sink::drain_into`]),
/// counting a discarded backlog. An empty slot or absent sink drains nothing.
///
/// # Safety
/// `data` is writable for `cap` bytes, or `cap` is zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_telemetry_drain(
    region: u64,
    at: u64,
    data: *mut u8,
    cap: u64,
) -> u64 {
    if cap == 0 {
        return 0;
    }
    let slots = held();
    let Some(held) = usize::try_from(region)
        .ok()
        .and_then(|r| slots.get(r)?.as_ref())
    else {
        return 0;
    };
    let Some(sink) = usize::try_from(at)
        .ok()
        .and_then(|at| held.mapping.region().sink(at))
    else {
        return 0;
    };
    // SAFETY: the caller passes a live buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(data, cap as usize) };
    let (wrote, discarded) = sink.drain_into(out);
    if discarded {
        held.discarded.fetch_add(1, RELAXED);
    }
    wrote as u64
}

/// A word the Telemetry Unit reads; an absent word reads 0. With `region` 2^64-1 it is
/// the Unit's: 0 the region slots, 1 the clock every stamp is read from, now, 2 the
/// launcher's count of processes started with no region. With `at` 2^64-1 it is the
/// held region's: 0 its transfer (0 for an empty slot), 1 its process kind, 2 its sinks,
/// 3 the operations that had no sink, 4 the backlogs discarded. Otherwise it is word
/// `cell` of that region's sink `at` ([`Sink::cell`]).
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_telemetry_cell(region: u64, at: u64, cell: u64) -> u64 {
    let slots = held();
    if region == u64::MAX {
        return match cell {
            0 => slots.len() as u64,
            1 => now(),
            2 => UNFUNDED.load(RELAXED),
            _ => 0,
        };
    }
    let Some(held) = usize::try_from(region)
        .ok()
        .and_then(|r| slots.get(r)?.as_ref())
    else {
        return 0;
    };
    let view = held.mapping.region();
    if at == u64::MAX {
        return match cell {
            0 => held.transfer,
            1 => held.kind,
            2 => view.sinks() as u64,
            3 => view.unit_lost(),
            4 => held.discarded.load(RELAXED),
            _ => 0,
        };
    }
    usize::try_from(at)
        .ok()
        .and_then(|at| view.sink(at)?.cell(cell))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
