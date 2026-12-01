//! A failed task whose handle is dropped unjoined prints its cause once to the
//! run's stop log; joined failures, successes and drop-cancelled tasks stay quiet.
use crate::tasks_tests::{layout, run, value};
use hirsel_rt_kernel::{Context, abi::*, channel::*, object_abi::*, tasks::layout::Body, tasks::*};
use std::ptr;

#[test]
#[ignore = "invoked in a subprocess by a_dropped_failed_task_prints_its_cause_once"]
fn dropped_failure_child() {
    // The 8056 shape: the task's allocation exceeds its byte grant.
    unsafe extern "C" fn over_grant(context: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
        // SAFETY: the child owns its context and unused primary cell.
        unsafe {
            let refused = hirsel_core_alloc(context, ptr::null_mut(), 64, 8, 4096, false, 0);
            assert!(refused.pointer.is_null());
            let c = refused.capacity;
            hirsel_core_raise_capacity(context, 55, c.requested, c.available);
        }
        1
    }
    // Waits until the drop's cancel ends it: its failure is the drop's own.
    unsafe extern "C" fn wait(context: *mut Context, _: *mut u8, input: *mut u8) -> u8 {
        // SAFETY: the child uniquely owns its receiver.
        unsafe {
            let rx = input.cast::<*mut Channel>().read();
            let mut n = 0u64;
            let got = hirsel_core_receive(context, rx, (&mut n as *mut u64).cast(), 31);
            assert_eq!(got.status, 1);
            hirsel_core_receiver_drop(context, rx);
        }
        1
    }
    unsafe extern "C" fn succeed(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
        0
    }
    unsafe extern "C" fn root(context: *mut Context, result: *mut u8, _: *mut u8) -> u8 {
        // SAFETY: root owns every handle; each is joined or dropped once.
        unsafe {
            let spawn = |body: Body, site| {
                let h = hirsel_core_spawn(
                    context,
                    0,
                    64,
                    ptr::null_mut(),
                    body,
                    layout::<(), ()>(0),
                    site,
                );
                assert!(!h.task.is_null());
                h.task
            };
            assert_eq!(hirsel_core_task_drop(context, spawn(over_grant, 77)), 0);
            let joined = hirsel_core_join(context, spawn(over_grant, 78), ptr::null_mut(), 0);
            assert_eq!((joined.kind, joined.status), (1, 0));
            hirsel_core_causes_drop(joined.causes);
            assert_eq!(hirsel_core_task_drop(context, spawn(succeed, 79)), 0);
            let c = hirsel_core_channel_new(context, 1, value::<u64>(8), 1);
            let mut rx = c.receiver;
            let input = (&mut rx as *mut *mut Channel).cast();
            let waiting = hirsel_core_spawn(
                context,
                0,
                64,
                input,
                wait,
                layout::<*mut Channel, ()>(0),
                80,
            );
            assert!(!waiting.task.is_null());
            assert_eq!(hirsel_core_check_cancel(context, 0), 0);
            assert_eq!(hirsel_core_task_drop(context, waiting.task), 0);
            hirsel_core_sender_drop(c.sender);
            result.cast::<u64>().write(1);
        }
        0
    }
    hirsel_rt_kernel::tasks::dropped::install(crate::abi_sites::format_dropped);
    assert_eq!(run(root, ()).0, 1);
}
#[test]
fn a_dropped_failed_task_prints_its_cause_once() {
    let out = crate::test_process::command()
        .args([
            "--exact",
            "tasks_drop_tests::dropped_failure_child",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        "dropped task spawned at 77 failed: Capacity(requested: 4096, available: 64) at 55\n"
    );
}
