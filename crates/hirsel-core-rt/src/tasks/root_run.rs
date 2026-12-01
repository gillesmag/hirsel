//! Tests of the kernel module of the same name that run against the whole runtime.
use hirsel_rt_kernel::tasks::Context;
use hirsel_rt_kernel::tasks::continuations::{DirectoryRef, StandaloneDirectory};
use hirsel_rt_kernel::tasks::root_run::{RootBindings, RootRun, Turn};

use hirsel_rt_kernel::tasks::*;

#[test]
fn root_descriptor_is_bound_only_while_its_worker_owns_the_turn() {
    unsafe extern "C" fn body(context: *mut Context, out: *mut u8, _: *mut u8) -> u8 {
        // SAFETY: the dispatcher mounted the context and pins the word until return.
        unsafe { out.cast::<usize>().write((*context).events) };
        assert_eq!(unsafe { (*context).events }, super::current_task().addr());
        0
    }
    let mut context = hirsel_rt_kernel::context::new(4096);
    // SAFETY: the context and result stay live through the final turn.
    unsafe {
        let directory = std::pin::pin!(StandaloneDirectory::default());
        let spill =
            std::cell::UnsafeCell::new(hirsel_rt_kernel::tasks::root_run::RunSpill::default());
        let homes = RootHomes::new(0, size_of::<usize>()).unwrap();
        let mut bindings = RootBindings::new(DirectoryRef::standalone(directory.as_ref()), None);
        let (mut run, registration, first) = RootRun::begin(
            &mut bindings,
            &raw mut context,
            body,
            SchedulerProvider::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(context.events, 0, "an unclaimed run has no mounted Task");
        assert!(matches!(
            run.turn::<false>(
                &spill,
                &raw mut context,
                &homes,
                &mut bindings,
                Some(first),
                registration.waiter().clone()
            ),
            Turn::Done(Ok(0))
        ));
        assert_eq!(context.events, 0, "worker released its descriptor");
        drop(run);
        assert_ne!(homes.result().cast::<usize>().read(), 0);
    }
}
