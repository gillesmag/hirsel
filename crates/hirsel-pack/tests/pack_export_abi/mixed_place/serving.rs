use super::*;
use hirsel_code::RawCode;
use hirsel_pack::packed_place::{
    PackedError, PackedImage, PackedPlace, PackedSlot, RunnerCall, RunnerOperands, WriteOperands,
};
use hirsel_rt_kernel::run_stop::ContainedWorker;
use std::ffi::c_void;

pub(super) fn caller_entry(loader: &Loader, bytes: &[u8], name: &str) -> RawCode {
    let module = Module::parse(bytes).unwrap();
    let entry = module
        .entries()
        .find(|entry| {
            let descriptor = module.descriptor(entry).unwrap().unwrap();
            let source =
                hirsel_core_driver::ExportSelection::from_descriptor(descriptor.identity).unwrap();
            source.definition.0.name == name
        })
        .unwrap();
    loader
        .load_entry_raw(bytes, &entry.identity, &entry.signature, entry.waits, true)
        .unwrap()
}

pub(super) fn checked_schema(probe: &RawCode) -> (Vec<u8>, [u8; 32]) {
    type Read = unsafe extern "C" fn(*mut Context, *mut u64, bool, u64) -> u8;
    let read: Read = unsafe { std::mem::transmute(probe.entry()) };
    let mut parts = Vec::new();
    assert_eq!(
        run_in_worker(16 << 20, |ctx| {
            for revision in [false, true] {
                let mut word = 0;
                let status = unsafe { read(ctx, &mut word, revision, 0) };
                if status != 0 {
                    return status;
                }
                let mut bytes = Vec::new();
                for at in 1..=word {
                    let status = unsafe { read(ctx, &mut word, revision, at) };
                    if status != 0 {
                        return status;
                    }
                    bytes.push(u8::try_from(word).unwrap());
                }
                parts.push(bytes);
            }
            0
        }),
        Ok(0)
    );
    let revision = parts.pop().unwrap().try_into().unwrap();
    (parts.pop().unwrap(), revision)
}

struct ProbeState<'call, 'place> {
    call: &'call mut RunnerCall<'place>,
    error: Option<PackedError>,
    invoked: bool,
}

unsafe fn apply(
    ctx: *mut Context,
    out: *mut c_void,
    binding: usize,
    operands: RunnerOperands,
) -> u8 {
    // SAFETY: the fixture can only echo this synchronous host borrow. Both it
    // and the generation pin live on the host stack across a worker stop.
    let state = unsafe { &mut *(binding as *mut ProbeState<'_, '_>) };
    state.invoked = true;
    match unsafe { state.call.invoke(ctx, out, operands) } {
        Ok(()) => 0,
        Err(error) => {
            let status = if let PackedError::Adapter(status) = error {
                status
            } else {
                1
            };
            state.error = Some(error);
            status
        }
    }
}

unsafe extern "C" fn compute(
    ctx: *mut Context,
    out: *mut c_void,
    binding: usize,
    arguments: *const c_void,
) -> u8 {
    unsafe { apply(ctx, out, binding, RunnerOperands::Compute { arguments }) }
}

unsafe extern "C" fn granted(
    ctx: *mut Context,
    out: *mut c_void,
    binding: usize,
    job: *mut c_void,
) -> u8 {
    unsafe { apply(ctx, out, binding, RunnerOperands::Granted { job }) }
}

macro_rules! write_probe {
    ($name:ident, $operation:ident) => {
        unsafe extern "C" fn $name(
            ctx: *mut Context,
            out: *mut c_void,
            binding: usize,
            draft: *mut c_void,
            indexes: *const c_void,
            call: *const c_void,
        ) -> u8 {
            unsafe {
                apply(
                    ctx,
                    out,
                    binding,
                    RunnerOperands::$operation(WriteOperands {
                        draft,
                        indexes,
                        call,
                    }),
                )
            }
        }
    };
}

write_probe!(local, TransactLocal);
write_probe!(serve, TransactServe);
write_probe!(resume, TransactResume);
write_probe!(trigger, TransactTrigger);
write_probe!(attempt, TransactAttempt);
write_probe!(fenced, FencedAttempt);

unsafe extern "C" fn query(
    ctx: *mut Context,
    out: *mut c_void,
    binding: usize,
    call: *const c_void,
) -> u8 {
    let state = unsafe { &*(binding as *const ProbeState<'_, '_>) };
    let declarations = state.call.query_declarations().expect("checked-out query");
    unsafe {
        apply(
            ctx,
            out,
            binding,
            RunnerOperands::Query { declarations, call },
        )
    }
}

fn os_provider() -> hirsel_core_rt::os::OsProvider {
    let null_fd = || std::fs::File::open("/dev/null").unwrap().into();
    hirsel_core_rt::os::OsProvider::new(null_fd(), null_fd())
}

fn store_grants(
    provider: &hirsel_rt_kernel::provider::Provider,
) -> [hirsel_rt_kernel::entry::Grant; 2] {
    [hirsel_core_rt::entry::CLOCK, hirsel_core_rt::entry::RANDOM].map(|kind| {
        hirsel_rt_kernel::entry::Grant {
            kind,
            provider,
            handle: 0,
            terminal: false,
        }
    })
}

struct FactoryGrants {
    os: hirsel_core_rt::os::OsProvider,
    provider: Option<hirsel_rt_kernel::provider::Provider>,
    grants: Option<[hirsel_rt_kernel::entry::Grant; 2]>,
    words: [u64; 3],
}

// SAFETY: the fixture initializes pointers only after admission has boxed the
// owner. The worker may use these grants through the final helper's retirement.
unsafe impl Send for FactoryGrants {}

impl FactoryGrants {
    fn config(&mut self) -> hirsel_rt_kernel::process::Config {
        let provider = self.provider.insert(self.os.provider());
        let grants = self.grants.insert(store_grants(provider));
        hirsel_rt_kernel::process::Config {
            root_limit: 128 << 20,
            args: std::ptr::null(),
            args_len: 0,
            grants: self.words.as_ptr(),
            grants_len: self.words.len(),
            provider: std::ptr::null(),
            state: std::ptr::null_mut(),
            diagnostic: report,
            describe: None,
            scheduler: Default::default(),
            stop_fd: 2,
            capabilities: grants.as_ptr(),
            capabilities_len: grants.len(),
            close_grants: None,
            launch: std::ptr::null(),
            describe_output: None,
        }
    }
}

pub(super) fn exercise_factory(
    pool: &hirsel_rt_kernel::units::HostPool,
    loader: &Loader,
    image: &PackedImage,
) {
    ContainedWorker::scope(|runtime| {
        let slot = PackedSlot::new(loader).unwrap();
        let staged = slot.stage(runtime, 0, image, 64 << 20, 262144).unwrap();
        let place = staged.publish(runtime).unwrap();
        let (ended, receive) = std::sync::mpsc::channel();
        let grants = FactoryGrants {
            os: os_provider(),
            provider: None,
            grants: None,
            words: [0, 1, 2],
        };
        // SAFETY: the checked factory takes Args, Clock and Random; its boxed
        // grant backing lives through retirement of every Unit.
        unsafe {
            place.serve(
                &mut loader.worker(),
                pool,
                grants,
                FactoryGrants::config,
                move |result| {
                    ended.send(result).unwrap();
                },
            )
        }
        .unwrap();
        let result = receive.recv().unwrap();
        assert_eq!(
            result,
            Ok(71),
            "package factory must open and close the Store"
        );
    })
    .unwrap();
}

pub(super) fn served(
    runtime: &mut ContainedWorker,
    worker: &mut hirsel_code::Worker,
    place: &mut PackedPlace,
    registration: (BindingOperation, usize),
    probe: &RawCode,
    input: u64,
    pool: u64,
) -> Result<i64, PackedError> {
    use RegistrationKind::*;
    let (operation, ordinal) = registration;
    let kind = operation.kind();
    let key = place
        .entries()
        .iter()
        .filter(|entry| entry.candidate.operation.kind() == kind)
        .nth(ordinal)
        .unwrap()
        .key
        .clone();
    place.with_entry(worker, kind, &key, |call| {
        let thunk = match operation {
            BindingOperation::Compute => compute as *const (),
            BindingOperation::Granted => granted as *const (),
            BindingOperation::TransactLocal => local as *const (),
            BindingOperation::TransactServe => serve as *const (),
            BindingOperation::TransactResume => resume as *const (),
            BindingOperation::TransactTrigger => trigger as *const (),
            BindingOperation::TransactAttempt => attempt as *const (),
            BindingOperation::FencedAttempt => fenced as *const (),
            BindingOperation::Query => query as *const (),
        };
        let descriptor = ObserverDescriptor::new(thunk.addr());
        let code = (&raw const *descriptor).addr() | 1;
        let mut os = os_provider();
        let provider = os.provider();
        let grants = store_grants(&provider);
        let mut out = 0;
        let limit = if kind == Granted {
            call.entry().bytes
        } else {
            128 << 20
        };
        let execution = call.execution();
        let mut state = ProbeState {
            call,
            invoked: false,
            error: None,
        };
        let binding = (&raw mut state).addr();
        let status = configured_worker(
            limit,
            &grants,
            |ctx| unsafe {
                type Plain =
                    unsafe extern "C" fn(*mut Context, *mut i64, usize, *const usize) -> u8;
                type Grant =
                    unsafe extern "C" fn(*mut Context, *mut i64, usize, *const usize, u64) -> u8;
                type Store = unsafe extern "C" fn(
                    *mut Context,
                    *mut i64,
                    usize,
                    *const usize,
                    u64,
                    u64,
                ) -> u8;
                type Read = unsafe extern "C" fn(
                    *mut Context,
                    *mut i64,
                    usize,
                    *const usize,
                    u64,
                    u64,
                    u64,
                    u64,
                ) -> u8;
                match kind {
                    Compute => std::mem::transmute::<usize, Plain>(probe.entry())(
                        ctx, &mut out, binding, &code,
                    ),
                    Granted => std::mem::transmute::<usize, Grant>(probe.entry())(
                        ctx, &mut out, binding, &code, pool,
                    ),
                    Transact | FencedAttempt => std::mem::transmute::<usize, Store>(probe.entry())(
                        ctx, &mut out, binding, &code, 1, 2,
                    ),
                    Query => std::mem::transmute::<usize, Read>(probe.entry())(
                        ctx, &mut out, binding, &code, 1, 2, input, pool,
                    ),
                }
            },
            |cfg, entry| unsafe { runtime.run(execution, cfg, entry) },
        )
        .map_err(|end| PackedError::Worker(hirsel_pack::RunError::Ended(end)))?;
        if let Some(error) = state.error {
            return Err(error);
        }
        assert!(
            state.invoked,
            "{kind:?} skipped packed dispatch (status {status})"
        );
        assert_eq!(status, 0, "{kind:?} did not return its result");
        Ok(out)
    })
}

pub(super) struct Probes {
    compute: RawCode,
    granted: RawCode,
    local: RawCode,
    durable: RawCode,
    trigger: RawCode,
    attempt: RawCode,
    fenced: RawCode,
    query: RawCode,
}

impl Probes {
    pub(super) fn load(loader: &Loader, module: &[u8]) -> Self {
        let entry = |name| caller_entry(loader, module, name);
        Self {
            compute: entry("exercise_compute"),
            granted: entry("exercise_granted"),
            local: entry("exercise_transact"),
            durable: entry("exercise_durable_body"),
            trigger: entry("exercise_trigger"),
            attempt: entry("exercise_transact_attempt"),
            fenced: entry("exercise_fenced"),
            query: entry("exercise_query"),
        }
    }
}

fn exercise_budget(
    runtime: &mut ContainedWorker,
    worker: &mut hirsel_code::Worker,
    place: &mut PackedPlace,
    probes: &Probes,
    large: bool,
    pool: u64,
) {
    use BindingOperation::*;
    let reply = if large { 931 } else { -733 };
    for (probe, operation, ordinal, input, expected) in [
        (&probes.compute, Compute, 0, 7, 7),
        (&probes.granted, Granted, 0, 7, 7),
        (&probes.local, TransactLocal, 0, 7, reply),
        (&probes.durable, TransactServe, 0, 7, reply),
        (&probes.durable, TransactResume, 0, 7, reply),
        (&probes.trigger, TransactTrigger, 0, 7, reply),
        (&probes.attempt, TransactAttempt, 0, 7, reply),
        (
            &probes.fenced,
            FencedAttempt,
            0,
            7,
            if large { 931 } else { 733 },
        ),
        (&probes.query, Query, 0, 7, if large { 0 } else { 7 }),
        (&probes.query, Query, 0, 8, if large { 8 } else { 0 }),
        (&probes.query, Query, 1, 9, 109),
    ] {
        assert_eq!(
            served(
                runtime,
                worker,
                place,
                (operation, ordinal),
                probe,
                input,
                pool
            ),
            Ok(expected),
            "{operation:?}, large={large}, input={input}"
        );
    }
}

pub(super) fn exercise_checkout(
    loader: &Loader,
    slot: &PackedSlot,
    image: &PackedImage,
    probes: &Probes,
) {
    ContainedWorker::scope(|runtime| {
        let mut worker = loader.worker();
        let pool = hirsel_pack::loader_handle(loader).unwrap();
        let initial = slot.stage(runtime, 0, image, 64 << 20, 262144).unwrap();
        let mut small = initial.publish(runtime).unwrap();
        let head = small.head_checkout();
        let other = PackedSlot::new(loader).unwrap();
        assert_eq!(
            other
                .stage_replacement(runtime, &head, image, 64 << 20, 262144)
                .err(),
            Some(PackedError::Entry(hirsel_code::Refusal::Mismatch(
                "resident head slot"
            )))
        );
        let refused = slot
            .stage_replacement(runtime, &head, image, 64 << 20, 16 << 20)
            .err();
        assert_eq!(
            refused,
            Some(PackedError::Activation(
                hirsel_pack::ActivationError::Refused(
                    hirsel_pack::RegisterRefusal::AlreadyRegistered
                )
            ))
        );
        let staged = slot
            .stage_replacement(runtime, &head, image, 64 << 20, 4194304)
            .unwrap();
        let competing = slot
            .stage(runtime, small.version(), image, 64 << 20, 262144)
            .unwrap();
        exercise_budget(runtime, &mut worker, &mut small, probes, false, pool);
        let mut large = staged.publish(runtime).unwrap();
        assert!(std::ptr::eq(small.execution(), large.execution()));
        assert_eq!(
            competing.publish(runtime).err(),
            Some(PackedError::Slot(hirsel_code::Stop::Stale(large.version())))
        );
        assert_eq!(
            served(
                runtime,
                &mut worker,
                &mut small,
                (BindingOperation::Compute, 0),
                &probes.compute,
                7,
                pool
            ),
            Err(PackedError::Entry(hirsel_code::Refusal::NoEntry))
        );
        exercise_budget(runtime, &mut worker, &mut large, probes, true, pool);
        small.retire(runtime).unwrap();
        large.retire(runtime).unwrap();
    })
    .unwrap();
}
