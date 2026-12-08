//! Loaded code address bands, guest references and pin operations.
use std::ptr;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU64, AtomicUsize, Ordering};
/// Type-erased owning pin on a loaded image generation (`hirsel_code::CodePin`).
/// Stored on suspended [`crate::tasks::Task`] continuations and spawned Units so
/// code generations remain live across suspension, worker migration, and Unit end.
pub struct CodePin {
    data: *const (),
    drop_fn: Option<unsafe fn(*const ())>,
}

// SAFETY: `hirsel_code::CodePin` wraps `Option<Arc<Image>>`, which is `Send + Sync`.
unsafe impl Send for CodePin {}
// SAFETY: as above.
unsafe impl Sync for CodePin {}

impl CodePin {
    /// Create a pin from a raw pointer and its destructor callback.
    ///
    /// # Safety
    /// `drop_fn` must be safe to call at most once on `data` from any thread.
    pub const unsafe fn from_raw(data: *const (), drop_fn: unsafe fn(*const ())) -> Self {
        Self {
            data,
            drop_fn: Some(drop_fn),
        }
    }

    pub const fn empty() -> Self {
        Self {
            data: ptr::null(),
            drop_fn: None,
        }
    }
}

impl Drop for CodePin {
    fn drop(&mut self) {
        if let Some(drop_fn) = self.drop_fn.take() {
            // SAFETY: constructor guarantees `drop_fn(data)` is valid once.
            unsafe { drop_fn(self.data) };
        }
    }
}

/// Host loader operations registered by `hirsel-pack`.
pub struct CodeOps {
    /// Accept a module read from an issuing Compiler designation in this pool.
    pub admit_module: fn(u64, &[u8]) -> bool,
    pub load_by_key: unsafe fn(
        loader: u64,
        key: *const [u8; 32],
        entry_id: *const [u8; 32],
        sig: *const [u8; 32],
        waits: u8,
        out_code: *mut *mut u8,
        out_word: *mut u64,
        out_bytes: *mut u8,
    ) -> u8,
    pub code_share: unsafe fn(code: *mut u8) -> *mut u8,
    pub code_drop: unsafe fn(code: *mut u8),
    pub slot_new: unsafe fn(loader: u64) -> *mut u8,
    pub slot_drop: unsafe fn(slot: *mut u8),
    pub slot_activate:
        unsafe fn(slot: *mut u8, expected: u64, code: *mut u8, out_version: *mut u64) -> u8,
    pub dispatch_begin: unsafe fn(slot: *mut u8, task: usize, out_token: *mut u64) -> *mut u8,
    pub dispatch_end: unsafe fn(token: u64) -> bool,
    pub promote_borrows: unsafe fn(task: usize, out: &mut Vec<(u64, CodePin)>),
    pub worker_park: unsafe fn(),
}

// SAFETY: function pointers in `CodeOps` are immutable and thread-safe.
unsafe impl Sync for CodeOps {}

static CODE_OPS: AtomicPtr<CodeOps> = AtomicPtr::new(ptr::null_mut());

/// Register the pack host's [`CodeOps`] table once per process.
pub fn register_ops(ops: &'static CodeOps) {
    let _ = CODE_OPS.compare_exchange(
        ptr::null_mut(),
        ptr::from_ref(ops).cast_mut(),
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

#[inline(always)]
pub fn ops() -> Option<&'static CodeOps> {
    let p = CODE_OPS.load(Ordering::Acquire);
    if p.is_null() {
        None
    } else {
        // SAFETY: registered `CodeOps` is `'static`.
        Some(unsafe { &*p })
    }
}

/// Pin the live image owning `pc`. A `pc` outside every pool's text band costs the
/// band comparisons alone, and one inside a band takes no lock.
pub fn pin_pc(pc: usize) -> Option<CodePin> {
    let band = text(pc)?;
    // SAFETY: `pin` takes the loader it was registered with.
    unsafe { (band.pin)(band.loader, pc) }
}

/// The code a `Code[F]` handle's target names. Word zero of a PROG-9 descriptor, and
/// of a dynamic handle's header, is the distance from that word to the code.
///
/// # Safety
/// `at` points to a live descriptor or dynamic handle header.
#[inline]
pub unsafe fn code_of(at: *const u8) -> usize {
    // SAFETY: the caller supplies a readable code word.
    at.addr().wrapping_add(unsafe { at.cast::<usize>().read() })
}

/// The code word for `entry` when stored at `at`: the inverse of [`code_of`].
#[inline]
pub fn code_word(at: usize, entry: usize) -> usize {
    entry.wrapping_sub(at)
}

/// The image that owns a code address: the first 16 bytes of its module digest and the
/// address's offset in the image's text.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hit {
    pub digest: [u8; 16],
    pub offset: u32,
}

/// Result of resolving a static literal pointer inside a loaded image's data band.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiteralOwner {
    /// Retained reference to the release's [`crate::cause_data::CauseData`]; the
    /// caller receives one owned count.
    pub owner: *const crate::cause_data::CauseData,
    /// Corresponding byte address inside `owner`'s independent R/NX mapping.
    pub relocated: *const u8,
}

/// One pool's text and data bands and its loader's lock-free lookups.
pub struct Band {
    /// A hardware fault in a launcher-owned serving band retires the process.
    pub serving: bool,
    /// The text band is `[low, high)`.
    pub low: usize,
    pub high: usize,
    /// The data band is `[data_low, data_high)`.
    pub data_low: usize,
    pub data_high: usize,
    /// The loader every lookup below is called with.
    pub loader: *const (),
    /// The image whose text holds a code address. It must be async-signal-safe: the
    /// fault handler calls it.
    pub resolve: unsafe fn(*const (), usize) -> Option<Hit>,
    /// The independent data owner for a static literal `[ptr, ptr + len)` inside
    /// `[data_low, data_high)`, retaining one count while pinned. Allocates and
    /// admits nothing.
    pub resolve_literal: unsafe fn(*const (), usize, usize) -> Option<LiteralOwner>,
    /// An owning pin on the live image whose text holds a code address. It takes no
    /// lock.
    pub pin: unsafe fn(*const (), usize) -> Option<CodePin>,
    /// A counted `Code[F]` handle for the entry address and PROG-9 descriptor of a
    /// live image, or null when the pair does not name a callable entry.
    pub bind: unsafe fn(*const (), usize, usize) -> *mut u8,
    /// Whether a descriptor and entry in a signed prelinked image are bindable.
    /// None means both addresses are outside that pool's prelinked images.
    pub prelinked_bind: unsafe fn(*const (), usize, usize) -> Option<bool>,
}

// SAFETY: a registered band is never changed, and `resolve` is async-signal-safe, so it
// is also safe to call from any thread.
unsafe impl Sync for Band {}

/// A registered pool. Nothing changes or frees one once the list names it, so a signal
/// handler may walk the list.
struct Pool {
    handle: u64,
    band: &'static Band,
    next: *const Pool,
}

/// The newest registered pool.
static POOLS: AtomicPtr<Pool> = AtomicPtr::new(std::ptr::null_mut());

/// Registered pools and private executions share the same never-reused namespace.
#[expect(clippy::expect_used, reason = "a u64 pool id does not wrap")]
pub fn fresh_pool_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("pool identifiers exhausted")
}

/// Make `band` one of this process's pools and take the signals a fault or a trap in
/// loaded code raises (PACK-9). Gives the pool's `Loader` capability handle, which is
/// never zero.
pub fn register<E>(band: &'static Band, arm: impl FnOnce() -> Result<(), E>) -> Result<u64, E> {
    arm()?;
    let pool = Box::into_raw(Box::new(Pool {
        handle: fresh_pool_id(),
        band,
        next: std::ptr::null(),
    }));
    let mut newest = POOLS.load(Ordering::Acquire);
    loop {
        // SAFETY: nothing else reaches `pool` until the exchange below names it, and a
        // registered pool is never freed.
        unsafe {
            (*pool).next = newest;
        }
        match POOLS.compare_exchange_weak(newest, pool, Ordering::AcqRel, Ordering::Acquire) {
            // SAFETY: as above.
            Ok(_) => return Ok(unsafe { (*pool).handle }),
            Err(now) => newest = now,
        }
    }
}

/// Every registered pool's handle and band, newest first. Async-signal-safe.
pub fn pools() -> impl Iterator<Item = (u64, &'static Band)> {
    let mut at = POOLS.load(Ordering::Acquire).cast_const();
    std::iter::from_fn(move || {
        // SAFETY: a registered pool is never changed or freed.
        let pool = unsafe { at.as_ref() }?;
        at = pool.next;
        Some((pool.handle, pool.band))
    })
}

/// The pool whose text band holds `pc`. Async-signal-safe.
pub fn text(pc: usize) -> Option<&'static Band> {
    pools()
        .map(|(_, band)| band)
        .find(|band| (band.low..band.high).contains(&pc))
}

/// `None` when `pc` is outside every pool's text band. Inside one, the image that owns
/// `pc`, or `None` when no live image does (the text of a dead image).
/// Async-signal-safe.
pub fn locate(pc: usize) -> Option<Option<Hit>> {
    let band = text(pc)?;
    // SAFETY: `resolve` takes the loader it was registered with.
    Some(unsafe { (band.resolve)(band.loader, pc) })
}

/// Resolve a non-empty static literal `[ptr, ptr + len)` against the data band of the
/// pool that holds it (PACK-9.7). Returns `None` for host/immortal literals. Allocates
/// and admits nothing.
pub fn locate_literal(ptr: usize, len: usize) -> Option<LiteralOwner> {
    let band = pools()
        .map(|(_, band)| band)
        .find(|band| (band.data_low..band.data_high).contains(&ptr))?;
    // SAFETY: `resolve_literal` takes the loader it was registered with.
    unsafe { (band.resolve_literal)(band.loader, ptr, len) }
}

/// For each of `pcs` that an image owns, its index in `pcs`, its text offset and the
/// two words of its digest prefix, appended to `out` (PACK-9 item 5). Returns the count
/// of frames appended. It allocates nothing when `out` has room.
/// A digest prefix as its two little-endian words.
fn digest_words(digest: [u8; 16]) -> [u64; 2] {
    let digest = u128::from_le_bytes(digest);
    [digest as u64, (digest >> 64) as u64]
}

pub fn frames(pcs: &[u64], out: &mut Vec<u64>) -> usize {
    let before = out.len();
    for (index, pc) in pcs.iter().enumerate() {
        if let Some(Some(hit)) = locate(*pc as usize) {
            let [low, high] = digest_words(hit.digest);
            out.extend_from_slice(&[index as u64, u64::from(hit.offset), low, high]);
        }
    }
    (out.len() - before) / 4
}

/// A hardware fault in loaded code: the faulting PC and the image that owned it, or no
/// image when the PC was in the text of a dead one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fault {
    pub pc: usize,
    pub hit: Option<Hit>,
}

/// An execution's first fault in loaded code. The fault handler writes it and the
/// reporter reads it after the pool has stopped.
pub struct Record {
    /// 0 empty, 1 being written, 2 without an image, 3 with one.
    state: AtomicU8,
    pc: AtomicUsize,
    offset: AtomicU64,
    digest: [AtomicU64; 2],
}

impl Record {
    pub const fn new() -> Self {
        Self {
            state: AtomicU8::new(0),
            pc: AtomicUsize::new(0),
            offset: AtomicU64::new(0),
            digest: [const { AtomicU64::new(0) }; 2],
        }
    }

    /// Keep `fault` if it is the first. Async-signal-safe.
    pub fn set(&self, fault: Fault) {
        if self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        self.pc.store(fault.pc, Ordering::Relaxed);
        if let Some(hit) = fault.hit {
            let [low, high] = digest_words(hit.digest);
            self.offset.store(u64::from(hit.offset), Ordering::Relaxed);
            self.digest[0].store(low, Ordering::Relaxed);
            self.digest[1].store(high, Ordering::Relaxed);
        }
        self.state
            .store(2 + u8::from(fault.hit.is_some()), Ordering::Release);
    }

    pub fn get(&self) -> Option<Fault> {
        let state = loop {
            match self.state.load(Ordering::Acquire) {
                0 => return None,
                1 => std::hint::spin_loop(),
                state => break state,
            }
        };
        let hit = (state == 3).then(|| {
            let mut digest = [0; 16];
            digest[..8].copy_from_slice(&self.digest[0].load(Ordering::Relaxed).to_le_bytes());
            digest[8..].copy_from_slice(&self.digest[1].load(Ordering::Relaxed).to_le_bytes());
            Hit {
                digest,
                offset: self.offset.load(Ordering::Relaxed) as u32,
            }
        });
        Some(Fault {
            pc: self.pc.load(Ordering::Relaxed),
            hit,
        })
    }
}

pub mod custody;

/// Execution-scoped custody handle for a [`CodePin`] (PACK-16 / FAIL-15).
///
/// Normal drop releases the underlying pin immediately from any task in the
/// execution (including after cross-task `Held[send]` transfer). When the
/// execution stops abnormally (skipping Hirsel cleanup per FAIL-15),
/// the execution owns the remaining slots until generation teardown.
pub struct ExecutionPin {
    table: *const std::sync::Mutex<crate::execution::PinTable>,
    slot: u32,
    fallback: Option<CodePin>,
}

// SAFETY: `Execution` outlives every task and unit of its execution (PACK-13)
// and synchronizes pin slots under its mutex; `CodePin` is `Send + Sync`.
unsafe impl Send for ExecutionPin {}
// SAFETY: as above.
unsafe impl Sync for ExecutionPin {}

impl ExecutionPin {
    pub fn recipe(ctx: &crate::Context, recipe: Option<crate::counted::Recipe>) -> Option<Self> {
        recipe.and_then(|f| Self::pin_pc(Some(ctx), f as usize))
    }
    pub fn pin_pc(ctx: Option<&crate::Context>, pc: usize) -> Option<Self> {
        let pin = pin_pc(pc)?;
        let execution = ctx
            .map(|c| c.execution)
            .filter(|p| !p.is_null())
            .or_else(|| crate::execution::Generation::current().map(ptr::from_ref));
        if let Some(execution) = execution {
            // SAFETY: `Execution` outlives every task running under it.
            let (table, slot) = unsafe { (*execution).register_pin(pin) };
            Some(Self {
                table,
                slot,
                fallback: None,
            })
        } else {
            Some(Self {
                table: ptr::null(),
                slot: 0,
                fallback: Some(pin),
            })
        }
    }
}

impl Drop for ExecutionPin {
    fn drop(&mut self) {
        if !self.table.is_null() {
            // SAFETY: the boxed table remains at a fixed address through teardown.
            unsafe { crate::execution::Generation::unregister_pin(&*self.table, self.slot) };
        } else {
            drop(self.fallback.take());
        }
    }
}

pub mod held;
mod ops;
pub(crate) use ops::promote_worker_borrows;
pub use ops::{
    hirsel_core_code_activate, hirsel_core_code_bind, hirsel_core_code_dispatch_begin,
    hirsel_core_code_dispatch_end, hirsel_core_code_drop, hirsel_core_code_identity,
    hirsel_core_code_load, hirsel_core_code_revision, hirsel_core_code_share,
    hirsel_core_code_slot_drop, hirsel_core_code_slot_new, worker_park,
};
