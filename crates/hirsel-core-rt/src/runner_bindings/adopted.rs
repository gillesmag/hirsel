//! Tables a Program adopts for the Places it starts itself (PACK-17). The task
//! that started the Place holds the table; this directory keeps only its rows'
//! adapter and capture addresses, keyed by the handle it returned.
use super::{Context, Execution, RunnerOperands, c_void, no_entry};
use hirsel_core_ids::binding::RegistrationKind;
use std::num::NonZeroUsize;
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

/// A dispatch cell. Writers serialize on their directory's mutex; a reader
/// compares the handle before it loads the record, so it never dereferences a
/// record that belongs to another handle.
pub(super) struct Slot<T> {
    id: AtomicU64,
    record: AtomicPtr<T>,
}

impl<T> Slot<T> {
    pub(super) const fn empty() -> Self {
        Self {
            id: AtomicU64::new(0),
            record: AtomicPtr::new(null_mut()),
        }
    }

    pub(super) fn is_free(&self) -> bool {
        self.id.load(Ordering::Acquire) == 0
    }

    /// Keep a record that no handle names yet.
    fn hold(&self, record: *const T) {
        self.record.store(record.cast_mut(), Ordering::Release);
    }

    pub(super) fn fill(&self, id: u64, record: *const T) {
        self.hold(record);
        self.id.store(id, Ordering::Release);
    }

    fn vacate(&self) -> *mut T {
        self.id.store(0, Ordering::Release);
        self.record.swap(null_mut(), Ordering::AcqRel)
    }

    /// Stop serving `id` and return its record, or null when the cell serves another.
    pub(super) fn clear(&self, id: u64) -> *mut T {
        if id == 0 || self.id.load(Ordering::Acquire) != id {
            return null_mut();
        }
        self.vacate()
    }

    /// The record `id` serves. The handle's owner keeps it alive through every
    /// call that names it, so the returned pointer is valid for this call.
    #[inline]
    pub(super) fn find(&self, id: u64) -> Option<*const T> {
        if self.id.load(Ordering::Acquire) != id {
            return None;
        }
        let record = self.record.load(Ordering::Acquire);
        (!record.is_null()).then_some(record.cast_const())
    }
}

/// Entry points of one registration row. Each write member has the checked
/// capture type of the registration's local member.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Adapters {
    Compute(usize),
    Granted(usize),
    Query(usize),
    FencedAttempt(usize),
    Transact {
        local: usize,
        serve: usize,
        resume: usize,
        trigger: usize,
        attempt: usize,
    },
}

/// One row's adapters with the capture its table owns.
#[derive(Clone, Copy)]
pub struct RowCall<'a> {
    pub adapters: &'a Adapters,
    pub capture: usize,
    /// A query lends its registered Slots for this checkout.
    pub declarations: Option<NonZeroUsize>,
}

impl RowCall<'_> {
    /// Enter the adapter this operation selects, or `None` when the row has no
    /// such member or a Query names declarations that are not this row's.
    ///
    /// # Safety
    /// The caller uses the checked Runner ABI for its closed G and H. All operand
    /// places satisfy their declared modes and lifetimes, and `out` is
    /// uninitialized space for the kind's exact result. The row's owner pins the
    /// adapters and the capture through the call.
    pub unsafe fn invoke(
        self,
        ctx: *mut Context,
        out: *mut c_void,
        operands: RunnerOperands,
    ) -> Option<u8> {
        type Compute =
            unsafe extern "C" fn(*mut Context, *mut c_void, *const c_void, *const c_void) -> u8;
        type Granted =
            unsafe extern "C" fn(*mut Context, *mut c_void, *const c_void, *mut c_void) -> u8;
        type Write = unsafe extern "C" fn(
            *mut Context,
            *mut c_void,
            *const c_void,
            *mut c_void,
            *const c_void,
            *const c_void,
        ) -> u8;
        type Query = unsafe extern "C" fn(
            *mut Context,
            *mut c_void,
            *const c_void,
            *const c_void,
            *const c_void,
        ) -> u8;
        let capture = self.capture as *const c_void;
        use RunnerOperands as O;
        // SAFETY: the row's kind selects the closed adapter and the caller
        // supplies that adapter's checked operands.
        Some(unsafe {
            match (self.adapters, operands) {
                (Adapters::Compute(address), O::Compute { arguments }) => {
                    std::mem::transmute::<usize, Compute>(*address)(ctx, out, capture, arguments)
                }
                (Adapters::Granted(address), O::Granted { job }) => {
                    std::mem::transmute::<usize, Granted>(*address)(ctx, out, capture, job)
                }
                (Adapters::Transact { local: address, .. }, O::TransactLocal(write))
                | (Adapters::Transact { serve: address, .. }, O::TransactServe(write))
                | (
                    Adapters::Transact {
                        resume: address, ..
                    },
                    O::TransactResume(write),
                )
                | (
                    Adapters::Transact {
                        trigger: address, ..
                    },
                    O::TransactTrigger(write),
                )
                | (
                    Adapters::Transact {
                        attempt: address, ..
                    },
                    O::TransactAttempt(write),
                )
                | (Adapters::FencedAttempt(address), O::FencedAttempt(write)) => {
                    std::mem::transmute::<usize, Write>(*address)(
                        ctx,
                        out,
                        capture,
                        write.draft,
                        write.indexes,
                        write.call,
                    )
                }
                (Adapters::Query(address), O::Query { declarations, call })
                    if self.declarations.map(|at| at.get() as *const c_void)
                        == Some(declarations) =>
                {
                    std::mem::transmute::<usize, Query>(*address)(
                        ctx,
                        out,
                        capture,
                        declarations,
                        call,
                    )
                }
                _ => return None,
            }
        })
    }
}

/// One adopted row, in the order the Place registered it.
pub(super) struct Row {
    adapters: Adapters,
    capture: usize,
    declarations: Option<NonZeroUsize>,
}

#[derive(Default)]
pub(super) struct Table(pub(super) Vec<Row>);

impl Table {
    pub(super) unsafe fn invoke(
        &self,
        context: *mut Context,
        out: *mut c_void,
        slot: u64,
        operands: RunnerOperands,
    ) -> u8 {
        let row = usize::try_from(slot).ok().and_then(|at| self.0.get(at));
        let status = row.and_then(|row| {
            let call = RowCall {
                adapters: &row.adapters,
                capture: row.capture,
                declarations: row.declarations,
            };
            // SAFETY: the caller's, with the table's owner pinning the row.
            unsafe { call.invoke(context, out, operands) }
        });
        match status {
            Some(status) => status,
            None => unsafe { no_entry(context) },
        }
    }
}

/// A handle with this bit names an adopted table; a generation lease never has it.
pub(super) const ADOPTED: u64 = 1 << 63;
const INDEX_BITS: u32 = 24;
const INDEX_MASK: u64 = (1 << INDEX_BITS) - 1;
const SERIAL_LIMIT: u64 = 1 << (63 - INDEX_BITS);
/// Segment `k` holds `FIRST << k` cells; together they cover every index.
const FIRST: u64 = 8;
const SEGMENTS: usize = 22;

#[derive(Default)]
struct Writer {
    free: Vec<u32>,
    len: u64,
    serial: u64,
}

/// The adopted tables of one Execution. Segments are allocated once and stay
/// in place, so dispatch reads a cell without the writer's mutex.
pub(crate) struct Directory {
    writer: Mutex<Writer>,
    segments: [AtomicPtr<Slot<Table>>; SEGMENTS],
}

impl Default for Directory {
    fn default() -> Self {
        Self {
            writer: Mutex::default(),
            segments: [const { AtomicPtr::new(null_mut()) }; SEGMENTS],
        }
    }
}

fn place(index: u64) -> (usize, usize) {
    let segment = (index / FIRST + 1).ilog2();
    let before = FIRST * ((1u64 << segment) - 1);
    (segment as usize, (index - before) as usize)
}

impl Directory {
    #[inline]
    fn cell(&self, handle: u64) -> Option<&Slot<Table>> {
        let (segment, offset) = place(handle & INDEX_MASK);
        let cells = self.segments[segment].load(Ordering::Acquire);
        // SAFETY: a published segment holds `FIRST << segment` cells until drop.
        (!cells.is_null()).then(|| unsafe { &*cells.add(offset) })
    }

    #[inline]
    pub(super) fn find(&self, handle: u64) -> Option<*const Table> {
        self.cell(handle)?.find(handle)
    }

    /// Adopt the rows `read` produces. The directory owns the unfinished table
    /// from the start: `read` enters the Place's code, and a contained stop there
    /// abandons this frame without unwinding it.
    pub(super) fn adopt(
        &self,
        read: impl FnOnce(&mut Vec<Row>) -> Result<(), u8>,
    ) -> Result<u64, Option<u8>> {
        let (cell, index) = self.reserve().ok_or(None)?;
        let table = cell.record.load(Ordering::Acquire);
        // SAFETY: no handle names the reserved cell, so nothing else reads its table.
        if let Err(status) = read(unsafe { &mut (*table).0 }) {
            self.vacate(cell, index);
            return Err(Some(status));
        }
        let mut writer = self.writer.lock().unwrap();
        writer.serial += 1;
        let handle = ADOPTED | writer.serial << INDEX_BITS | index;
        cell.id.store(handle, Ordering::Release);
        Ok(handle)
    }

    fn reserve(&self) -> Option<(&Slot<Table>, u64)> {
        let mut writer = self.writer.lock().unwrap();
        if writer.serial + 1 >= SERIAL_LIMIT {
            return None;
        }
        let index = match writer.free.pop() {
            Some(index) => u64::from(index),
            None => {
                let index = writer.len;
                if index > INDEX_MASK {
                    return None;
                }
                let (segment, _) = place(index);
                if self.segments[segment].load(Ordering::Acquire).is_null() {
                    let cells: Box<[Slot<Table>]> =
                        (0..FIRST << segment).map(|_| Slot::empty()).collect();
                    self.segments[segment].store(
                        Box::into_raw(cells).cast::<Slot<Table>>(),
                        Ordering::Release,
                    );
                }
                writer.len = index + 1;
                index
            }
        };
        let cell = self.cell(index)?;
        cell.hold(Box::into_raw(Box::default()));
        Some((cell, index))
    }

    fn vacate(&self, cell: &Slot<Table>, index: u64) {
        let mut writer = self.writer.lock().unwrap();
        let table = cell.vacate();
        if !table.is_null() {
            // SAFETY: `reserve` leaked this box into the cell just vacated.
            drop(unsafe { Box::from_raw(table) });
            writer.free.push(index as u32);
        }
    }

    /// Forget a table. Its owner has joined every task that could name it.
    pub(super) fn release(&self, handle: u64) {
        if let Some(cell) = self.cell(handle).filter(|cell| cell.find(handle).is_some()) {
            self.vacate(cell, handle & INDEX_MASK);
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        for (segment, cells) in self.segments.iter_mut().enumerate() {
            let cells = *cells.get_mut();
            if cells.is_null() {
                continue;
            }
            let len = (FIRST << segment) as usize;
            // SAFETY: `adopt` leaked a boxed slice of this length.
            let cells = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(cells, len)) };
            for cell in &cells {
                let table = cell.record.load(Ordering::Acquire);
                if !table.is_null() {
                    // SAFETY: a table still adopted when its Execution ends is owned here.
                    drop(unsafe { Box::from_raw(table) });
                }
            }
        }
    }
}

/// The code a PROG-9 descriptor names: its first word is the distance to it.
pub(super) unsafe fn described(descriptor: u64) -> usize {
    let distance = unsafe { (descriptor as *const u64).read_unaligned() };
    descriptor.wrapping_add(distance) as usize
}

/// Read a registered table's rows through its own `fact` adapter.
pub(super) unsafe fn read(
    context: *mut Context,
    table: *const u8,
    fact: u64,
    rows: &mut Vec<Row>,
) -> Result<(), u8> {
    type Fact = unsafe extern "C" fn(*mut Context, *mut u64, *const u8, u64, u64) -> u8;
    // SAFETY: the linked Runner passes its table and that table's fact descriptor.
    let fact: Fact = unsafe { std::mem::transmute(described(fact)) };
    let word = |row: u64, field: u64| {
        let mut out = 0;
        match unsafe { fact(context, &mut out, table, row, field) } {
            0 => Ok(out),
            status => Err(status),
        }
    };
    if word(0, 0)? != 0 {
        return Err(unsafe { no_entry(context) });
    }
    let code = |row, field| Ok::<_, u8>(unsafe { described(word(row, field)?) });
    for row in 0..word(0, 1)? {
        let kind = word(row, 2)?;
        let adapters = match RegistrationKind::ALL.iter().find(|k| **k as u64 == kind) {
            Some(RegistrationKind::Compute) => Adapters::Compute(code(row, 3)?),
            Some(RegistrationKind::Granted) => Adapters::Granted(code(row, 3)?),
            Some(RegistrationKind::Query) => Adapters::Query(code(row, 3)?),
            Some(RegistrationKind::FencedAttempt) => Adapters::FencedAttempt(code(row, 3)?),
            Some(RegistrationKind::Transact) => Adapters::Transact {
                local: code(row, 3)?,
                serve: code(row, 10)?,
                resume: code(row, 11)?,
                trigger: code(row, 12)?,
                attempt: code(row, 13)?,
            },
            None => return Err(unsafe { no_entry(context) }),
        };
        rows.push(Row {
            adapters,
            capture: word(row, 4)? as usize,
            declarations: NonZeroUsize::new(word(row, 8)? as usize),
        });
    }
    Ok(())
}

/// # Safety
/// The linked Runner supplies a registered table it holds until it releases the
/// handle, that table's `fact` descriptor, and a place for the handle.
pub(super) unsafe fn adopt(
    execution: &Execution,
    context: *mut Context,
    out: *mut u64,
    table: *const u8,
    fact: u64,
) -> u8 {
    let adopted = super::runner(execution)
        .adopted()
        .adopt(|rows| unsafe { read(context, table, fact, rows) });
    match adopted {
        Ok(handle) => {
            unsafe { out.write(handle) };
            0
        }
        Err(Some(status)) => status,
        Err(None) => unsafe { no_entry(context) },
    }
}

#[cfg(test)]
mod laws {
    use super::*;

    fn adopt(directory: &Directory, address: usize) -> u64 {
        let row = Row {
            adapters: Adapters::Compute(address),
            capture: 0,
            declarations: None,
        };
        directory.adopt(|rows| Ok(rows.push(row))).unwrap()
    }

    fn serves(directory: &Directory, handle: u64) -> Option<usize> {
        let table = directory.find(handle)?;
        // SAFETY: the test holds the handle.
        match unsafe { &(&(*table).0)[0].adapters } {
            Adapters::Compute(address) => Some(*address),
            _ => None,
        }
    }

    /// A Program runs many Places on one Execution. A handle reaches only its own
    /// table, a released or never-issued handle reaches none even after its cell
    /// is reused, and tables still adopted at the end are the directory's to free.
    #[test]
    fn adopted_handle_reaches_only_its_own_table() {
        let directory = Directory::default();
        let handles: Vec<u64> = (0..40).map(|i| adopt(&directory, 100 + i)).collect();
        for (i, &handle) in handles.iter().enumerate() {
            assert_ne!(handle & ADOPTED, 0);
            assert_eq!(serves(&directory, handle), Some(100 + i));
        }
        directory.release(handles[9]);
        assert_eq!(serves(&directory, handles[9]), None);
        let reused = adopt(&directory, 7);
        assert_eq!(reused & INDEX_MASK, handles[9] & INDEX_MASK);
        assert_eq!(serves(&directory, handles[9]), None, "stale handle served");
        assert_eq!(serves(&directory, reused), Some(7));
        directory.release(handles[9]);
        assert_eq!(serves(&directory, reused), Some(7), "stale release took it");
        assert_eq!(serves(&directory, ADOPTED | INDEX_MASK), None);
        assert_eq!(serves(&directory, handles[8]), Some(108));
        assert!(directory.adopt(|_| Err(3)).is_err());
        assert_eq!(
            adopt(&directory, 9) & INDEX_MASK,
            40,
            "a refused read kept its cell"
        );
    }
}
