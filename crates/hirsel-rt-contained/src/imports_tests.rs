//! v3 import rows bound into a plain linker, crossed through the S0 driver,
//! and stopped by the guest-stop entries. Guests are local byte modules.
use super::*;
use crate::{
    driver,
    proof::{module, root},
};
use hirsel_core_contained::wasmtime::{Instance, Module as Guest, Store, Val};
use hirsel_rt_kernel::foreign::contained::{Call, Operations, TaskInstances};
use std::cell::RefCell;

const I32: u8 = 0x7f;
const I64: u8 = 0x7e;
const F32: u8 = 0x7d;
const F64: u8 = 0x7c;

fn leb(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let byte = (n & 0x7f) as u8;
        n >>= 7;
        out.push(if n == 0 { byte } else { byte | 0x80 });
        if n == 0 {
            break;
        }
    }
}

fn vec(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    leb(items.len(), &mut out);
    items.iter().for_each(|item| out.extend(item));
    out
}

fn name(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    leb(text.len(), &mut out);
    out.extend(text.as_bytes());
    out
}

/// Seven imports from `env`, one per signature row in `SIGNATURES`, each
/// forwarded by an export of the same name, and `repeat(n)`, which calls
/// `unit(n)` for n down to 1.
const SIGNATURES: [(&str, &[u8], &[u8]); 7] = [
    ("all", &[I32, I32, I64, I64, F32, F64], &[I64]),
    ("unit", &[I32], &[]),
    ("r_i32", &[], &[I32]),
    ("r_u32", &[], &[I32]),
    ("r_u64", &[], &[I64]),
    ("r_f32", &[], &[F32]),
    ("r_f64", &[], &[F64]),
];

fn guest() -> Guest {
    let mut types: Vec<_> = SIGNATURES
        .iter()
        .map(|(_, params, results)| {
            let mut ty = vec![0x60];
            ty.extend(vec(&params.iter().map(|&t| vec![t]).collect::<Vec<_>>()));
            ty.extend(vec(&results.iter().map(|&t| vec![t]).collect::<Vec<_>>()));
            ty
        })
        .collect();
    types.push(vec![0x60, 1, I32, 0]);
    let imports: Vec<_> = (SIGNATURES.iter().enumerate())
        .map(|(i, (field, ..))| [name("env"), name(field), vec![0, i as u8]].concat())
        .collect();
    let count = SIGNATURES.len() as u8;
    let functions: Vec<_> = (0..=count).map(|i| vec![i]).collect();
    let mut exports = vec![[name("memory"), vec![2, 0]].concat()];
    exports.extend(
        (SIGNATURES.iter().enumerate())
            .map(|(i, (field, ..))| [name(field), vec![0, count + i as u8]].concat()),
    );
    exports.push([name("repeat"), vec![0, 2 * count]].concat());
    let mut bodies: Vec<_> = (SIGNATURES.iter().enumerate())
        .map(|(i, (_, params, _))| {
            let mut code = vec![0];
            (0..params.len() as u8).for_each(|p| code.extend([0x20, p]));
            code.extend([0x10, i as u8, 0x0b]);
            code
        })
        .collect();
    bodies.push(vec![
        0, 0x02, 0x40, 0x03, 0x40, 0x20, 0, 0x45, 0x0d, 1, 0x20, 0, 0x10, 1, 0x20, 0, 0x41, 1,
        0x6b, 0x21, 0, 0x0c, 0, 0x0b, 0x0b, 0x0b,
    ]);
    let bodies: Vec<_> = (bodies.iter())
        .map(|body| {
            let mut sized = Vec::new();
            leb(body.len(), &mut sized);
            sized.extend(body);
            sized
        })
        .collect();
    let mut bytes = b"\0asm\x01\0\0\0".to_vec();
    for (id, body) in [
        (1, vec(&types)),
        (2, vec(&imports)),
        (3, vec(&functions)),
        (5, vec(&[vec![0, 1]])),
        (7, vec(&exports)),
        (10, vec(&bodies)),
    ] {
        bytes.push(id);
        leb(body.len(), &mut bytes);
        bytes.extend(body);
    }
    module(&bytes)
}

/// What a wrapper does after it reads its words.
#[derive(Clone, Copy)]
enum Mode {
    Complete,
    Exit(u32),
    Trap,
    ExitThenTrap,
    FailThenExit,
    FailOnly,
    Silent,
}

thread_local! {
    static MODE: RefCell<Mode> = const { RefCell::new(Mode::Complete) };
    static SEEN: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn all(
    _: *mut Context,
    state: *mut c_void,
    token: *mut c_void,
    words: *mut u64,
    out: *mut u64,
    site: u64,
) -> u8 {
    assert!(state.is_null());
    assert_eq!(site, 73);
    // SAFETY: the engine lends six lane words and the scoped memory.
    unsafe {
        let words = std::slice::from_raw_parts(words, 6);
        SEEN.with_borrow_mut(|seen| seen.extend(words));
        let memory = &mut *token.cast::<GuestMemory<'_>>();
        assert_eq!(memory.size(), 65536);
        memory.write(65528, &words[3].to_le_bytes()).unwrap();
        assert_eq!(memory.read::<8>(65528), Some(words[3].to_le_bytes()));
        assert_eq!(memory.write(65529, &[0; 8]), None);
        out.write(words[2].wrapping_add(1));
    }
    v3::INVOKE_OK
}

unsafe extern "C" fn unit(
    context: *mut Context,
    _: *mut c_void,
    _: *mut c_void,
    words: *mut u64,
    out: *mut u64,
    site: u64,
) -> u8 {
    // SAFETY: the engine lends one lane word.
    unsafe {
        SEEN.with_borrow_mut(|seen| seen.push(words.read()));
        let _ = out;
        match MODE.with_borrow(|mode| *mode) {
            Mode::Complete => return v3::INVOKE_OK,
            Mode::Exit(code) => assert_eq!(hirsel_core_contained_guest_exit(context, code), 1),
            Mode::Trap => assert_eq!(hirsel_core_contained_guest_trap(context), 1),
            Mode::ExitThenTrap => {
                assert_eq!(hirsel_core_contained_guest_exit(context, 3), 1);
                assert_eq!(hirsel_core_contained_guest_trap(context), 1);
            }
            Mode::FailThenExit => {
                foreign::fail(context, site, b"target failed");
                assert_eq!(hirsel_core_contained_guest_exit(context, 9), 1);
            }
            Mode::FailOnly => foreign::fail(context, site, b"target failed"),
            Mode::Silent => {}
        }
    }
    v3::INVOKE_FAILED
}

/// Each result wrapper writes a word whose upper half a narrow lane drops.
macro_rules! result {
    ($name:ident, $word:expr) => {
        unsafe extern "C" fn $name(
            _: *mut Context,
            _: *mut c_void,
            _: *mut c_void,
            _: *mut u64,
            out: *mut u64,
            _: u64,
        ) -> u8 {
            // SAFETY: the engine lends the result word.
            unsafe { out.write($word) };
            v3::INVOKE_OK
        }
    };
}
result!(r_i32, 0xffff_ffff_8000_0001);
result!(r_u32, 0x1234_5678_dead_beef);
result!(r_u64, u64::MAX - 1);
result!(r_f32, 0xffff_ffff_7fa0_0001);
result!(r_f64, 1.5f64.to_bits());

fn rows() -> &'static [Row] {
    static LANES: [&[u8]; 7] = [
        &[
            v3::LANE_I32,
            v3::LANE_U32,
            v3::LANE_I64,
            v3::LANE_U64,
            v3::LANE_F32,
            v3::LANE_F64,
        ],
        &[v3::LANE_U32],
        &[],
        &[],
        &[],
        &[],
        &[],
    ];
    let results = [
        v3::LANE_I64,
        v3::RESULT_UNIT,
        v3::LANE_I32,
        v3::LANE_U32,
        v3::LANE_U64,
        v3::LANE_F32,
        v3::LANE_F64,
    ];
    let wrappers: [Wrapper; 7] = [all, unit, r_i32, r_u32, r_u64, r_f32, r_f64];
    let rows: Vec<_> = (0..7)
        .map(|i| Row {
            namespace: b"env".as_ptr(),
            namespace_len: 3,
            field: SIGNATURES[i].0.as_ptr(),
            field_len: SIGNATURES[i].0.len(),
            lanes: LANES[i].as_ptr(),
            param_count: LANES[i].len(),
            result: results[i],
            reserved: [0; 7],
            invoke: wrappers[i],
        })
        .collect();
    Box::leak(rows.into_boxed_slice())
}

/// Run one operation on `store` with `crossing` as its import dispatch.
///
/// # Safety
/// This task owns its context, with contained instances installed.
unsafe fn enter<R>(
    ctx: *mut Context,
    store: &mut Option<Store<State>>,
    crossing: &Crossing,
    operation: impl AsyncFnOnce(&mut Store<State>) -> Result<R, Error>,
) -> Result<R, End> {
    // SAFETY: as above.
    unsafe {
        let _guard = driver::Guard::enter(ctx, false, 73)?;
        let mut invoke = invoke(crossing);
        let mut task = driver::Task {
            context: ctx,
            site: 73,
            callback: Some(&mut invoke),
        };
        continuation::drive(store, &mut task, operation)
    }
}

/// These tests release no handles and end no task through the run.
static OPERATIONS: Operations = Operations {
    release: no_release,
    end_task: no_end,
};
unsafe fn no_release(_: *mut Context, _: &Call, _: u64) {}
unsafe fn no_end(_: Box<dyn std::any::Any>, _: *const c_void) {}

/// Install the task's contained instances, as a first contained call does.
///
/// # Safety
/// The current task owns `ctx`.
unsafe fn install(ctx: *mut Context) {
    unsafe {
        (*ctx).contained = Some(TaskInstances {
            instances: Box::<Instances>::default(),
            operations: &OPERATIONS,
        });
    }
}

struct Bound {
    store: Option<Store<State>>,
    instance: Instance,
    crossing: Crossing,
}

impl Bound {
    /// # Safety
    /// As [`enter`].
    unsafe fn new(ctx: *mut Context, guest: &Guest, rows: &'static [Row]) -> Self {
        let mut linker = Linker::new(guest.engine());
        bind(&mut linker, rows).unwrap();
        let pre = linker.instantiate_pre(guest).unwrap();
        let mut store = Store::new(guest.engine(), State::new(words(rows)));
        store.limiter_async(|s| s);
        continuation::configure(&mut store).unwrap();
        let crossing = Crossing {
            rows,
            words: store.data().words.clone(),
            site: 73,
        };
        let mut store = Some(store);
        // SAFETY: as above.
        let instance = unsafe {
            enter(ctx, &mut store, &crossing, async |s| {
                pre.instantiate_async(s).await
            })
            .unwrap()
        };
        let memory = instance
            .get_memory(store.as_mut().unwrap(), "memory")
            .unwrap();
        store.as_mut().unwrap().data_mut().exchange.bind(memory);
        Self {
            store,
            instance,
            crossing,
        }
    }

    /// # Safety
    /// As [`enter`].
    unsafe fn call(
        &mut self,
        ctx: *mut Context,
        name: &str,
        params: &[Val],
    ) -> Result<Option<Val>, End> {
        let store = self.store.as_mut().unwrap();
        let function = self.instance.get_func(&mut *store, name).unwrap();
        let mut results = vec![Val::I32(0); function.ty(&*store).results().len()];
        // SAFETY: as above.
        unsafe {
            enter(ctx, &mut self.store, &self.crossing, async |s| {
                function.call_async(s, params, &mut results).await
            })?;
        }
        Ok(results.first().cloned())
    }
}

/// Run `body` on a root task with contained instances installed, and check
/// that the crossing leaves the callback idle, the guard released and every
/// byte refunded.
fn with_instances(mut body: impl FnMut(*mut Context, &Guest)) {
    let guest = guest();
    root(|ctx| unsafe {
        let before = (*ctx).available();
        install(ctx);
        body(ctx, &guest);
        assert_eq!(callback(ctx).copied(), Some(Callback::Idle));
        assert!(!(*ctx).contained_active);
        (*ctx).contained = None;
        assert_eq!((*ctx).available(), before);
    });
}

fn exit_code(result: &Result<Option<Val>, End>) -> Option<u32> {
    match result {
        Err(End::Engine(error)) => error.downcast_ref::<Exit>().map(|exit| exit.0),
        _ => None,
    }
}

fn unreachable(result: &Result<Option<Val>, End>) -> bool {
    matches!(result, Err(End::Engine(error))
        if error.downcast_ref::<Trap>() == Some(&Trap::UnreachableCodeReached))
}

#[test]
fn rows_bind_each_scalar_lane_and_result() {
    with_instances(|ctx, guest| unsafe {
        let mut bound = Bound::new(ctx, guest, rows());
        SEEN.with_borrow_mut(Vec::clear);
        let nan64 = 0x7ff4_0000_0000_0001u64;
        let out = bound.call(
            ctx,
            "all",
            &[
                Val::I32(-5),
                Val::I32(0xffff_fff0u32 as i32),
                Val::I64(-7),
                Val::I64(-1),
                Val::F32(0x8000_0000),
                Val::F64(nan64),
            ],
        );
        // Narrow lanes zero-extend; a NaN reaches Hirsel canonical (FFI-14).
        let expected = [
            0xffff_fffb,
            0xffff_fff0,
            (-7i64) as u64,
            u64::MAX,
            0x8000_0000,
            0x7ff8_0000_0000_0000,
        ];
        assert_eq!(SEEN.with_borrow(Vec::clone), expected);
        assert!(matches!(out, Ok(Some(Val::I64(-6)))));
        let memory = bound
            .instance
            .get_memory(bound.store.as_mut().unwrap(), "memory")
            .unwrap();
        let mut stored = [0; 8];
        memory
            .read(bound.store.as_ref().unwrap(), 65528, &mut stored)
            .unwrap();
        assert_eq!(u64::from_le_bytes(stored), u64::MAX);
        let mut results = vec![];
        for name in ["r_i32", "r_u32", "r_u64", "r_f32", "r_f64"] {
            results.push(bound.call(ctx, name, &[]).unwrap().unwrap());
        }
        assert!(matches!(
            results[..],
            [
                Val::I32(-2147483647),
                Val::I32(-559038737),
                Val::I64(-2),
                Val::F32(0x7fc0_0000),
                Val::F64(bits),
            ] if bits == 1.5f64.to_bits()
        ));
        SEEN.with_borrow_mut(Vec::clear);
        MODE.set(Mode::Complete);
        assert!(matches!(bound.call(ctx, "unit", &[Val::I32(-1)]), Ok(None)));
        assert_eq!(SEEN.with_borrow(Vec::clone), [0xffff_ffff]);
    });
}

#[test]
fn guest_stops_end_the_entry_and_prior_cause_wins() {
    for mode in [
        Mode::Exit(7),
        Mode::Trap,
        Mode::ExitThenTrap,
        Mode::FailThenExit,
        Mode::FailOnly,
        Mode::Silent,
    ] {
        with_instances(|ctx, guest| unsafe {
            let mut bound = Bound::new(ctx, guest, rows());
            MODE.set(mode);
            let result = bound.call(ctx, "unit", &[Val::I32(1)]);
            let recorded = (*ctx).causes.iter().count();
            match mode {
                Mode::Exit(code) => assert_eq!(exit_code(&result), Some(code)),
                Mode::Trap => assert!(unreachable(&result)),
                Mode::ExitThenTrap => assert_eq!(exit_code(&result), Some(3)),
                Mode::FailThenExit | Mode::FailOnly => {
                    assert!(matches!(result, Err(End::Recorded)))
                }
                Mode::Silent => assert!(matches!(result, Err(End::Boundary(_)))),
                Mode::Complete => unreachable!(),
            }
            let failed = matches!(mode, Mode::FailThenExit | Mode::FailOnly);
            assert_eq!(recorded, usize::from(failed));
            MODE.set(Mode::Complete);
        });
    }
}

#[test]
fn guest_stops_outside_an_import_fail_as_a_boundary() {
    for installed in [false, true] {
        root(|ctx| unsafe {
            if installed {
                install(ctx);
            }
            assert_eq!(hirsel_core_contained_guest_exit(ctx, 4), 1);
            assert_eq!((*ctx).causes.iter().count(), 1);
            // The first cause stands; a later stop records nothing.
            assert_eq!(hirsel_core_contained_guest_trap(ctx), 1);
            assert_eq!((*ctx).causes.iter().count(), 1);
            assert_eq!(callback(ctx).copied(), installed.then_some(Callback::Idle));
            (*ctx).contained = None;
        });
    }
}

#[test]
#[ignore = "isolated allocation counter, invoked by the named parent"]
fn crossing_allocations_child() {
    with_instances(|ctx, guest| unsafe {
        let mut bound = Bound::new(ctx, guest, rows());
        MODE.set(Mode::Complete);
        SEEN.with_borrow_mut(|seen| seen.reserve(4096));
        let mut counts = Vec::new();
        for n in [0, 1, 64, 1024, 0, 1024] {
            SEEN.with_borrow_mut(Vec::clear);
            let params = [Val::I32(n)];
            let before = crate::measure::ALLOCS.load(Ordering::Relaxed);
            bound.call(ctx, "repeat", &params).unwrap();
            counts.push(crate::measure::ALLOCS.load(Ordering::Relaxed) - before);
        }
        // Past warm-up, an entry allocates the same at zero and 1024 crossings.
        assert!(
            counts[1..].iter().all(|&count| count == counts[4]),
            "{counts:?}"
        );
    });
    println!("crossings allocate nothing");
}

#[test]
fn crossing_allocations_are_constant() {
    let output = crate::tests::child()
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
