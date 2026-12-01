use super::*;
use hirsel_rt_kernel::tasks::continuations::{DirectoryRef, StandaloneDirectory};
use hirsel_rt_kernel::tasks::root_run::RootRun;
use hirsel_rt_kernel::tasks::root_run::Turn;

/// A stack-free port wait, then a provider that readies its token inside issue.
pub(crate) fn issue_after_port_wait() -> u8 {
    use hirsel_rt_kernel::unit::{cross::Cross, ledger::UnitCtx};
    use hirsel_rt_kernel::units_lang::{
        ClientH, InboxH, hirsel_core_conn_new, hirsel_core_conn_receive_rec, hirsel_core_inbox_drop,
    };

    struct Input {
        word: u64,
        inbox: *mut InboxH,
        client: *mut ClientH,
    }
    fn issue(_: &mut Rec, _: u64, token: u64, _: usize) -> Step {
        hirsel_core_ready(token);
        pending(0)
    }
    unsafe extern "C" fn guest(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: the run pins Input across both turns and owns the inbox.
        unsafe {
            let input = &mut *input.cast::<Input>();
            if input.inbox.is_null() {
                let scalar = Cross {
                    bytes: 8,
                    owners: ptr::null(),
                    count: 0,
                    at: 0,
                    len: 8,
                };
                let conn = hirsel_core_conn_new(context, 1, 8, &scalar, 8, 0);
                assert!(!conn.inbox.is_null());
                input.inbox = conn.inbox;
                input.client = conn.client;
            }
            let mut value = 0u64;
            let result = hirsel_core_conn_receive_rec(
                context,
                &mut input.word,
                input.inbox,
                (&raw mut value).cast(),
                0,
            );
            if input.word != 0 {
                return 0;
            }
            assert_eq!(result.code_and_requested, 1, "last client closed the inbox");
            hirsel_core_inbox_drop(context, input.inbox);
            let mut rec = Rec::new(ready, issue, resume_done);
            let result = hirsel_core_host(context, &rec.provider(), &mut request(READ, 1));
            assert_eq!((result.status, result.value), (0, 42));
            assert_eq!(rec.count(1, Cb::Resume), 1);
            assert_eq!(rec.count(1, Cb::Deliver), 1);
        }
        0
    }
    let mut context = context::new(1 << 20);
    causes::task_start(&mut context).unwrap();
    let homes = RootHomes::new(size_of::<Input>(), 0).unwrap();
    let input = homes.input().cast::<Input>();
    let directory = std::pin::pin!(StandaloneDirectory::default());
    let spill = std::cell::UnsafeCell::new(hirsel_rt_kernel::tasks::root_run::RunSpill::default());
    // SAFETY: this worker owns both turns. The directory, input and context
    // remain live until the final turn has consumed the inbox and the operation.
    unsafe {
        input.write(Input {
            word: 0,
            inbox: ptr::null_mut(),
            client: ptr::null_mut(),
        });
        let mut bindings = hirsel_rt_kernel::tasks::root_run::RootBindings::new(
            DirectoryRef::standalone(directory.as_ref()),
            None,
        );
        let (mut run, registration, first) = RootRun::begin(
            &mut bindings,
            &mut context,
            guest,
            SchedulerProvider::default(),
            Default::default(),
        )
        .unwrap();
        assert!(matches!(
            run.turn::<true>(
                &spill,
                &mut context,
                &homes,
                &mut bindings,
                Some(first),
                registration.waiter().clone()
            ),
            Turn::Parked(None)
        ));
        let unknown = u64::MAX - 1;
        hirsel_core_ready(unknown);
        assert!(
            !registration.waiter().take(unknown),
            "port-only waiter received a provider broadcast"
        );
        UnitCtx::unfunded().drop_client(ClientH::take((*input).client));
        let Turn::Done(result) = run.turn::<true>(
            &spill,
            &mut context,
            &homes,
            &mut bindings,
            None,
            registration.waiter().clone(),
        ) else {
            panic!("provider did not deliver on the resumed turn")
        };
        result.unwrap()
    }
}
