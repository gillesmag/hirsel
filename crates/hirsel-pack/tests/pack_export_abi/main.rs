//! PACK-14 & PACK-15 compiled ABI + real loader Acceptance Gate (Cranelift + LLVM).
//!
//! Exercises all four Slice 3 laws end to end on BOTH Cranelift and LLVM:
//! 1. Overlapping frozen `view` parameters (observing actual caller arg & result
//!    addresses in the ABI harness) returning a nontrivial aggregate.
//! 2. By-value plain argument mutated before failure, partial result + pending-result
//!    finalizer failure, legal `mut` writes, cleanup trace, cause chain (including
//!    PACK-9.7 provenance across RX reclaim), and step/byte bound/payer parity against
//!    an identically compiled linked call.
//! 3. Same-carrier wrong signature + `waits` mismatch returning `NoEntry` with
//!    installed image count and slab bytes strictly unchanged.
//! 4. `code.slot`, `code.activate` (`WrongPool`, `Stale`, valid swap), `code.dispatch`
//!    (`Empty`, hit, miss), reflection (`code.identity`/`code.revision`/`code.bind`/
//!    `code.share`), and pinning across nested calls, unwind, task suspension /
//!    worker migration, and `task.spawn_unit` end publication.

use hirsel_rt_host::abi_sites;
use hirsel_rt_kernel::causes::Causes;
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicUsize, Ordering};
include!("../support/pack.rs");
hirsel_guard::install!();

fn secondary_loader() -> (&'static Loader, u64) {
    static SECONDARY: OnceLock<(&'static Loader, u64)> = OnceLock::new();
    *SECONDARY.get_or_init(|| {
        let loader = hirsel_pack::start(hirsel_pack::config(
            0,
            Mask::PURE,
            16 << 20,
            8 << 20,
            hirsel_compiler::DEFAULT_RETIRED_BYTES,
        ))
        .expect("start secondary pack loader");
        let handle = hirsel_pack::loader_handle(loader).expect("the secondary pool's handle");
        (loader, handle)
    })
}

/// PROG-9 descriptor for the Rust ABI observer, with an empty revision carrier.
#[repr(C, align(16))]
struct ObserverDescriptor {
    entry_offset: i64,
    identity_len: u64,
    revision_offset: i64,
    revision_len: u64,
}

impl ObserverDescriptor {
    fn new(entry: usize) -> Box<Self> {
        let mut descriptor = Box::new(Self {
            entry_offset: 0,
            identity_len: 0,
            revision_offset: std::mem::offset_of!(Self, revision_len) as i64,
            revision_len: 0,
        });
        descriptor.entry_offset = entry.wrapping_sub((&raw const *descriptor).addr()) as i64;
        descriptor
    }
}

// ============================================================================
// LAW 1: Overlapping frozen `view` parameters + direct result-place construction
// ============================================================================

static OBS_ARG0: AtomicUsize = AtomicUsize::new(0);
static OBS_ARG1: AtomicUsize = AtomicUsize::new(0);
static OBS_RESULT_PLACE: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn observe_overlap_abi(
    _ctx: *mut Context,
    result_place: *mut [u64; 4],
    arg0: *const [u64; 4],
    arg1: *const [u64; 4],
) -> u8 {
    OBS_ARG0.store(arg0.addr(), Ordering::SeqCst);
    OBS_ARG1.store(arg1.addr(), Ordering::SeqCst);
    OBS_RESULT_PLACE.store(result_place.addr(), Ordering::SeqCst);
    // SAFETY: caller passes two valid views of `Big` and an uninit `Big` result place.
    let a = unsafe { *arg0 };
    let b = unsafe { *arg1 };
    unsafe {
        result_place.write([a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]);
    }
    0
}

#[test]
fn evaluator_calls_a_bound_entry() {
    let _alone = alone();
    let dir = tempfile::tempdir().unwrap();
    let source = r#"
fn increment(take n: u64) -> u64 { n + 1u64 }
@test
fn bound() -> Result[(), ()] {
    let entry = code.bind(increment)
    if entry(41u64) == 42u64 { Ok(()) } else { Error(()) }
}
"#;
    let product = check_app(source, dir.path(), &[]);
    let options = NativeOptions::development(
        hirsel_compiler_id::IDENTITY,
        hirsel_code::TARGET.triple().to_owned(),
        PathBuf::new(),
        Link::Driver(PathBuf::new()),
        PathBuf::new(),
        dir.path().join("cas"),
    );
    let entry = DefPath::from_full("app@1/main/bound").unwrap();
    let run = product.evaluate_test(&entry, &options, None).unwrap();
    assert_eq!(run.status, 0, "{}", String::from_utf8_lossy(&run.stderr));
}

#[test]
fn law_1_overlapping_views_and_direct_result_place_on_both_backends() {
    let _alone = alone();
    let (loader, loader_id) = primary_loader();
    static OBSERVER: OnceLock<Box<ObserverDescriptor>> = OnceLock::new();
    let observer =
        OBSERVER.get_or_init(|| ObserverDescriptor::new(observe_overlap_abi as *const () as usize));

    let src = r#"
pub type Big {
    a: u64,
    b: u64,
    c: u64,
    d: u64
}

pub fn overlap_sum(x: Big, y: Big) -> Big {
    Big(a: x.a + y.a, b: x.b + y.b, c: x.c + y.c, d: x.d + y.d)
}

pub fn probe_overlap(c: Code[fn(Big, Big) -> Big]) -> Big {
    let b = Big(a: 11, b: 22, c: 33, d: 44)
    c(b, b)
}

pub fn probe_slot(l: Loader, c: Code[fn(Big, Big) -> Big]) -> Big {
    let b = Big(a: 11, b: 22, c: 33, d: 44)
    let mut slot: CodeSlot[fn(Big, Big) -> Big] = code.slot(l)
    let _ = result.unwrap(code.activate(mut slot, 0, c))
    result.unwrap(code.dispatch(slot, b, b))
}

fn invoke[A, R](c: Code[fn(take A) -> R], take arg: A) -> R {
    let shared = code.share(c)
    shared(take arg)
}

fn word(take n: u64) -> u64 { n + 1u64 }
fn empty(take _unit: ()) -> u64 { 22u64 }
fn keep(take value: Big) -> Big { take value }

type Capture { pick: fn(u64) -> u64, offset: u64 }

fn apply[Env, A, R](run: fn(Env, take A) -> R, captured: Env, take arg: A) -> R {
    run(captured, take arg)
}

fn bound_call[Env, A, R: packed](run: fn(Env, take A) -> R, captured: Env, take arg: A) -> R {
    let entry: Code[fn(fn(Env, take A) -> R, Env, take A) -> R] = code.bind(apply)
    entry(run, captured, take arg)
}

fn selected(add: bool) -> fn(Capture, take u64) -> u64 {
    if add {
        fn(c: Capture, take n: u64) -> u64 { (c.pick)(n) + c.offset }
    } else {
        fn(c: Capture, take n: u64) -> u64 { (c.pick)(n) - c.offset }
    }
}

pub fn call_via_bind() -> Big {
    let captured = Capture(pick: fn(n: u64) -> u64 { n + n }, offset: 3u64)
    let hi: u64 = bound_call(selected(true), captured, 15u64)
    let lo: u64 = bound_call(selected(false), captured, 18u64)
    if hi != 33u64 || lo != 33u64 { fail("wrong bound callback") }
    let c = code.bind(overlap_sum)
    let a = invoke(code.bind(word), 10u64)
    let b_word = invoke(code.bind(empty), ())
    let b = arc.new(invoke(code.bind(keep), Big(a: a, b: b_word, c: lo, d: runtime.root_limit())))
    c(b, b)
}
"#;

    for backend in BACKENDS {
        let _ = loader.reclaim();
        assert_eq!(loader.installed(), 0, "{backend:?}: clean slab start");

        let compiled = compile_pack_module(
            src,
            &[
                "overlap_sum",
                "probe_overlap",
                "probe_slot",
                "call_via_bind",
            ],
            backend,
        );
        loader.admit_module(&compiled.bytes).unwrap();
        let sum_code = compiled.load_raw(loader, "overlap_sum");
        let probe_code = compiled.load_raw(loader, "probe_overlap");
        let slot_code = compiled.load_raw(loader, "probe_slot");
        let bind_code = compiled.load_raw(loader, "call_via_bind");

        type OverlapFn = unsafe extern "C" fn(
            *mut Context,
            *mut [u64; 4],
            *const [u64; 4],
            *const [u64; 4],
        ) -> u8;
        type ProbeFn = unsafe extern "C" fn(*mut Context, *mut [u64; 4], *const usize) -> u8;
        type SlotFn = unsafe extern "C" fn(*mut Context, *mut [u64; 4], u64, *const usize) -> u8;
        type BindFn = unsafe extern "C" fn(*mut Context, *mut [u64; 4]) -> u8;

        let sum_fn: OverlapFn = unsafe { std::mem::transmute(sum_code.entry()) };
        let probe_fn: ProbeFn = unsafe { std::mem::transmute(probe_code.entry()) };
        let slot_fn: SlotFn = unsafe { std::mem::transmute(slot_code.entry()) };
        let bind_fn: BindFn = unsafe { std::mem::transmute(bind_code.entry()) };

        let mut phase = "direct";
        let status = run_in_worker(1 << 20, |ctx| {
            // 1. Direct ABI harness -> compiled Hirsel `overlap_sum` with identical
            //    overlapping `view` pointers and caller-owned uninit `result_place`.
            let input = [11u64, 22, 33, 44];
            let mut direct_out = MaybeUninit::<[u64; 4]>::new([0xdead; 4]);
            let st1 = unsafe { sum_fn(ctx, direct_out.as_mut_ptr(), &input, &input) };
            assert_eq!(st1, 0, "{backend:?}: direct overlap_sum failed");
            let val1 = unsafe { direct_out.assume_init() };
            assert_eq!(
                val1,
                [22, 44, 66, 88],
                "{backend:?}: direct overlap_sum value"
            );

            // Bind the process-lifetime observer, then call it via a CodeSlot.
            phase = "observer slot";
            let desc = (&raw const **observer).cast();
            let obs_code_word =
                unsafe { hirsel_rt_kernel::code::hirsel_core_code_bind(desc) }.addr();
            assert_eq!(obs_code_word, desc.addr() | 1);
            let mut slot_out = MaybeUninit::<[u64; 4]>::uninit();
            let st = unsafe { slot_fn(ctx, slot_out.as_mut_ptr(), loader_id, &obs_code_word) };
            assert_eq!(st, 0, "{backend:?}: probe_slot observer failed");
            assert_eq!(unsafe { slot_out.assume_init() }, [22, 44, 66, 88]);

            // 2. Compiled Hirsel caller `probe_overlap` -> Rust observer:
            //    proves arg0 == arg1 (exact same caller place address, zero copy)
            //    AND result_place == outer caller's result_place (direct construction!).
            phase = "observer overlap";
            OBS_ARG0.store(0, Ordering::SeqCst);
            OBS_ARG1.store(0, Ordering::SeqCst);
            OBS_RESULT_PLACE.store(0, Ordering::SeqCst);
            let mut probe_out = MaybeUninit::<[u64; 4]>::new([0xbeef; 4]);
            let expected_result_addr = probe_out.as_mut_ptr().addr();
            let st2 = unsafe { probe_fn(ctx, probe_out.as_mut_ptr(), &obs_code_word) };
            assert_eq!(st2, 0, "{backend:?}: probe_overlap observer failed");
            let val2 = unsafe { probe_out.assume_init() };
            assert_eq!(val2, [22, 44, 66, 88], "{backend:?}: probe_overlap value");
            let arg0 = OBS_ARG0.load(Ordering::SeqCst);
            let arg1 = OBS_ARG1.load(Ordering::SeqCst);
            let res_addr = OBS_RESULT_PLACE.load(Ordering::SeqCst);
            assert_ne!(arg0, 0);
            assert_eq!(
                arg0, arg1,
                "{backend:?}: overlapping frozen view params must share the caller's exact address"
            );
            assert_eq!(
                res_addr, expected_result_addr,
                "{backend:?}: result must be constructed directly in caller's result_place"
            );

            // 3. Compiled Hirsel caller -> compiled Hirsel loaded callee (`overlap_sum`).
            phase = "loaded overlap";
            let mut loaded_out = MaybeUninit::<[u64; 4]>::uninit();
            // The loader's descriptor holds the same distance the observer's does.
            let sum_desc = sum_code.descriptor() as *const usize;
            assert_eq!(
                sum_desc.addr().wrapping_add(unsafe { sum_desc.read() }),
                sum_code.entry(),
                "{backend:?}: loaded descriptor code word"
            );
            let sum_handle =
                unsafe { hirsel_rt_kernel::code::hirsel_core_code_bind(sum_desc.cast()) };
            assert!(!sum_handle.is_null());
            let sum_code_word = sum_handle.addr();
            assert_eq!(
                sum_code_word & 1,
                0,
                "{backend:?}: loaded handle is counted"
            );
            let st3 = unsafe { probe_fn(ctx, loaded_out.as_mut_ptr(), &sum_code_word) };
            unsafe { hirsel_rt_kernel::code::hirsel_core_code_drop(sum_handle) };
            assert_eq!(st3, 0, "{backend:?}: probe_overlap loaded callee failed");
            assert_eq!(unsafe { loaded_out.assume_init() }, [22, 44, 66, 88]);

            // 4. Compiled Hirsel `code.bind(overlap_sum)` invoked in Hirsel.
            phase = "local bind";
            let mut bind_out = MaybeUninit::<[u64; 4]>::uninit();
            let st4 = unsafe { bind_fn(ctx, bind_out.as_mut_ptr()) };
            assert_eq!(st4, 0, "{backend:?}: call_via_bind failed");
            assert_eq!(unsafe { bind_out.assume_init() }, [22, 44, 66, 2 << 20]);
            0
        });
        assert_eq!(status, Ok(0), "{backend:?}: worker exit during {phase}");

        drop(sum_code);
        drop(probe_code);
        drop(slot_code);
        drop(bind_code);
        loader.reclaim().unwrap();
        assert_eq!(loader.installed(), 0, "{backend:?}: slab reclaimed");
    }
}

mod host_pool;
mod loader_client;
mod mixed_place;
mod parity_law;
mod projected;
mod slot_laws;

#[test]
fn recursive_box_clone_and_drop_in_loaded_module() {
    let _alone = alone();
    let (loader, _) = primary_loader();
    let source = r#"
type Chain: key = Nil | Link(u64, Box[Chain])
type Branch: key = Leaf(u64) | Fork(Box[Bough])
type Bough: key = Next(Box[Branch])

pub fn roundtrip(value: u64) -> u64 {
    let chain = Link(value, box.new(Nil))
    let twin: Chain = clone(chain)
    let branch = Fork(box.new(Next(box.new(Leaf(value)))))
    let copied: Branch = clone(branch)
    if twin == chain && copied == branch { value } else { 0 }
}
"#;
    for backend in BACKENDS {
        use hirsel_core_layout::Target::{Aarch64Linux, X86_64Linux};
        for target in [Aarch64Linux, X86_64Linux] {
            if target != hirsel_code::TARGET {
                compile_pack_target(source, &["roundtrip"], backend, target);
            }
        }
        let image = compile_pack_module(source, &["roundtrip"], backend);
        loader.admit_module(&image.bytes).unwrap();
        let entry = image.load_raw(loader, "roundtrip");
        // SAFETY: the exported adapter accepts a u64 and writes a u64 result.
        let call: unsafe extern "C" fn(*mut Context, *mut u64, u64) -> u8 =
            unsafe { std::mem::transmute(entry.entry()) };
        let mut result = 0;
        let status = run_in_worker(1 << 20, |ctx| unsafe { call(ctx, &mut result, 37) });
        assert_eq!((status, result), (Ok(0), 37), "{backend:?}");
        drop(entry);
        loader.reclaim().unwrap();
    }
}

#[test]
fn returned_code_owns_the_callback_after_factory_retirement() {
    use hirsel_rt_kernel::code::hirsel_core_code_bind;
    type Relay = unsafe extern "C" fn(*mut Context, *mut usize, *mut usize) -> u8;
    type Consume = unsafe extern "C" fn(*mut Context, *mut u64, *mut usize) -> u8;
    let _alone = alone();
    let (loader, _) = primary_loader();
    for backend in BACKENDS {
        let factory = compile_pack_module(
            "fn answer[T](take _arg: T) -> u64 { 42u64 }
             fn bind_answer[T]() -> Code[fn(take T) -> u64] { code.bind(answer) }
             pub fn make() -> Code[fn(take u64) -> u64] { bind_answer() }",
            &["make"],
            backend,
        );
        let image = Module::parse(&factory.bytes).unwrap();
        let answer = hirsel_core_driver::ExportSelection {
            definition: DefPath::from_full("app@1/main/answer").unwrap(),
            arguments: vec!["u64".into()],
            dictionaries: vec![],
        };
        assert!(
            image.entry_records().any(|entry| {
                entry.role == hirsel_mod::EntryRole::LocalCallable
                    && image
                        .descriptor(&entry)
                        .unwrap()
                        .and_then(|d| {
                            hirsel_core_driver::ExportSelection::from_descriptor(d.identity)
                        })
                        .as_ref()
                        == Some(&answer)
            }),
            "{backend:?}: missing private answer[u64] adapter"
        );
        let client = compile_pack_module(
            "pub fn relay(take factory: Code[fn() -> Code[fn(take u64) -> u64]]) -> Code[fn(take u64) -> u64] {
                 let callback = factory()
                 drop(take factory)
                 take callback
             }
             pub fn consume(take callback: Code[fn(take u64) -> u64]) -> u64 { callback(7u64) }",
            &["relay", "consume"],
            backend,
        );
        for module in [&factory, &client] {
            loader.admit_module(&module.bytes).unwrap();
        }
        let make = factory.load_raw(loader, "make");
        let origin = make.entry();
        let relay = client.load_raw(loader, "relay");
        let consume = client.load_raw(loader, "consume");
        let mut value = 0;
        let status = run_in_worker(1 << 20, |ctx| {
            // SAFETY: make owns its compiled descriptor. The two client entries
            // have the PACK-15 signatures above and consume one handle each.
            let mut factory =
                unsafe { hirsel_core_code_bind(make.descriptor() as *const u8) }.addr();
            drop(make);
            let mut callback = 0;
            let handback: Relay = unsafe { std::mem::transmute(relay.entry()) };
            let status = unsafe { handback(ctx, &mut callback, &mut factory) };
            if status != 0 {
                return status;
            }
            loader.reclaim().unwrap();
            if loader.resolve(origin).is_none() {
                hirsel_rt_kernel::run_stop::raise(hirsel_rt_kernel::run_stop::Stop::from_static(
                    b"MissingCallbackOwner",
                ));
            }
            let invoke: Consume = unsafe { std::mem::transmute(consume.entry()) };
            unsafe { invoke(ctx, &mut value, &mut callback) }
        });
        assert_eq!((status, value), (Ok(0), 42), "{backend:?}");
        loader.reclaim().unwrap();
        assert!(
            loader.resolve(origin).is_none(),
            "{backend:?}: last callback owner leaked"
        );
    }
}

#[test]
fn llvm_float_packets_return_scalar_words_from_packed_exports() {
    let _alone = alone();
    let (loader, _) = primary_loader();
    let source = r#"
cold fn packet32(a: Simd[f32, 8], b: Simd[f32, 8], c: Simd[f32, 8], fuse: u64) -> Simd[f32, 8] {
    if fuse == 0 { simd.add(simd.mul(a, b), c) } else { simd.mul_add(a, b, c) }
}

cold fn packet64(a: Simd[f64, 4], b: Simd[f64, 4], c: Simd[f64, 4], fuse: u64) -> Simd[f64, 4] {
    if fuse == 0 { simd.add(simd.mul(a, b), c) } else { simd.mul_add(a, b, c) }
}

pub fn observe32(word: u64, fuse: u64) -> u64 {
    let bits: u32 = int.truncate(word)
    let a: Simd[f32, 8] = simd.from([0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, float.from_bits32(bits)])
    let b: Simd[f32, 8] = simd.splat(float.from_bits32(0x3f7ffffeu32))
    let c: Simd[f32, 8] = simd.splat(-1.0f32)
    int.widen(float.to_bits32(simd.extract(packet32(a, b, c, fuse), 7)))
}

pub fn observe64(word: u64, fuse: u64) -> u64 {
    let a: Simd[f64, 4] = simd.from([0.0f64, 0.0f64, 0.0f64, float.from_bits64(word)])
    let b: Simd[f64, 4] = simd.splat(float.from_bits64(0x3feffffffffffffeu64))
    let c: Simd[f64, 4] = simd.splat(-1.0f64)
    float.to_bits64(simd.extract(packet64(a, b, c, fuse), 3))
}

cold fn invoke_packet(calculate: fn(u64, u64) -> u64, word: u64, fuse: u64) -> u64 {
    calculate(word, fuse)
}

pub fn indirect32(word: u64, fuse: u64) -> u64 {
    invoke_packet(observe32, word, fuse)
}
"#;
    let exports = ["observe32", "observe64", "indirect32"];
    for target in [
        hirsel_core_layout::Target::Aarch64Linux,
        hirsel_core_layout::Target::X86_64Linux,
    ] {
        if target != hirsel_code::TARGET {
            compile_pack_target(source, &exports, Backend::Llvm, target);
        }
    }
    let image = compile_pack_module(source, &exports, Backend::Llvm);
    loader.admit_module(&image.bytes).unwrap();
    for (name, input, fused) in [
        ("observe32", 0x3f80_0001, 0xa880_0000),
        ("observe64", 0x3ff0_0000_0000_0001, 0xb970_0000_0000_0000),
        ("indirect32", 0x3f80_0001, 0xa880_0000),
    ] {
        let entry = image.load_raw(loader, name);
        // SAFETY: both checked exports take two u64 arguments and write a u64 result.
        let call: unsafe extern "C" fn(*mut Context, *mut u64, u64, u64) -> u8 =
            unsafe { std::mem::transmute(entry.entry()) };
        for (fuse, expected) in [(0, 0), (1, fused)] {
            let mut result = u64::MAX;
            let status = run_in_worker(1 << 20, |ctx| unsafe {
                call(ctx, &mut result, input, fuse)
            });
            assert_eq!((status, result), (Ok(0), expected), "{name} fuse={fuse}");
            println!("{name} fuse={fuse}: {result:016x}");
        }
    }
    loader.reclaim().unwrap();
}
