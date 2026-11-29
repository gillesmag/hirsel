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
            if self.head.is_null() {
                self.head = std::mem::replace(&mut self.deferred, ptr::null_mut());
                self.tail = std::mem::replace(&mut self.deferred_tail, ptr::null_mut());
            }
            #[cfg(feature = "record")]
            if let Some(tape) = self.tape
                && tape.replaying()
                && tape.check().is_ok()
            {
                use crate::tape::schedule::Turn;
                if let Turn::Dispatch(id) = tape.turn() {
                    let selected = if tape.fifo() {
                        self.head
                    } else {
                        self.recorded_task(id)
                    };
                    if selected.as_ref().is_some_and(|task| {
                        task.state == State::Ready
                            && task.group.is_some_and(|owner| owner.task == id)
                    }) {
                        tape.consume_input();
                        return self.unlink_ready(selected);
                    }
                    tape.fail();
                } else if !self.head.is_null() {
                    tape.fail();
                }
            }
            if self.head.is_null() {
                return ptr::null_mut();
            }
            #[cfg(feature = "testing")]
            if crate::units::observe::sample_depth() {
                let mut depth = 0;
                for mut next in [self.head, self.deferred] {
                    while !next.is_null() {
                        depth += 1;
                        next = (*next).ready;
                    }
                }
                crate::units::observe::depth(depth);
            }
            #[cfg(any(test, feature = "testing"))]
            if let Some(script) = self.script.clone() {
                let selected = self.scripted_task(&script);
                return self.unlink_ready(selected);
            }
            self.unlink_ready(self.head)
        }
    }

    #[cfg(any(test, feature = "testing"))]
    unsafe fn scripted_task(
        &mut self,
        script: &crate::schedule_script::ScheduleScript,
    ) -> *mut Task {
        // SAFETY: pop holds the dispatcher and head is ready.
        unsafe {
            #[cfg(feature = "record")]
            if let Some(group) = (*self.head).group {
                if group.replaying() || group.fifo() {
                    return self.head;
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
            let mut task = self.head;
            while !task.is_null() {
                #[cfg(feature = "record")]
                let untaped = (*task).group.is_none();
                #[cfg(not(feature = "record"))]
                let untaped = true;
                if untaped {
                    runnable.push(task);
                }
                task = (*task).ready;
            }
            let indices: Vec<_> = (0..runnable.len()).collect();
            let selected =
                script.choose_task(crate::schedule_script::UNTAPED, runnable.len(), &indices);
            runnable[selected]
        }
    }
}
