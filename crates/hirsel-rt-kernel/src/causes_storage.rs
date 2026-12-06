//! Stable cause slots and prepaid storage for bounded unwrap diagnostics.
use super::*;

pub(super) type DisplayBytes = [u8; hirsel_core_layout::show::DETAIL_BYTES];
type Cells = crate::slot_pool::SlotPool<Cell, DisplayBytes>;
static CELLS: Cells = Cells::new();

/// Exclusive raw-pointer owner of a page-allocated [`Cell`], avoiding `Box`
/// noalias retagging over the inline [`OwnerPair`] address stored in `owner`.
pub struct OwnedCell(NonNull<Cell>);

impl OwnedCell {
    pub(super) fn alloc(cell: Cell) -> Self {
        ReservedStorage::new_uninit().write(cell)
    }

    pub fn as_ptr(&self) -> *mut Cell {
        self.0.as_ptr()
    }

    pub fn into_raw(self) -> *mut Cell {
        let ptr = self.0.as_ptr();
        std::mem::forget(self);
        ptr
    }

    pub unsafe fn from_raw(ptr: *mut Cell) -> Self {
        // SAFETY: caller transfers an exclusively owned `Cell` allocation.
        Self(unsafe { NonNull::new_unchecked(ptr) })
    }
}

impl std::ops::Deref for OwnedCell {
    type Target = Cell;
    fn deref(&self) -> &Cell {
        // SAFETY: `self` exclusively owns this live `Cell`.
        unsafe { self.0.as_ref() }
    }
}

impl std::ops::DerefMut for OwnedCell {
    fn deref_mut(&mut self) -> &mut Cell {
        // SAFETY: `self` exclusively owns this live `Cell`.
        unsafe { self.0.as_mut() }
    }
}

impl Drop for OwnedCell {
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: this last owner settles the cell before returning its slot.
        unsafe {
            self.0.as_ptr().drop_in_place();
            CELLS.release(self.0.cast());
        }
    }
}

/// Reusable uninitialized heap storage for an isolate's reserved [`Cell`].
pub struct ReservedStorage(NonNull<MaybeUninit<Cell>>);

impl ReservedStorage {
    pub fn new_uninit() -> Self {
        Self(CELLS.reserve())
    }

    pub fn write(self, cell: Cell) -> OwnedCell {
        let ptr = self.0.as_ptr().cast::<Cell>();
        std::mem::forget(self);
        // SAFETY: `ptr` is valid, aligned, exclusively owned uninitialized `Cell` storage.
        unsafe { ptr.write(cell) };
        // SAFETY: `ptr` is non-null and now initialized.
        OwnedCell(unsafe { NonNull::new_unchecked(ptr) })
    }
}

impl Drop for ReservedStorage {
    fn drop(&mut self) {
        // SAFETY: this sole reservation never initialized the cell.
        unsafe { CELLS.release(self.0) };
    }
}

const _: () = assert!(std::mem::offset_of!(Cell, cause) == 0);

impl Cell {
    /// The diagnostic stays in the cell across cleanup and task join: an unwrap's
    /// error and a failed `assert`'s operands (PROG-3).
    #[expect(clippy::expect_used, reason = "a cell holds bounded UTF-8")]
    pub fn detail(&self) -> hirsel_core_layout::show::AbortDetail {
        let text = if self.cause.kind() == crate::cause::UNWRAP && self.cause.message.len != 0 {
            let message = &self.cause.message;
            // SAFETY: the live cause pins the initialized UTF-8 prefix it published.
            unsafe { std::slice::from_raw_parts(message.data, message.len as usize) }
        } else if self.cause.is_assert() {
            assert_bytes(self)
        } else {
            &[]
        };
        hirsel_core_layout::show::AbortDetail::from_text(
            std::str::from_utf8(text).expect("rendered detail"),
        )
        .expect("bounded detail")
    }

    /// # Safety
    /// `cell` must be live, exclusively owned and pinned until dropped.
    pub unsafe fn set_detail(cell: *mut Self, detail: hirsel_core_layout::show::AbortDetail) {
        let bytes = detail.as_str().as_bytes();
        // SAFETY: this slot and its prepaid diagnostic have the same lifetime.
        unsafe {
            let write = |payload: *mut u8| {
                ptr::copy_nonoverlapping(bytes.as_ptr(), payload, bytes.len());
                bytes.len()
            };
            if (*cell).cause.kind() == crate::cause::UNWRAP {
                Self::write_unwrap_detail(cell, |payload| write(payload.cast()));
            } else if (*cell).cause.is_assert() {
                Self::write_assert_detail(cell, write);
            }
        }
    }

    /// `cell` is a freshly recorded, exclusively owned, pinned unwrap cause.
    /// `write` initializes the prefix whose length it returns.
    pub(super) unsafe fn write_unwrap_detail(
        cell: *mut Self,
        write: impl FnOnce(*mut DisplayBytes) -> usize,
    ) {
        // SAFETY: the live slot pins its own prepaid diagnostic array.
        unsafe {
            let payload = Cells::payload(NonNull::new_unchecked(cell));
            let len = write(payload);
            (*cell).cause.message.data = if len == 0 {
                ptr::null_mut()
            } else {
                payload.cast()
            };
            (*cell).cause.message.len = len as u64;
        }
    }

    /// `cell` is exclusively owned and pinned and its cause is an `assert`.
    /// `write` initializes at most `ASSERT_DETAIL_BYTES` and returns the length
    /// of that prefix; the payload's first byte holds the length.
    pub(super) unsafe fn write_assert_detail(
        cell: *mut Self,
        write: impl FnOnce(*mut u8) -> usize,
    ) {
        // SAFETY: the live slot pins its own prepaid diagnostic array; the first
        // byte holds the length and the rest the text.
        unsafe {
            let payload = Cells::payload(NonNull::new_unchecked(cell)).cast::<u8>();
            let len = write(payload.add(1));
            *payload = len as u8;
        }
    }
}

fn assert_bytes(cell: &Cell) -> &[u8] {
    // SAFETY: an assert cause's cell wrote the length byte and that prefix when
    // it recorded the cause (`write_assert_detail`).
    unsafe {
        let payload = Cells::payload(NonNull::from(cell)).cast::<u8>();
        std::slice::from_raw_parts(payload.add(1), usize::from(*payload))
    }
}

/// A failed `assert`'s operand detail, read from the cell that holds `cause`.
/// # Safety
/// `cause` is the cause of a live [`Cell`].
#[expect(clippy::expect_used, reason = "a cell holds UTF-8 detail")]
pub unsafe fn assert_detail(cause: &crate::cause::Cause) -> &str {
    if !cause.is_assert() {
        return "";
    }
    // SAFETY: a cell's cause is at its start, and the caller's cause is a cell's.
    let cell = unsafe { &*std::ptr::from_ref(cause).cast::<Cell>() };
    std::str::from_utf8(assert_bytes(cell)).expect("rendered assert detail")
}
