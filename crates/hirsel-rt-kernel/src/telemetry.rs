//! The telemetry sink (TEL-1..9). Each unit owns three fixed structures in host
//! memory outside every program budget: a ring of whole records, a table of open
//! spans, and cells. Nothing exists until a reader attaches; until then each of
//! the four rows is one load and a return. A row reveals nothing to its caller,
//! takes no step, starts no provider operation and persists nothing.
//!
//! A sink has one writer, the executing unit, and one reader. Every word is an
//! atomic, so a reader on another thread sees whole values; only the ring's
//! head and tail order the two sides.

use crate::unit;
use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const RELAXED: Ordering = Ordering::Relaxed;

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

/// The per-unit bounds a reader fixes when it attaches.
#[derive(Clone, Copy, Debug)]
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
    /// The host memory an attach takes: every sink's ring, span table and cells.
    /// `None` when the sum does not fit.
    pub fn bytes(&self) -> Option<u64> {
        let ring = u64::from(self.ring_bytes)
            .div_ceil(8)
            .checked_next_power_of_two()?;
        let spans = match u64::from(self.open_spans) {
            0 => 0,
            n => n.checked_next_power_of_two()?,
        };
        let cells = u64::from(self.counters) + u64::from(self.histograms) * HISTOGRAM as u64;
        let sink = ring
            .checked_add(spans.checked_mul(2)?)?
            .checked_add(cells)?;
        sink.checked_mul(8)?
            .checked_mul(u64::from(self.units) + u64::from(self.tied))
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

    /// A sink region's size: its header of geometry words, then every sink.
    pub fn region_bytes(&self) -> Option<u64> {
        self.bytes()?.checked_add(REGION_HEADER)
    }
}

/// The bytes of a sink region's header: [`Config::words`] as little-endian words.
pub const REGION_HEADER: u64 = 6 * 8;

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

pub struct Sink {
    ring: Box<[AtomicU64]>,
    /// Words ever written and words ever drained.
    head: AtomicU64,
    tail: AtomicU64,
    dropped: [AtomicU64; 2],
    first_drop: AtomicU64,
    last_drop: AtomicU64,
    span_ids: Box<[AtomicU64]>,
    span_starts: Box<[AtomicU64]>,
    open_lost: AtomicU64,
    counters: Box<[AtomicU64]>,
    histograms: Box<[AtomicU64]>,
    cell_lost: AtomicU64,
}

fn words(count: usize) -> Option<Box<[AtomicU64]>> {
    let mut cells = Vec::new();
    cells.try_reserve_exact(count).ok()?;
    cells.resize_with(count, AtomicU64::default);
    Some(cells.into_boxed_slice())
}

fn bump(cell: &AtomicU64, by: u64) {
    cell.store(cell.load(RELAXED).wrapping_add(by), RELAXED);
}

impl Sink {
    /// `None` when the host refuses the memory.
    pub fn new(config: Config) -> Option<Self> {
        let ring = (config.ring_bytes as usize)
            .div_ceil(8)
            .checked_next_power_of_two()?;
        let spans = match config.open_spans as usize {
            0 => 0,
            n => n.checked_next_power_of_two()?,
        };
        Some(Self {
            ring: words(ring)?,
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            dropped: [AtomicU64::new(0), AtomicU64::new(0)],
            first_drop: AtomicU64::new(0),
            last_drop: AtomicU64::new(0),
            span_ids: words(spans)?,
            span_starts: words(spans)?,
            open_lost: AtomicU64::new(0),
            counters: words(config.counters as usize)?,
            histograms: words((config.histograms as usize).checked_mul(HISTOGRAM)?)?,
            cell_lost: AtomicU64::new(0),
        })
    }

    /// Append one record, or count it dropped.
    pub fn emit(&self, name: u32, body: &[u8], stamp: u64) {
        self.append(EVENT, name, stamp, None, body);
    }

    /// Stamp the start of `span`. Zero names no span.
    pub fn open(&self, span: u64, stamp: u64) {
        let slot = (span != 0)
            .then(|| {
                self.span_slot(span, span)
                    .or_else(|| self.span_slot(span, 0))
            })
            .flatten();
        match slot {
            Some(at) => {
                self.span_ids[at].store(span, RELAXED);
                self.span_starts[at].store(stamp, RELAXED);
            }
            None => bump(&self.open_lost, 1),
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
                None => bump(&self.cell_lost, 1),
            }
        }
        self.append(SPAN, name, stamp, Some(start), body);
    }

    /// Add to a counter, wrapping.
    pub fn add(&self, cell: u32, n: u64) {
        match self.counters.get(cell as usize) {
            Some(counter) => bump(counter, n),
            None => bump(&self.cell_lost, 1),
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
    fn append(&self, kind: u64, name: u32, stamp: u64, start: Option<Option<u64>>, body: &[u8]) {
        let failed = usize::from(name & FAILED != 0);
        let size = self.ring.len() as u64;
        let limit = if failed == 1 { size } else { size - size / 8 };
        let lost = [self.dropped[0].load(RELAXED), self.dropped[1].load(RELAXED)];
        let pending = lost != [0, 0];
        let prefix = u64::from(start.is_some()) * 8;
        let need = HEADER
            + (prefix + body.len() as u64).div_ceil(8)
            + if pending { LOSS_WORDS } else { 0 };
        let head = self.head.load(RELAXED);
        let used = head - self.tail.load(Ordering::Acquire);
        if body.len() > MAX_BODY || used + need > limit {
            if !pending {
                self.first_drop.store(stamp, RELAXED);
            }
            self.last_drop.store(stamp, RELAXED);
            self.dropped[failed].store(lost[failed] + 1, RELAXED);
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
            put(self.first_drop.load(RELAXED));
            put(self.last_drop.load(RELAXED));
            self.dropped[0].store(0, RELAXED);
            self.dropped[1].store(0, RELAXED);
        }
        let flags = u64::from(start == Some(None)) * START_LOST;
        put(kind | flags << 8 | (prefix + body.len() as u64) << 16 | u64::from(name) << 32);
        put(stamp);
        if let Some(start) = start {
            put(start.unwrap_or(0));
        }
        for chunk in body.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            put(u64::from_le_bytes(word));
        }
        self.head.store(at, Ordering::Release);
    }

    fn word(&self, at: u64) -> u64 {
        self.ring[at as usize & (self.ring.len() - 1)].load(RELAXED)
    }

    /// Hand every record written so far to `each`, oldest first, and free its
    /// ring space.
    pub fn drain(&self, mut each: impl FnMut(Record<'_>)) {
        let head = self.head.load(Ordering::Acquire);
        let mut at = self.tail.load(RELAXED);
        let mut bytes = [0; MAX_BODY + 8];
        while at != head {
            let header = self.word(at);
            let stamp = self.word(at + 1);
            let len = usize::from((header >> 16) as u16);
            let body = &mut bytes[..len.next_multiple_of(8)];
            for (i, chunk) in body.chunks_exact_mut(8).enumerate() {
                chunk.copy_from_slice(&self.word(at + HEADER + i as u64).to_le_bytes());
            }
            at += HEADER + (body.len() / 8) as u64;
            let body = &body[..len];
            let word = |i: usize| u64::from_le_bytes(body[i * 8..][..8].try_into().unwrap());
            let name = (header >> 32) as u32;
            each(match header & 0xff {
                EVENT => Record::Event { name, stamp, body },
                SPAN => Record::Span {
                    name,
                    start: (header >> 8 & START_LOST == 0).then(|| word(0)),
                    end: stamp,
                    body: &body[8..],
                },
                _ => Record::Loss(Loss {
                    dropped: [word(0), word(1)],
                    first: word(2),
                    last: word(3),
                }),
            });
            self.tail.store(at, Ordering::Release);
        }
    }

    /// Copy whole records, oldest first, into `out` as their ring words in
    /// little-endian order, free their ring space, and return the bytes
    /// written. A record that does not fit whole stays in the ring.
    pub fn drain_into(&self, out: &mut [u8]) -> usize {
        let head = self.head.load(Ordering::Acquire);
        let mut at = self.tail.load(RELAXED);
        let mut wrote = 0;
        while at != head {
            let len = u64::from((self.word(at) >> 16) as u16);
            let words = HEADER + len.div_ceil(8);
            let Some(into) = out.get_mut(wrote..wrote + words as usize * 8) else {
                break;
            };
            for (i, chunk) in into.chunks_exact_mut(8).enumerate() {
                chunk.copy_from_slice(&self.word(at + i as u64).to_le_bytes());
            }
            wrote += into.len();
            at += words;
            self.tail.store(at, Ordering::Release);
        }
        wrote
    }

    /// The sink's cells as one array of words: [`STATS`] counts, then the
    /// counters, then each histogram's sum, zero count and buckets. `None`
    /// past the end.
    pub fn cell(&self, at: u64) -> Option<u64> {
        let at = usize::try_from(at).ok()?;
        let stats = [
            self.open_lost(),
            self.cell_lost(),
            self.dropped[0].load(RELAXED),
            self.dropped[1].load(RELAXED),
            (self.head.load(RELAXED) - self.tail.load(RELAXED)) * 8,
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
            dropped: [self.dropped[0].load(RELAXED), self.dropped[1].load(RELAXED)],
            first: self.first_drop.load(RELAXED),
            last: self.last_drop.load(RELAXED),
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
        self.open_lost.load(RELAXED)
    }

    /// Updates aimed past the counter or histogram bound.
    pub fn cell_lost(&self) -> u64 {
        self.cell_lost.load(RELAXED)
    }
}

/// Every sink of the process.
pub struct Sinks {
    units: Box<[Sink]>,
    tied: Box<[Sink]>,
    next_tied: AtomicU32,
    unit_lost: AtomicU64,
}

impl Sinks {
    /// Unit sinks by directory slot. A slot's sink outlives its incarnations.
    pub fn units(&self) -> &[Sink] {
        &self.units
    }

    pub fn tied(&self) -> &[Sink] {
        &self.tied
    }

    /// Operations whose execution had no sink.
    pub fn unit_lost(&self) -> u64 {
        self.unit_lost.load(RELAXED)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum AttachError {
    /// The process already has its sinks.
    Attached,
    Memory,
}

static SINKS: OnceLock<Sinks> = OnceLock::new();

thread_local! {
    /// This thread's tied sink: unassigned, an index, or `NO_SINK`.
    static TIED: Cell<u32> = const { Cell::new(UNASSIGNED) };
}
const UNASSIGNED: u32 = u32::MAX;
const NO_SINK: u32 = u32::MAX - 1;

/// Allocate every sink and start recording. The sinks last for the process.
pub fn attach(config: Config) -> Result<&'static Sinks, AttachError> {
    let sinks = |count: u32| {
        let mut sinks = Vec::new();
        sinks.try_reserve_exact(count as usize).ok()?;
        for _ in 0..count {
            sinks.push(Sink::new(config)?);
        }
        Some(sinks.into_boxed_slice())
    };
    let all = (|| {
        Some(Sinks {
            units: sinks(config.units)?,
            tied: sinks(config.tied)?,
            next_tied: AtomicU32::new(0),
            unit_lost: AtomicU64::new(0),
        })
    })()
    .ok_or(AttachError::Memory)?;
    SINKS.set(all).map_err(|_| AttachError::Attached)?;
    Ok(SINKS.get().expect("the sinks were just set"))
}

fn sink() -> Option<&'static Sink> {
    let sinks = SINKS.get()?;
    let key = unit::current_key();
    let sink = if key == unit::UnitKey::NONE {
        let mut at = TIED.get();
        if at == UNASSIGNED {
            let free = |next: u32| ((next as usize) < sinks.tied.len()).then_some(next + 1);
            at = sinks
                .next_tied
                .fetch_update(RELAXED, RELAXED, free)
                .unwrap_or(NO_SINK);
            TIED.set(at);
        }
        sinks.tied.get(at as usize)
    } else {
        sinks.units.get(key.slot() as usize)
    };
    if sink.is_none() {
        sinks.unit_lost.fetch_add(1, RELAXED);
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

/// The reader's sink `at`: the unit sinks by directory slot, then the tied ones.
fn source(at: u64) -> Option<&'static Sink> {
    let sinks = SINKS.get()?;
    let at = usize::try_from(at).ok()?;
    match at.checked_sub(sinks.units.len()) {
        None => sinks.units.get(at),
        Some(at) => sinks.tied.get(at),
    }
}

/// Allocate the process's sinks: 0 done, 1 already attached, 2 refused memory.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_telemetry_attach(
    units: u32,
    tied: u32,
    ring_bytes: u32,
    open_spans: u32,
    counters: u32,
    histograms: u32,
) -> u64 {
    let config = Config {
        units,
        tied,
        ring_bytes,
        open_spans,
        counters,
        histograms,
    };
    match attach(config) {
        Ok(_) => 0,
        Err(AttachError::Attached) => 1,
        Err(AttachError::Memory) => 2,
    }
}

/// Drain sink `at` into `data` ([`Sink::drain_into`]). No sink drains nothing.
///
/// # Safety
/// `data` is writable for `cap` bytes, or `cap` is zero.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_telemetry_drain(at: u64, data: *mut u8, cap: u64) -> u64 {
    let Some(sink) = source(at) else { return 0 };
    if cap == 0 {
        return 0;
    }
    // SAFETY: the caller passes a live buffer of `cap` bytes.
    sink.drain_into(unsafe { std::slice::from_raw_parts_mut(data, cap as usize) }) as u64
}

/// Word `cell` of sink `at` ([`Sink::cell`]), or of the process when `at` is
/// `u64::MAX`: its unit sinks, its tied sinks, the operations that found no
/// sink, and the clock every stamp is read from, now. An absent word reads as
/// zero.
#[unsafe(no_mangle)]
pub extern "C" fn hirsel_core_telemetry_cell(at: u64, cell: u64) -> u64 {
    if at == u64::MAX {
        if cell == 3 {
            return now();
        }
        let Some(sinks) = SINKS.get() else { return 0 };
        return match cell {
            0 => sinks.units.len() as u64,
            1 => sinks.tied.len() as u64,
            2 => sinks.unit_lost(),
            _ => 0,
        };
    }
    source(at).and_then(|sink| sink.cell(cell)).unwrap_or(0)
}

#[cfg(test)]
mod tests;
