//! FFI-12 to FFI-15: the contained engine, its bound imports and the calling
//! task's instances. Generated code reaches it only through the
//! `hirsel_core_contained_*` symbols here and in `imports`.
#![cfg(any(target_os = "linux", target_os = "macos"))]
#![deny(clippy::disallowed_methods)]

#[cfg(test)]
use measure::Counting;
#[cfg(test)]
hirsel_guard::install!(Counting);

use hirsel_core_contained::{
    load::{ImageEngine, is_host_memory},
    wasmtime::{
        Error, Instance, InstancePre, Linker, Memory, ResourceLimiterAsync, Store, Trap, Val,
    },
};
use hirsel_core_layout::abi_layout as abi;
use hirsel_rt_kernel::{
    Context, causes,
    foreign::{
        self, Run,
        contained::{Call, Operations, TaskInstances},
        handles::{Argument, Operands},
    },
    funding::Payer,
    limit::Capacity,
};
use hirsel_rt_kernel::{steps, tasks};
use std::{
    any::Any,
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

mod driver;
mod exit_text;
mod imports;
mod loans;
#[cfg(test)]
mod measure;
#[cfg(test)]
mod proof;
mod slots;

use imports::{Callback, Crossing, ModuleV3};
use loans::{ArgumentType, LoanLayout, is_loan, loan_bytes, round8};

/// The calling task's live instances, one per contained module, and its
/// import callback.
#[derive(Default)]
struct Instances {
    live: Vec<(usize, Box<Live>)>,
    callback: Callback,
}

impl Instances {
    #[expect(
        clippy::unwrap_used,
        reason = "a task's contained instances are Instances"
    )]
    fn of<'a>(context: &'a mut Context, module: &ModuleV3) -> &'a mut Self {
        context
            .contained
            .get_or_insert_with(|| TaskInstances {
                instances: Box::<Self>::default(),
                operations: module.base.operations,
            })
            .instances
            .downcast_mut::<Self>()
            .unwrap()
    }

    fn take(&mut self, key: usize) -> Option<Box<Live>> {
        let at = self.live.iter().position(|(k, _)| *k == key)?;
        Some(self.live.swap_remove(at).1)
    }
}

pub(crate) struct Live {
    store: Option<Store<State>>,
    instance: Instance,
    memory: Memory,
    /// Its store's crossing words.
    words: imports::Words,
    /// This instance's generation, unique in the process.
    id: u64,
}

/// `foreign.guest_exit(m, c)` ends the call as the trap `exit c` (FFI-12).
#[derive(Debug)]
struct Exit(u32);

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit {}", self.0)
    }
}

impl std::error::Error for Exit {}

/// A store's data: its crossing words and the bytes its instance holds
/// against the program's limits (FFI-13 Bytes). Dropping the store refunds
/// them.
pub(crate) struct State {
    exchange: hirsel_core_contained::continuation::Exchange,
    words: imports::Words,
    charges: Charges,
}

impl State {
    fn new(words: imports::Words) -> Self {
        Self {
            exchange: Default::default(),
            words,
            charges: Charges::default(),
        }
    }
}

impl Default for State {
    fn default() -> Self {
        Self::new(imports::words(&[]))
    }
}

#[derive(Default)]
pub(crate) struct Charges {
    held: Vec<(Payer, u64)>,
    refused: Option<Capacity>,
}

// SAFETY: charges move only with the task that owns their payers.
unsafe impl Send for Charges {}

/// Growth past the declared maximum fails as WebAssembly says, before any
/// admission, so it is no refusal of the limit.
#[async_trait::async_trait]
impl ResourceLimiterAsync for State {
    async fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool, Error> {
        Ok(maximum.is_none_or(|maximum| desired <= maximum)
            && self.exchange.admit((desired - current) as u64).await?)
    }

    /// FFI-13 Bytes / FFI-14 Determinism: once `memory_growing` admitted the
    /// growth, a host refusal of the pages (`mprotect`/`mmap` `ENOMEM` or
    /// `OutOfMemory`) stops the run as `HostMemory`, never returning a
    /// nondeterministic −1 to the guest.
    fn memory_grow_failed(&mut self, error: Error) -> Result<(), Error> {
        if is_host_memory(&error) {
            return Err(error);
        }
        Ok(())
    }

    /// Eight bytes per table element.
    async fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool, Error> {
        Ok(maximum.is_none_or(|maximum| desired <= maximum)
            && self
                .exchange
                .admit(((desired - current) as u64).saturating_mul(8))
                .await?)
    }

    fn table_grow_failed(&mut self, error: Error) -> Result<(), Error> {
        if is_host_memory(&error) {
            return Err(error);
        }
        Ok(())
    }
}

fn unwrap_host<T>(result: Result<T, Error>) -> T {
    result.unwrap_or_else(|error| {
        if is_host_memory(&error) {
            hirsel_rt_kernel::run_stop::stop_static(b"HostMemory");
        }
        std::process::abort()
    })
}

impl Drop for Charges {
    fn drop(&mut self) {
        for (payer, bytes) in self.held.drain(..) {
            payer.refund(bytes);
        }
    }
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

/// The run owns its configured engine, slot caches and prepared modules together.
struct RunEngine {
    engine: ImageEngine,
    prepared: Mutex<HashMap<usize, InstancePre<State>>>,
}

impl RunEngine {
    fn new(root: u64, wasm_stack: usize) -> Self {
        let slots = Arc::new(slots::Creator(Arc::new(slots::Slots::new(root))));
        let engine = unwrap_host(ImageEngine::new(
            slots.clone(),
            slots,
            hirsel_core_ids::foreign_settings::FIBER_BYTES as usize,
            wasm_stack,
        ));
        Self {
            engine,
            prepared: Mutex::default(),
        }
    }
}

/// The module's instance template, linked against its own import rows.
fn prepared(runtime: &RunEngine, module: &'static ModuleV3) -> Result<InstancePre<State>, Error> {
    let mut prepared = runtime
        .prepared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = std::ptr::from_ref(module) as usize;
    if let Some(pre) = prepared.get(&key) {
        return Ok(pre.clone());
    }
    // SAFETY: the linker placed the unmodified artifact at a 64 KiB
    // boundary of the image's read-execute segment (FFI-15).
    let artifact = unsafe { std::slice::from_raw_parts(module.base.artifact, module.base.len) };
    let loaded = unsafe { runtime.engine.load(artifact) }?;
    let mut linker = Linker::new(runtime.engine.engine());
    imports::bind(&mut linker, module.rows())?;
    let pre = linker.instantiate_pre(&loaded)?;
    prepared.insert(key, pre.clone());
    Ok(pre)
}

use hirsel_core_contained::continuation::{self, Stop as End};

enum Stop {
    Trap(Error),
    Capacity(Capacity),
    Recorded,
    Boundary(&'static [u8]),
}

/// The caller pins the task, store, typed descriptor and all operands. The
/// entry dispatches its imports through `crossing`.
macro_rules! metered {
    ($context:expr, $store:expr, $crossing:expr, $initial:expr, $entry:expr) => {{
        let store = &mut $store;
        let crossing: &Crossing = $crossing;
        let mut invoke = imports::invoke(crossing);
        let mut task = driver::Task {
            context: $context,
            site: crossing.site,
            callback: Some(&mut invoke),
        };
        continuation::drive(store, &mut task, $entry).map_err(|end| match end {
            End::Recorded => Stop::Recorded,
            End::Boundary(text) => Stop::Boundary(text),
            End::Engine(error) if is_host_memory(&error) => {
                drop(store.take());
                hirsel_rt_kernel::run_stop::stop_static(b"HostMemory")
            }
            End::Engine(error) if $initial && !error.is::<Trap>() => {
                match store
                    .as_mut()
                    .and_then(|s| s.data_mut().charges.refused.take())
                {
                    Some(capacity) => Stop::Capacity(capacity),
                    None => Stop::Trap(error),
                }
            }
            End::Engine(error) => Stop::Trap(error),
        })
    }};
}

/// FFI-13: instantiation runs `_initialize`, each a metered entry. A refusal
/// or trap makes no instance, and the store's charges are refunded.
///
/// # Safety
/// The current task pins its context and owns this store.
#[expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "the run engine is a RunEngine and an admitted module exports its memory"
)]
unsafe fn instantiate(
    context: *mut Context,
    module: &'static ModuleV3,
    site: u64,
) -> Result<Box<Live>, Stop> {
    // SAFETY: as above; a task's `run` is the process's configuration,
    // live for the run, and its root limit is the program's, where the
    // context's own is the first calling task's grant.
    let run = unsafe { &*(*context).foreign.cast::<Run>() };
    let runtime = run
        .engine
        .get_or_init(|| {
            // SAFETY: the calling task pins its run configuration and launch metadata.
            let root = unsafe {
                (*context)
                    .run
                    .as_ref()
                    .map_or((*context).root_limit, |config| config.root_limit)
            };
            Box::new(RunEngine::new(root, run.wasm_stack))
        })
        .downcast_ref::<RunEngine>()
        .unwrap();
    let rows = module.rows();
    let state = State::new(imports::words(rows));
    let crossing = Crossing {
        rows,
        words: state.words.clone(),
        site,
    };
    let mut store = Store::new(runtime.engine.engine(), state);
    store.limiter_async(|state| state);
    unwrap_host(continuation::configure(&mut store));
    let mut store = Some(store);
    // SAFETY: as above.
    let instance = unsafe {
        metered!(context, store, &crossing, true, async |s| prepared(
            runtime, module
        )?
        .instantiate_async(s)
        .await)?
    };
    let memory = instance
        .get_memory(store.as_mut().unwrap(), "memory")
        .expect("an admitted module exports its memory");
    store.as_mut().unwrap().data_mut().exchange.bind(memory);
    if let Some(initialize) = instance.get_func(store.as_mut().unwrap(), "_initialize") {
        // SAFETY: as above.
        unsafe {
            metered!(context, store, &crossing, false, async |s| initialize
                .call_async(s, &[], &mut [])
                .await)?
        };
    }
    Ok(Box::new(Live {
        store,
        instance,
        memory,
        words: crossing.words,
        id: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
    }))
}

/// FFI-14's closed trap map. Any other ending is a failed runtime invariant:
/// under Wasmtime 48.0.10 (`wasmtime-environ` `trap_encoding.rs`), the other 28
/// `Trap` variants belong to threads, GC, function references, exceptions,
/// stack switching, components or epochs, none admitted by `ADMITTED_FEATURES`
/// or `epoch_interruption(false)`; `ResourceLimiter` refusals return
/// `Ok(false)` (−1 or `Stop::Capacity`); an import's crossing ends the entry
/// only with a recorded cause, a boundary, `Exit` or
/// `Trap::UnreachableCodeReached`; and host `OutOfMemory` / `ENOMEM` errors stop as
/// `HostMemory` in `settle`, `memory_grow_failed` and `unwrap_host` before
/// reaching this map (contained-trap-lead-3092 REPORT.md).
fn trap_text(error: &Error) -> &'static [u8] {
    if let Some(Exit(code)) = error.downcast_ref::<Exit>() {
        return exit_text::exit_text(*code);
    }
    match error.downcast_ref::<Trap>() {
        Some(Trap::UnreachableCodeReached) => b"contained trap: unreachable",
        Some(Trap::MemoryOutOfBounds) => b"contained trap: memory out of bounds",
        Some(Trap::TableOutOfBounds) => b"contained trap: table out of bounds",
        Some(Trap::IndirectCallToNull) => b"contained trap: indirect call to null",
        Some(Trap::BadSignature) => b"contained trap: bad signature",
        Some(Trap::IntegerOverflow) => b"contained trap: integer overflow",
        Some(Trap::IntegerDivisionByZero) => b"contained trap: integer division by zero",
        Some(Trap::BadConversionToInteger) => b"contained trap: bad conversion to integer",
        Some(Trap::StackOverflow) => b"contained trap: stack overflow",
        Some(Trap::OutOfFuel) => b"contained trap: out of fuel",
        // Closed under Wasmtime 48.0.10 + ADMITTED_FEATURES + HostMemory stops above.
        _ => std::process::abort(),
    }
}

/// # Safety
/// The current task owns `context`; `call` runs on its host stack.
unsafe fn host<T>(site: u64, call: impl FnOnce() -> T) -> T {
    #[cfg(not(feature = "prof"))]
    let _ = site;
    // SAFETY: the contained call is synchronous and pins its operands.
    unsafe {
        tasks::on_host_stack(
            true,
            #[cfg(feature = "prof")]
            site,
            call,
        )
    }
}

/// The packed argument types.
///
/// # Safety
/// The descriptor's type row has `count` entries.
unsafe fn types(call: &Call) -> &[ArgumentType] {
    if call.count == 0 {
        &[]
    } else {
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts(call.types.cast(), call.count) }
    }
}

/// Ask the module for its loan area and copy the loans in. The outer
/// error is a trap; the inner one refuses the call with the instance kept.
///
/// # Safety
/// The loans' Hirsel bytes are live and pinned.
#[expect(
    clippy::expect_used,
    clippy::unreachable,
    reason = "an admitted module exports its loan area as [i32] -> [i32]"
)]
unsafe fn lend(
    context: *mut Context,
    live: &mut Live,
    module: &ModuleV3,
    types: &[ArgumentType],
    arguments: *const Argument,
    layout: LoanLayout,
    crossing: &Crossing,
) -> Result<Result<u32, &'static [u8]>, Stop> {
    let Some(last_offset) = layout.last_offset else {
        return Ok(Ok(0));
    };
    // SAFETY: the descriptor names a static export name.
    #[expect(
        clippy::disallowed_methods,
        reason = "the descriptor's export name is compiler-emitted from a Hirsel identifier, UTF-8 by construction"
    )]
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(
            module.base.loan_area,
            module.base.loan_area_len,
        ))
    };
    let loan_area = live
        .instance
        .get_func(live.store.as_mut().expect("idle store"), name)
        .expect("an admitted module exports its loan area");
    let mut area = [Val::I32(0)];
    let total_word = [Val::I32(layout.total as i32)];
    // SAFETY: as above.
    unsafe {
        metered!(context, live.store, crossing, false, async |s| loan_area
            .call_async(s, &total_word, &mut area)
            .await)?
    };
    let Val::I32(area) = area[0] else {
        unreachable!("loan_area is [i32] -> [i32]")
    };
    let area = area as u32;
    let size = live
        .memory
        .data_size(live.store.as_ref().expect("idle store")) as u64;
    let base = u64::from(area);
    if area == 0
        || area % 8 != 0
        || base + layout.total > size
        || base + last_offset > u64::from(u32::MAX)
    {
        return Ok(Err(b"contained loan area out of bounds"));
    }
    let memory = live
        .memory
        .data_mut(live.store.as_mut().expect("idle store"));
    // SAFETY: the loan area has been checked and the Hirsel ranges are pinned.
    unsafe { loans::copy_in(memory, area, types, arguments) };
    Ok(Ok(area))
}

fn canonical_f32(bits: u32) -> u32 {
    if bits & 0x7fff_ffff > 0x7f80_0000 {
        0x7fc0_0000
    } else {
        bits
    }
}

fn canonical_f64(bits: u64) -> u64 {
    if bits & 0x7fff_ffff_ffff_ffff > 0x7ff0_0000_0000_0000 {
        0x7ff8_0000_0000_0000
    } else {
        bits
    }
}

/// Enter the function and return its result bits. Only on a normal return
/// is each exclusive loan copied back.
///
/// # Safety
/// As [`lend`]; handle words hold their resolved pointers.
#[expect(
    clippy::expect_used,
    clippy::unreachable,
    reason = "the compiler emits only admitted argument types and exports"
)]
unsafe fn enter(
    context: *mut Context,
    live: &mut Live,
    call: &Call,
    types: &[ArgumentType],
    arguments: *const Argument,
    area: u32,
    crossing: &Crossing,
) -> Result<u64, Stop> {
    let mut params = Vec::with_capacity(types.len() + 2);
    let mut at = u64::from(area);
    for (i, &[ty, element]) in types.iter().enumerate() {
        // SAFETY: every row has its first word initialized. The slot leaves
        // the second word of a scalar alone.
        let (row, word) = unsafe {
            let row = arguments.add(i).cast::<u64>();
            (row, row.read())
        };
        match ty {
            abi::CONTAINED_ARG_U8 | abi::CONTAINED_ARG_U16 | abi::CONTAINED_ARG_U32 => {
                params.push(Val::I32(word as u32 as i32));
            }
            abi::CONTAINED_ARG_I8 => params.push(Val::I32(i32::from(word as u8 as i8))),
            abi::CONTAINED_ARG_I16 => params.push(Val::I32(i32::from(word as u16 as i16))),
            abi::CONTAINED_ARG_I32 => params.push(Val::I32(word as u32 as i32)),
            abi::CONTAINED_ARG_I64 => params.push(Val::I64(word as i64)),
            abi::CONTAINED_ARG_F32 => params.push(Val::F32(canonical_f32(word as u32))),
            abi::CONTAINED_ARG_F64 => params.push(Val::F64(canonical_f64(word))),
            ty if is_loan(ty) => {
                // SAFETY: a loan's second word is its element count.
                let len = unsafe { row.add(1).read() };
                params.extend([Val::I32(at as i32), Val::I32(len as i32)]);
                at += round8(loan_bytes(element, len));
            }
            abi::CONTAINED_ARG_HANDLE => {
                // SAFETY: operand preflight resolved the handle into its second word.
                params.push(Val::I32(unsafe { row.add(1).read() } as i32));
            }
            _ => unreachable!("contained argument type"),
        }
    }
    // SAFETY: the descriptor names a static export name.
    #[expect(
        clippy::disallowed_methods,
        reason = "the descriptor's export name is compiler-emitted from a Hirsel identifier, UTF-8 by construction"
    )]
    let name = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(call.name, call.name_len))
    };
    let function = live
        .instance
        .get_func(live.store.as_mut().expect("idle store"), name)
        .expect("an admitted module exports each reached function");
    let mut results = [Val::I32(0)];
    let results = &mut results[..usize::from(call.result != abi::CONTAINED_RESULT_UNIT)];
    // SAFETY: as above.
    unsafe {
        metered!(context, live.store, crossing, false, async |s| function
            .call_async(s, &params, results)
            .await)?
    };
    let bits = match results.first() {
        None => 0,
        Some(Val::I32(value)) => u64::from(*value as u32),
        Some(Val::I64(value)) => *value as u64,
        Some(Val::F32(bits)) => u64::from(canonical_f32(*bits)),
        Some(Val::F64(bits)) => canonical_f64(*bits),
        Some(_) => unreachable!("an admitted export's result type"),
    };
    let memory = live.memory.data(live.store.as_ref().expect("idle store"));
    // SAFETY: the checked linear-memory ranges remain valid because Wasm cannot
    // shrink memory. The Hirsel destinations are still pinned and exclusive.
    unsafe { loans::copy_back(memory, area, types, arguments) };
    Ok(bits)
}

/// FFI-13: discard the instance, orphaning its handles, and end the call
/// with its trap, `OutOfTime` or `Capacity`. Dropping the instance refunds
/// its memory charge.
///
/// # Safety
/// The current task owns its prepaid cause cell.
#[expect(clippy::expect_used, reason = "an OutOfTime stop has a current bound")]
unsafe fn stopped(
    context: *mut Context,
    operands: Operands,
    live: Option<Box<Live>>,
    stop: Stop,
    site: u64,
    quiet: bool,
) -> u8 {
    // SAFETY: the pinned run owns the table.
    let table = unsafe { &*operands.table };
    match live {
        Some(live) => table.orphan(live.id, operands.result.is_some()),
        // SAFETY: the call was prepared and never issued.
        None => unsafe { operands.rollback() },
    }
    // SAFETY: as above.
    unsafe {
        match stop {
            Stop::Trap(error) => {
                let text = trap_text(&error);
                if !quiet {
                    foreign::fail(context, site, text);
                }
            }
            Stop::Recorded => {}
            Stop::Boundary(text) if !quiet => foreign::fail(context, site, text),
            Stop::Boundary(_) => {}
            Stop::Capacity(capacity) if !quiet => {
                causes::record_capacity(&mut *context, capacity, site)
            }
            Stop::Capacity(_) => {}
        }
    }
    1
}

/// The contained call. Zero on success, with the result written; one on
/// failure, with the cause recorded unless `quiet`.
///
/// # Safety
/// As `hirsel_core_contained_call_v3`.
unsafe fn call(
    context: *mut Context,
    call: &Call,
    arguments: *mut Argument,
    result: *mut u64,
    site: u64,
    quiet: bool,
) -> u8 {
    // SAFETY: the generated slot pins the run, descriptor and operands.
    unsafe {
        let _guard = match driver::Guard::enter(context, call.release, site) {
            Ok(guard) => guard,
            Err(End::Boundary(text)) if !quiet => {
                foreign::fail(context, site, text);
                return 1;
            }
            Err(_) => return 1,
        };
        let run = &*(*context).foreign.cast::<Run>();
        // SAFETY: a v3 call descriptor names a v3 module (FFI-15).
        let module = &*call.module.cast::<ModuleV3>();
        let key = call.module as usize;
        let types = types(call);
        let mut operands = Operands {
            table: &raw const run.handles,
            arguments,
            parameters: call.parameters,
            count: call.count,
            result: call.new_kind.as_ref(),
            release: call.release,
            instance: 0,
        };
        let status = operands.prepare(context, site);
        if status != 0 {
            return if quiet {
                1
            } else {
                foreign::refuse(context, site, status)
            };
        }
        let refuse = move |text: &'static [u8]| {
            if !quiet {
                foreign::fail(context, site, text);
            }
            1
        };
        let Some(layout) = LoanLayout::new(types, arguments) else {
            operands.rollback();
            return refuse(b"contained loans exceed linear memory");
        };
        if !steps::take_many(context, layout.steps, site) {
            operands.rollback();
            return 1;
        }
        let mut live = match Instances::of(&mut *context, module).take(key) {
            Some(live) => live,
            None => match instantiate(context, module, site) {
                Ok(live) => live,
                Err(stop) => return stopped(context, operands, None, stop, site, quiet),
            },
        };
        operands.instance = live.id;
        let crossing = Crossing {
            rows: module.rows(),
            words: live.words.clone(),
            site,
        };
        let area = match lend(
            context, &mut live, module, types, arguments, layout, &crossing,
        ) {
            Ok(Ok(area)) => area,
            Ok(Err(text)) => {
                operands.rollback();
                Instances::of(&mut *context, module).live.push((key, live));
                return refuse(text);
            }
            Err(stop) => return stopped(context, operands, Some(live), stop, site, quiet),
        };
        operands.issue();
        match enter(context, &mut live, call, types, arguments, area, &crossing) {
            Ok(bits) => {
                Instances::of(&mut *context, module).live.push((key, live));
                let outcome = operands.deliver(bits);
                if outcome.status != 0 {
                    return if quiet {
                        1
                    } else {
                        foreign::refuse(context, site, outcome.status)
                    };
                }
                result.write(outcome.value);
                0
            }
            Err(stop) => stopped(context, operands, Some(live), stop, site, quiet),
        }
    }
}

/// FFI-6's mechanical release of a live contained handle, after its
/// resource's finalizer. Its result and any failure are discarded.
///
/// # Safety
/// The current finalizer exclusively owns its resource and context.
unsafe fn release(context: *mut Context, release: &Call, ordinal: u64) {
    debug_assert_eq!(release.count, 1);
    let mut argument: Argument = [ordinal, 0];
    let mut result = 0;
    // SAFETY: the sole argument and result live through the call.
    unsafe {
        call(
            context,
            release,
            &raw mut argument,
            &raw mut result,
            0,
            true,
        )
    };
}

/// FFI-13: when its task ends, after its finalizers, the task's instances
/// are dropped and their handles consumed with no release.
#[expect(
    clippy::unwrap_used,
    reason = "a task's contained instances are Instances"
)]
unsafe fn end_task(instances: Box<dyn Any>, run: *const std::ffi::c_void) {
    let run = unsafe { &*run.cast::<Run>() };
    let instances = instances.downcast::<Instances>().unwrap();
    for (_, live) in instances.live {
        run.handles.consume(live.id);
    }
}

#[unsafe(no_mangle)]
pub static hirsel_core_contained_ops: Operations = Operations { release, end_task };

/// The Hirsel-side entry to a contained call, FFI-12's protocol over
/// FFI-6's handle table. A contained call's host state is unit: the image
/// passes null for `_state` and every reverse wrapper receives null (FFI-15).
///
/// # Safety
/// Context belongs to the current foreign-enabled run. The checked
/// descriptor, its v3 module and the module's rows are static. The argument
/// words and loans remain live and pinned through the call. The result word
/// is an exclusive destination, written only on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_contained_call_v3(
    context: *mut Context,
    descriptor: *const Call,
    _state: *mut std::ffi::c_void,
    arguments: *mut Argument,
    result: *mut u64,
    site: u64,
) -> u8 {
    // SAFETY: as above.
    unsafe {
        hirsel_rt_kernel::process::deny_describe_capability(context);
        call(context, &*descriptor, arguments, result, site, false)
    }
}

/// A contained kind's `release` thunk, never entered: its handles are
/// released through [`release`].
///
/// # Safety
/// None; it aborts.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hirsel_core_contained_thunk(_: *mut u64) -> u64 {
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hirsel_core_contained::wasmtime::OutOfMemory;
    use std::process::Command;

    /// This test binary again: directly on the host's own architecture, and
    /// through the explicitly selected ARM runner under QEMU.
    #[expect(
        clippy::disallowed_methods,
        reason = "a test runs the program it built, under the selected ARM runner when there is one"
    )]
    fn child() -> Command {
        let executable = std::env::current_exe().unwrap();
        #[cfg(target_arch = "aarch64")]
        {
            let runner = std::env::var_os("HIRSEL_QEMU_AARCH64")
                .expect("ARM runtime tests require an explicit HIRSEL_QEMU_AARCH64");
            let sysroot = std::env::var_os("HIRSEL_AARCH64_SYSROOT")
                .expect("ARM runtime tests require an explicit HIRSEL_AARCH64_SYSROOT");
            let mut command = Command::new(runner);
            command.arg("-L").arg(sysroot).arg(executable);
            command
        }
        #[cfg(not(target_arch = "aarch64"))]
        Command::new(executable)
    }

    #[test]
    fn crossing_allocations_are_constant() {
        // The global allocator also sees other test threads in this process.
        let output = child()
            .args([
                "--ignored",
                "--exact",
                "measure::import_floor",
                "--test-threads=1",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(stdout.contains("verified 900 entries"), "{stdout}");
    }

    #[test]
    fn import_crossing_allocations_are_constant() {
        // The global allocator also sees other test threads in this process.
        let output = child()
            .args([
                "--ignored",
                "--exact",
                "imports::tests::crossing_allocations_child",
                "--test-threads=1",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("crossings allocate nothing"));
    }

    #[test]
    #[ignore = "isolated host-memory grow refusal, invoked by the named parent"]
    fn memory_grow_host_oom_child() {
        let mut state = State::default();
        unwrap_host(state.memory_grow_failed(Error::from(OutOfMemory::new(64 << 10))));
        panic!("memory_grow_failed returned on OutOfMemory");
    }

    #[test]
    fn memory_grow_failed_stops_on_host_memory_only() {
        let mut state = State::default();
        assert!(
            state
                .memory_grow_failed(Error::msg("Memory maximum size exceeded"))
                .is_ok()
        );
        let output = child()
            .args([
                "--ignored",
                "--exact",
                "tests::memory_grow_host_oom_child",
                "--test-threads=1",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(102), "{output:?}");
        assert_eq!(output.stderr, b"run stop: HostMemory\n");
    }
}
