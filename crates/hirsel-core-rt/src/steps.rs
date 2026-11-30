//! Tests of the kernel module of the same name that run against the whole runtime.
use hirsel_rt_kernel::steps::end;
use hirsel_rt_kernel::steps::grant;
use hirsel_rt_kernel::steps::settle;
use hirsel_rt_kernel::steps::share;
use hirsel_rt_kernel::steps::suspend;

use hirsel_rt_kernel::steps::*;

use hirsel_rt_kernel::context;

#[cfg(feature = "testing")]
use hirsel_rt_kernel::steps::Observation;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_spawn_refunds_only_after_the_last_participant() {
        let mut parent = context::new(4096);
        let mut child = context::new(4096);
        // SAFETY: each charged step runs with exclusive access to its task.
        unsafe {
            assert!(hirsel_core_step_enter(&mut parent, 100));
            assert!(take_many(&mut parent, 7, 1));
            assert!(hirsel_core_step_enter(&mut parent, 60));
            assert!(take_many(&mut parent, 9, 2));
            let id = parent.step_bounds.last().unwrap().id();
            share(&mut child, &mut parent);
            assert!(hirsel_rt_kernel::steps::is_active(&child, id));
            suspend(&mut parent);
            assert!(take_many(&mut child, 11, 3));
            suspend(&mut child);
            leave(&mut parent);
            assert_eq!(remaining(&parent), Some(33));
            let (donor, half) = grant(&mut child).unwrap();
            assert_eq!(half, 20);
            end(&mut child);
            assert_eq!(remaining(&parent), Some(33));
            settle(donor, half - 3);
            assert_eq!(remaining(&parent), Some(70));
        }
    }

    /// A caught `OutOfTime` names its account by id, so two accounts that are
    /// ever open in one process never share one, whichever tasks opened them and
    /// however many ranges those tasks went through.
    #[test]
    fn accounts_opened_by_concurrent_tasks_have_distinct_ids() {
        let per_task = 2 * hirsel_rt_kernel::steps::ID_RANGE as usize + 3;
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                std::thread::spawn(move || {
                    let mut context = context::new(1 << 16);
                    (0..per_task)
                        .map(|_| {
                            // SAFETY: this thread owns the context.
                            unsafe {
                                assert!(hirsel_core_step_enter(&mut context, 1));
                                let id = context.step_bounds.last().unwrap().id();
                                hirsel_core_step_leave(&mut context);
                                id
                            }
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut ids: Vec<u64> = tasks
            .into_iter()
            .flat_map(|task| task.join().unwrap())
            .collect();
        assert!(ids.iter().all(|id| *id != 0));
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4 * per_task);
    }
}
