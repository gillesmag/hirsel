//! CONC-15/17 through the emitters' entry points.
use super::bench::run;

/// A root and a helper exchange items, a client inside one; the helper ends
/// when its inbox closes, and every byte both admitted is refunded.
#[test]
fn units_lang_echo() {
    if hirsel_test_platform::process::run_isolated("units_lang::tests::units_lang_echo") {
        return;
    }
    let status = hirsel_rt_kernel::units::launch(1, 2, 0, 0, &|| {
        assert_eq!(run(64)[0], 64);
        0
    });
    assert_eq!(status, 0);
}

/// Run inside the directory law's single-worker pool. Each join completes
/// after that worker retires the helper and makes its slot available again.
pub(crate) fn check_published_port_reuse() {
    use super::*;
    use hirsel_rt_kernel::{
        Context, causes,
        tasks::{
            self, SchedulerProvider,
            layout::{TaskLayout, ValueLayout},
        },
        unit::{UnitKey, cross::Cross, current_key, ledger::PortRef, spawn::SpawnEntry},
    };
    use std::ptr;

    thread_local! {
        static OLD: std::cell::RefCell<Option<(UnitKey, PortRef)>> = const { std::cell::RefCell::new(None) };
    }

    unsafe extern "C" fn child(_: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
        // SAFETY: the child's guest turn owns its language Unit.
        let port = unsafe { unit() }.ctx.port.clone();
        let key = current_key();
        OLD.with_borrow_mut(|old| {
            if let Some((previous, published)) = old {
                assert_eq!(key.slot(), previous.slot());
                assert_eq!(key.generation(), previous.generation() + 1);
                assert!(!std::ptr::eq(&*port, &**published));
                published.request_cancel();
                assert!(!port.pending(), "late cancellation reached the reused slot");
            } else {
                *old = Some((key, port));
            }
        });
        0
    }

    unsafe extern "C" fn parent(context: *mut Context, _: *mut u8, _: *mut u8) -> u8 {
        let value = ValueLayout {
            bytes: 0,
            align: 1,
            logical: 0,
            clean: None,
        };
        let plain = Cross {
            bytes: 0,
            owners: ptr::null(),
            count: 0,
            at: 0,
            len: 0,
        };
        let entry = SpawnEntry {
            bridge: child,
            adapter: 0,
            layout: TaskLayout {
                input: value,
                result: value,
            },
            x: plain,
            r: plain,
        };
        let mut home = 0;
        // SAFETY: both helpers have empty input and result, and each join
        // consumes exactly the live handle returned by the preceding spawn.
        unsafe {
            for _ in 0..2 {
                let spawned = hirsel_core_spawn_unit(context, 0, 4096, &mut home, &entry, 0);
                assert!(!spawned.task.is_null());
                let joined = tasks::hirsel_core_join(context, spawned.task, &mut home, 0);
                assert_eq!((joined.kind, joined.status), (0, 0));
                OLD.with_borrow(|old| {
                    assert!(old.as_ref().unwrap().1.leads_to(&unit().ctx.port));
                });
            }
        }
        drop(OLD.take());
        0
    }

    let mut context = hirsel_rt_kernel::context::new(1 << 20);
    causes::task_start(&mut context).unwrap();
    let mut input = 0;
    let mut result = 0;
    // SAFETY: both empty homes live through this synchronous root call.
    let status = unsafe {
        tasks::run_root(
            &mut context,
            parent,
            &mut input,
            &mut result,
            0,
            0,
            SchedulerProvider::default(),
        )
    };
    assert_eq!(status, 0);
}
