//! Selection at the scheduler's dispatch position.
#[cfg(feature = "record")]
use crate::tasks::State;
use crate::tasks::{Scheduler, Task};
use std::ptr;

impl Scheduler {
    pub(in crate::tasks) unsafe fn pop(&mut self) -> *mut Task {
        // SAFETY: only the idle scheduler manipulates the ready queues.
        unsafe {
            // The FIFO identity retains the old ready order, including the
            // deferred queue for pollers.
            self.runnable.advance();
            #[cfg(feature = "record")]
            if let Some(tape) = self.tape
                && tape.replaying()
                && tape.check().is_ok()
            {
                use hirsel_rt_kernel::recording::group::Turn;
                if let Turn::Dispatch(id) = tape.turn() {
                    let selected = if tape.fifo() {
                        self.runnable.first()
                    } else {
                        self.recorded_task(id)
                    };
                    if selected.as_ref().is_some_and(|task| {
                        task.state == State::Ready
                            && task.running.group.is_some_and(|owner| owner.task == id)
                    }) {
                        tape.consume_input();
                        return self.runnable.remove(selected);
                    }
                    tape.fail();
                } else if !self.runnable.first().is_null() {
                    tape.fail();
                }
            }
            if self.runnable.first().is_null() {
                return ptr::null_mut();
            }
            #[cfg(feature = "testing")]
            if crate::units::observe::sample_depth() {
                crate::units::observe::depth(self.runnable.depth());
            }
            #[cfg(any(test, feature = "testing"))]
            if let Some(script) = self.script.clone() {
                let selected = self.scripted_task(&script);
                return self.runnable.remove(selected);
            }
            if let Some(chooser) = self.test_chooser.as_mut() {
                return self.runnable.choose(chooser);
            }
            self.runnable.remove(self.runnable.first())
        }
    }

    #[cfg(any(test, feature = "testing"))]
    unsafe fn scripted_task(
        &mut self,
        script: &hirsel_rt_kernel::schedule_script::ScheduleScript,
    ) -> *mut Task {
        // SAFETY: pop holds the dispatcher and head is ready.
        unsafe {
            #[cfg(feature = "record")]
            if let Some(group) = (*self.runnable.first()).running.group {
                if group.replaying() || group.fifo() {
                    return self.runnable.first();
                }
                let live = self.live_recorded_tasks();
                let runnable: Vec<_> = live
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &(_, task))| {
                        ((*task).state == State::Ready).then_some(index)
                    })
                    .collect();
                return live[script.choose_task(0, live.len(), &runnable)].1;
            }

            let mut runnable = Vec::new();
            let mut task = self.runnable.first();
            while !task.is_null() {
                #[cfg(feature = "record")]
                let untaped = (*task).running.group.is_none();
                #[cfg(not(feature = "record"))]
                let untaped = true;
                if untaped {
                    runnable.push(task);
                }
                task = (*task).ready;
            }
            let indices: Vec<_> = (0..runnable.len()).collect();
            let selected = script.choose_task(
                hirsel_rt_kernel::schedule_script::UNTAPED,
                runnable.len(),
                &indices,
            );
            runnable[selected]
        }
    }
}
