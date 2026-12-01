use super::*;
use hirsel_rt_host::secret::{self, Made, Origin};
use hirsel_rt_kernel::funding::charge::Charge;

const IMMEDIATE: Provider = Provider {
    state: ptr::null_mut(),
    wait: hirsel_rt_host::provider::immediate::wait,
    issue: write,
    resume: hirsel_rt_host::provider::immediate::resume,
    abort: hirsel_rt_host::provider::immediate::abort,
    deliver: hirsel_rt_host::provider::deliver,
};

unsafe fn seal(context: *mut Context) -> Origin {
    // SAFETY: the fixture pins its context and registry for this seal and drop.
    unsafe {
        let policy = hirsel_core_net::SecretPolicy::parse("sframe_import(send,4,2)").unwrap();
        let charge = Charge::new((*context).current.payer(), 0);
        let sealed = secret::store_sealed(context, policy, None, charge, None);
        let origin = secret::resolve(context, sealed.value).origin;
        secret::hirsel_core_secret_drop(context, sealed.value);
        origin
    }
}

struct Callback {
    context: *mut Context,
    made: Option<Origin>,
}

unsafe extern "C" fn issue(_: *mut u8, _: *mut Request, token: u64) -> Step {
    hirsel_core_ready(token);
    pending()
}

unsafe extern "C" fn resume(state: *mut u8, _: *mut Request, _: u64) -> Step {
    assert!(!hirsel_rt_kernel::tasks::in_task());
    // SAFETY: the synchronous provider callback borrows the pinned context.
    unsafe {
        let callback = &mut *state.cast::<Callback>();
        callback.made = Some(seal(callback.context));
    }
    done(Outcome::default())
}

unsafe extern "C" fn write(_: *mut u8, request: *mut Request, _: u64) -> Step {
    // SAFETY: the caller pins this request through issue.
    let written = unsafe { (*request).buffer.len as u64 };
    done(Outcome {
        written,
        ..Outcome::default()
    })
}

#[test]
fn provider_callback_uses_the_next_seal_designation() {
    let mut store = Store::default();
    for mode in [Mode::Record, Mode::Replay] {
        let mut designations = None;
        crate::tape::tests::in_task(mode == Mode::Record, &mut |context| {
            // SAFETY: the fixture pins its context and tapes until the unit finishes.
            unsafe {
                let (tape, _) = Tape::open(
                    REVISION,
                    store.dir(),
                    b"t",
                    mode,
                    &header(REVISION),
                    &expect(),
                )
                .unwrap();
                let first = seal(context);
                let sink = IMMEDIATE;
                let (sink, output) = tape
                    .on_tape(hirsel_rt_host::entry::STDOUT, (sink, 0))
                    .unwrap();
                let mut callback = Callback {
                    context,
                    made: None,
                };
                let provider = Provider {
                    state: (&raw mut callback).cast(),
                    issue,
                    resume,
                    ..IMMEDIATE
                };
                let mut operation = request(SLEEP_UNTIL, 0, 0, &[], empty_buffer());
                hirsel_rt_host::provider::drive(context, &provider, &mut operation, None);
                let second = callback.made.unwrap();
                let mut bytes = Vec::new();
                first.put(&mut bytes);
                second.put(&mut bytes);
                let buffer = Buffer {
                    data: bytes.as_mut_ptr(),
                    len: bytes.len(),
                    capacity: bytes.len(),
                };
                let mut check = request(STDOUT, 0, output, &[], buffer);
                hirsel_rt_host::provider::drive(context, &sink, &mut check, None);
                tape.end(&ending()).unwrap();
                designations = Some((first, second));
            }
        });
        let (first, second) = designations.unwrap();
        assert!(matches!(
            first,
            Origin {
                stream: 0,
                made: Made::Sealed(0)
            }
        ));
        assert!(matches!(
            second,
            Origin {
                stream: 0,
                made: Made::Sealed(1)
            }
        ));
    }
}
