//! A slot is the last external owner of A. Replace it after the task has
//! parked, then reclaim before the projected row is read again.
use super::*;
use hirsel_core_ids::launch::GrantKind;
use hirsel_rt_kernel::code;
use hirsel_rt_kernel::provider::{
    ABORT_DEADLINE, Outcome, Provider, Request, STEP_PENDING, Step, Wait,
};

struct Clock {
    loader: &'static Loader,
    slot: *mut u8,
    next: *mut u8,
    pc: usize,
    generation: [u8; 16],
    replaced: bool,
}

unsafe extern "C" fn ready(_: *mut u8, _: *mut Request, _: u64) -> Wait {
    Wait::default()
}

unsafe extern "C" fn issue(_: *mut u8, _: *mut Request, _: u64) -> Step {
    Step {
        kind: STEP_PENDING,
        deadline_ns: 1,
        ..Step::default()
    }
}

unsafe extern "C" fn resume(_: *mut u8, _: *mut Request, _: u64) -> Step {
    Step::default()
}

/// The scheduler ends the pending sleep at its deadline, while the task is parked.
unsafe extern "C" fn abort(state: *mut u8, _: *mut Request, _: u64, reason: u8) -> Outcome {
    if reason != ABORT_DEADLINE {
        return Outcome::CANCELLED;
    }
    // SAFETY: run_with_grants joins this worker before releasing Clock or the handles.
    let clock = unsafe { &mut *state.cast::<Clock>() };
    let mut version = 0;
    let status =
        unsafe { code::hirsel_core_code_activate(clock.slot, 1, clock.next, &mut version) };
    code::worker_park();
    let reclaimed = clock.loader.reclaim();
    let generation = clock.loader.resolve(clock.pc).map(|hit| hit.digest);
    if status != 0 || version != 2 {
        hirsel_rt_kernel::run_stop::stop_static(b"the slot did not activate B");
    }
    if reclaimed.is_err() {
        hirsel_rt_kernel::run_stop::stop_static(b"reclaim failed at park");
    }
    if generation != Some(clock.generation) {
        hirsel_rt_kernel::run_stop::stop_static(b"projected row lost its generation at park");
    }
    if hirsel_pack::runtime::current_thread_active_borrows() != 0 {
        hirsel_rt_kernel::run_stop::stop_static(b"dispatch did not promote its worker borrow");
    }
    clock.replaced = true;
    Outcome::default()
}

unsafe extern "C" fn deliver(_: *mut u8, _: *mut Request, out: Outcome) -> Outcome {
    out
}

pub(super) fn parked_image_row(backend: Backend) {
    let source = r#"
type Page { row: Inline[u64, 512] }
const PAGE: Page = Page(row: [73u64; 512])
fn row_of(p: Page) -> View[Inline[u64, 512]] in p { view p.row }
pub fn reader(c: Clock, i: u64) -> u64 waits {
    let row = row_of(PAGE)
    host.sleep_until(c, 1u64)
    row[i] + 1u64
}
"#;
    let a = compile_pack_module(source, &["reader"], backend);
    let b = compile_pack_module(&source.replace("73u64", "93u64"), &["reader"], backend);
    static POOL: OnceLock<&'static Loader> = OnceLock::new();
    let loader = *POOL.get_or_init(|| {
        hirsel_pack::start(hirsel_pack::config(
            0,
            Mask::PROVIDER,
            16 << 20,
            8 << 20,
            hirsel_compiler::DEFAULT_RETIRED_BYTES,
        ))
        .unwrap()
    });
    let pool = hirsel_pack::loader_handle(loader).unwrap();
    loader.admit_module(&a.bytes).unwrap();
    loader.admit_module(&b.bytes).unwrap();
    let a = a.load_raw(loader, "reader");
    let pc = a.entry();
    let b = b.load_raw(loader, "reader");
    let generation = loader.resolve(pc).unwrap().digest;
    assert_ne!(
        Some(generation),
        loader.resolve(b.entry()).map(|hit| hit.digest)
    );
    // SAFETY: A and B have the same PACK-15 reader signature. The dispatch
    // bracket owns its entry until it ends. Both Code handles and the slot
    // have a single final release after their last use.
    unsafe {
        let ca = code::hirsel_core_code_bind(a.descriptor() as *const u8);
        let cb = code::hirsel_core_code_bind(b.descriptor() as *const u8);
        let slot = code::hirsel_core_code_slot_new(pool);
        let mut version = 0;
        assert_eq!(
            code::hirsel_core_code_activate(slot, 0, ca, &mut version),
            0
        );
        code::hirsel_core_code_drop(ca);
        drop(a);
        let mut clock = Clock {
            loader,
            slot,
            next: cb,
            pc,
            generation,
            replaced: false,
        };
        let provider = Provider {
            state: (&raw mut clock).cast(),
            wait: ready,
            issue,
            resume,
            abort,
            deliver,
        };
        let grant = hirsel_rt_kernel::entry::Grant {
            kind: GrantKind::Clock as u8,
            provider: &provider,
            handle: 0,
            terminal: false,
        };
        let mut out = 0;
        let status = run_with_grants(1 << 20, &[grant], |ctx| {
            let mut token = 0;
            let entry = code::hirsel_core_code_dispatch_begin(slot, &mut token);
            assert_eq!(entry.addr(), pc);
            let reader: unsafe extern "C" fn(*mut Context, *mut u64, u64, u64) -> u8 =
                std::mem::transmute(entry);
            let clock = hirsel_rt_host::entry::hirsel_core_entry_grant(
                (*ctx).run,
                GrantKind::Clock as u8,
                0,
            );
            let status = reader(ctx, &mut out, clock, 511);
            code::hirsel_core_code_dispatch_end(token);
            status
        });
        assert!(
            clock.replaced,
            "{backend:?}: worker returned {status:?} before replacement"
        );
        assert_eq!((status, out), (Ok(0), 74), "{backend:?}");
        code::hirsel_core_code_drop(cb);
        code::hirsel_core_code_slot_drop(slot);
    }
    drop(b);
    loader.reclaim().unwrap();
    assert!(
        loader.resolve(pc).is_none(),
        "{backend:?}: A remained installed after return"
    );
}
