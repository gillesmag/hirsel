//! FFI-15: a contained module's v3 descriptor and its import table. Each row
//! is bound into the module's own linker with its exact scalar signature. A
//! guest call parks the engine fiber with its lanes in the store's words; the
//! task then calls the row's reverse wrapper with a token for the scoped guest
//! memory. `foreign.guest_exit` and `foreign.guest_trap` record their stop for
//! the running import, and the crossing turns it into the guest's trap.
use super::{Exit, Instances, State, canonical_f32, canonical_f64};
use hirsel_core_contained::continuation::{self, GuestMemory, Stop as End};
use hirsel_core_contained::wasmtime::{Caller, Error, FuncType, Linker, Trap, ValRaw, ValType};
use hirsel_core_layout::abi_layout::{self as abi, contained_v3 as v3, contained_v3::Lane};
use hirsel_rt_kernel::{
    Context,
    foreign::{self, contained::Module},
};
use std::{
    ffi::c_void,
    mem::MaybeUninit,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

/// One contained module (FFI-15): the kernel's module record, then its
/// import table, in binary order. The table address is null when it is empty.
#[repr(C)]
pub(crate) struct ModuleV3 {
    pub base: Module,
    imports: *const Row,
    import_count: usize,
}

/// The reverse wrapper `(ctx, state, memory_token, words, out, site) -> u8`.
/// It reads one `u64` per lane from `words` and writes `out` only on
/// `INVOKE_OK`. The token is a `*mut GuestMemory` for the wrapper call alone.
pub(crate) type Wrapper =
    unsafe extern "C" fn(*mut Context, *mut c_void, *mut c_void, *mut u64, *mut u64, u64) -> u8;

/// One import row.
#[repr(C)]
pub(crate) struct Row {
    namespace: *const u8,
    namespace_len: usize,
    field: *const u8,
    field_len: usize,
    lanes: *const u8,
    param_count: usize,
    result: u8,
    reserved: [u8; 7],
    invoke: Wrapper,
}

const _: () = {
    use std::mem::offset_of;
    assert!(size_of::<ModuleV3>() == v3::MODULE_BYTES);
    assert!(abi::CONTAINED_MODULE_ARTIFACT == v3::MODULE_ARTIFACT);
    assert!(abi::CONTAINED_MODULE_LEN == v3::MODULE_LEN);
    assert!(abi::CONTAINED_MODULE_LOAN_AREA == v3::MODULE_LOAN_AREA);
    assert!(abi::CONTAINED_MODULE_LOAN_AREA_LEN == v3::MODULE_LOAN_AREA_LEN);
    assert!(abi::CONTAINED_MODULE_OPERATIONS == v3::MODULE_OPERATIONS);
    assert!(offset_of!(ModuleV3, base) == 0);
    assert!(offset_of!(ModuleV3, imports) == v3::MODULE_IMPORTS as usize);
    assert!(offset_of!(ModuleV3, import_count) == v3::MODULE_IMPORT_COUNT);
    assert!(abi::CONTAINED_CALL_BYTES == v3::CALL_BYTES);
    assert!(abi::CONTAINED_CALL_MODULE == v3::CALL_MODULE);
    assert!(abi::CONTAINED_CALL_NAME == v3::CALL_NAME);
    assert!(abi::CONTAINED_CALL_NAME_LEN == v3::CALL_NAME_LEN);
    assert!(abi::CONTAINED_CALL_PARAMETERS == v3::CALL_PARAMETERS);
    assert!(abi::CONTAINED_CALL_TYPES == v3::CALL_TYPES);
    assert!(abi::CONTAINED_CALL_COUNT == v3::CALL_COUNT);
    assert!(abi::CONTAINED_CALL_NEW == v3::CALL_NEW);
    assert!(abi::CONTAINED_CALL_RESULT == v3::CALL_RESULT);
    assert!(abi::CONTAINED_CALL_RELEASE == v3::CALL_RELEASE);
    assert!(size_of::<Row>() == v3::IMPORT_ROW_BYTES);
    assert!(offset_of!(Row, namespace) == v3::IMPORT_MOD_PTR as usize);
    assert!(offset_of!(Row, namespace_len) == v3::IMPORT_MOD_LEN);
    assert!(offset_of!(Row, field) == v3::IMPORT_FIELD_PTR as usize);
    assert!(offset_of!(Row, field_len) == v3::IMPORT_FIELD_LEN);
    assert!(offset_of!(Row, lanes) == v3::IMPORT_LANES_PTR as usize);
    assert!(offset_of!(Row, param_count) == v3::IMPORT_PARAM_COUNT);
    assert!(offset_of!(Row, result) == v3::IMPORT_RESULT_TAG);
    assert!(offset_of!(Row, reserved) == v3::IMPORT_RESERVED);
    assert!(offset_of!(Row, invoke) == v3::IMPORT_FN_PTR as usize);
};

/// # Safety
/// `len` bytes at `data` are static whenever `len` is nonzero.
unsafe fn bytes(data: *const u8, len: usize) -> &'static [u8] {
    if len == 0 {
        &[]
    } else {
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts(data, len) }
    }
}

impl ModuleV3 {
    /// The module's import rows.
    pub fn rows(&self) -> &'static [Row] {
        if self.import_count == 0 {
            &[]
        } else {
            // SAFETY: the linker placed `import_count` static rows here.
            unsafe { std::slice::from_raw_parts(self.imports, self.import_count) }
        }
    }
}

impl Row {
    fn text(data: *const u8, len: usize) -> Result<&'static str, Error> {
        // SAFETY: the row's names are static.
        std::str::from_utf8(unsafe { bytes(data, len) })
            .map_err(|_| Error::msg("contained import name"))
    }

    fn lanes(&self) -> Result<(Vec<Lane>, Option<Lane>), Error> {
        let lane = |tag| Lane::from_tag(tag).ok_or_else(|| Error::msg("contained import lane"));
        // SAFETY: the row's lane tags are static.
        let params = unsafe { bytes(self.lanes, self.param_count) };
        let params = params
            .iter()
            .map(|&tag| lane(tag))
            .collect::<Result<_, _>>()?;
        let result = match self.result {
            v3::RESULT_UNIT => None,
            tag => Some(lane(tag)?),
        };
        Ok((params, result))
    }
}

/// The words of the crossing in flight: each lane in order, then the result
/// in the last word. The store and its entry's crossing share them, and the
/// engine rendezvous orders every access.
pub(crate) type Words = Arc<[AtomicU64]>;

/// Enough words for the widest row, allocated once per instance.
pub(crate) fn words(rows: &[Row]) -> Words {
    let lanes = rows.iter().map(|row| row.param_count).max().unwrap_or(0);
    (0..=lanes).map(|_| AtomicU64::new(0)).collect()
}

fn core(lane: Lane) -> ValType {
    match lane {
        Lane::I32 | Lane::U32 => ValType::I32,
        Lane::I64 | Lane::U64 => ValType::I64,
        Lane::F32 => ValType::F32,
        Lane::F64 => ValType::F64,
    }
}

/// Define each row in the module's linker with its exact core signature.
pub(crate) fn bind(linker: &mut Linker<State>, rows: &'static [Row]) -> Result<(), Error> {
    for (slot, row) in rows.iter().enumerate() {
        let (params, result) = row.lanes()?;
        let ty = FuncType::new(
            linker.engine(),
            params.iter().map(|&lane| core(lane)),
            result.map(core),
        );
        let namespace = Row::text(row.namespace, row.namespace_len)?;
        let field = Row::text(row.field, row.field_len)?;
        // SAFETY: `cross` reads exactly the row's lanes and writes its result,
        // which match `ty`.
        unsafe {
            linker.func_new_unchecked(namespace, field, ty, move |caller, raw| {
                cross(caller, slot, &params, result, raw)
            })
        }?;
    }
    Ok(())
}

/// The guest side of one crossing, on the engine fiber: put the lanes in the
/// store's words, park until the task replies and return its result word.
fn cross(
    caller: Caller<'_, State>,
    slot: usize,
    params: &[Lane],
    result: Option<Lane>,
    raw: &mut [MaybeUninit<ValRaw>],
) -> Result<(), Error> {
    // The store owns the words for as long as this fiber can run, and only
    // raw addresses stay live across the park.
    let words: *const [AtomicU64] = Arc::as_ptr(&caller.data().words);
    {
        // SAFETY: as above; the guest's arguments are initialized.
        let words = unsafe { &*words };
        for ((lane, value), word) in params.iter().zip(raw.iter()).zip(words) {
            let value = unsafe { value.assume_init_ref() };
            word.store(
                match lane {
                    Lane::I32 | Lane::U32 => u64::from(value.get_u32()),
                    Lane::I64 | Lane::U64 => value.get_u64(),
                    Lane::F32 => u64::from(canonical_f32(value.get_f32())),
                    Lane::F64 => canonical_f64(value.get_f64()),
                },
                Ordering::Relaxed,
            );
        }
    }
    // SAFETY: this frame keeps only scalars and raw addresses live on the fiber.
    unsafe { continuation::import(caller, slot, 0) }?;
    if let Some(lane) = result {
        // SAFETY: as above.
        let words = unsafe { &*words };
        let bits = words
            .last()
            .ok_or_else(|| Error::msg("contained import words"))?
            .load(Ordering::Relaxed);
        let value = match lane {
            Lane::I32 | Lane::U32 => ValRaw::i32(bits as u32 as i32),
            Lane::I64 | Lane::U64 => ValRaw::i64(bits as i64),
            Lane::F32 => ValRaw::f32(canonical_f32(bits as u32)),
            Lane::F64 => ValRaw::f64(canonical_f64(bits)),
        };
        raw.first_mut()
            .ok_or_else(|| Error::msg("contained import result"))?
            .write(value);
    }
    Ok(())
}

/// A guest stop that a running import's target recorded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum GuestStop {
    Exit(u32),
    Trap,
}

/// The task's import callback: idle, running a reverse wrapper, or stopped by
/// the target's first guest stop.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Callback {
    #[default]
    Idle,
    Running,
    Stopped(GuestStop),
}

/// The task's callback state, once it has entered contained code.
///
/// # Safety
/// The current task owns `context`; the borrow ends before any task operation.
pub(crate) unsafe fn callback<'a>(context: *mut Context) -> Option<&'a mut Callback> {
    // SAFETY: as above.
    unsafe {
        (*context)
            .contained
            .as_mut()?
            .instances
            .downcast_mut::<Instances>()
            .map(|instances| &mut instances.callback)
    }
}

/// The task side of one entry's crossings: the module's rows and the store's
/// words, and the contained call's site.
pub(crate) struct Crossing {
    pub rows: &'static [Row],
    pub words: Words,
    pub site: u64,
}

impl Crossing {
    /// Call row `slot`'s reverse wrapper. A completed call leaves its result
    /// in the last word. A failed one leaves the words alone; it ends the
    /// entry with the target's recorded cause, else with its guest stop.
    ///
    /// # Safety
    /// The current task owns `context` and the engine is parked on `slot`.
    pub unsafe fn run(
        &self,
        context: *mut Context,
        slot: usize,
        mut memory: GuestMemory<'_>,
    ) -> Result<u32, End> {
        let Some(row) = self.rows.get(slot) else {
            return Err(End::Boundary(b"contained trap: host import"));
        };
        // SAFETY: as above; no borrow of the callback state spans the wrapper.
        unsafe {
            let Some(state) = callback(context) else {
                return Err(End::Boundary(b"contained trap: host import"));
            };
            *state = Callback::Running;
            let words = self.words.as_ptr().cast_mut().cast::<u64>();
            let status = (row.invoke)(
                context,
                std::ptr::null_mut(),
                (&raw mut memory).cast(),
                words,
                words.add(self.words.len() - 1),
                self.site,
            );
            let state = callback(context).map_or(Callback::Idle, std::mem::take);
            match state {
                Callback::Running if status == v3::INVOKE_OK => Ok(0),
                _ if !(*context).causes.is_empty() => Err(End::Recorded),
                Callback::Stopped(GuestStop::Exit(code)) => {
                    Err(End::Engine(Error::new(Exit(code))))
                }
                Callback::Stopped(GuestStop::Trap) => {
                    Err(End::Engine(Trap::UnreachableCodeReached.into()))
                }
                _ => Err(End::Boundary(b"contained trap: host import failed")),
            }
        }
    }
}

/// The entry's dispatch callback over `crossing`.
pub(crate) fn invoke(
    crossing: &Crossing,
) -> impl FnMut(*mut Context, usize, u32, GuestMemory<'_>) -> Result<u32, End> + '_ {
    // SAFETY: the driver dispatches on the task with the engine parked.
    move |context, slot, _, memory| unsafe { crossing.run(context, slot, memory) }
}

/// Record `stop` for the running import unless a cause or an earlier stop
/// came first, and fail so the target unwinds. Outside an import it fails
/// as a boundary.
///
/// # Safety
/// The current task owns `context` and its prepaid cause cell.
unsafe fn guest_stop(context: *mut Context, stop: GuestStop) -> u8 {
    // SAFETY: as above.
    unsafe {
        let first = (*context).causes.is_empty();
        match callback(context) {
            Some(state) if *state == Callback::Running => {
                if first {
                    *state = Callback::Stopped(stop);
                }
            }
            Some(Callback::Stopped(_)) => {}
            _ if first => {
                foreign::fail(context, 0, b"contained trap: guest stop outside an import")
            }
            _ => {}
        }
    }
    1
}

/// `foreign.guest_exit(m, code)`: always nonzero.
///
/// # Safety
/// Context is the running task's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_contained_guest_exit(context: *mut Context, code: u32) -> u8 {
    // SAFETY: as above.
    unsafe { guest_stop(context, GuestStop::Exit(code)) }
}

/// `foreign.guest_trap(m)`: always nonzero.
///
/// # Safety
/// Context is the running task's.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_contained_guest_trap(context: *mut Context) -> u8 {
    // SAFETY: as above.
    unsafe { guest_stop(context, GuestStop::Trap) }
}

#[cfg(test)]
#[path = "imports_tests.rs"]
mod tests;
