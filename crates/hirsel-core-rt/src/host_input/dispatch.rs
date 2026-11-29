//! Selection at the scheduler's dispatch position.
#[cfg(feature = "record")]
use crate::tasks::State;
use crate::tasks::{Scheduler, Task};
use hirsel_core_ids::launch::TEST_SCHEDULE_ENV;
use hirsel_core_net::SplitMix64;
use std::ptr;

// Tasks that become ready mid-round append to the queue for the next round.
pub(in crate::tasks) struct TestChooser {
    draw: SplitMix64,
    remaining: usize,
}

impl TestChooser {
    pub(in crate::tasks) fn from_launch() -> Option<Self> {
        let seed = std::env::var(TEST_SCHEDULE_ENV).ok()?.parse().ok()?;
        Some(Self {
            // "hirselT1" is the v1 test scheduler's SplitMix stream.
            draw: SplitMix64::new(seed, u64::from_be_bytes(*b"hirselT1")),
            remaining: 0,
        })
    }

    fn next(&mut self) -> usize {
        let index = if self.remaining == 1 {
            0
        } else {
            self.draw.choose(self.remaining)
        };
        self.remaining -= 1;
        index
    }
}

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
                use hirsel_rt_kernel::recording::group::Turn;
                if let Turn::Dispatch(id) = tape.turn() {
                    let selected = if tape.fifo() {
                        self.head
                    } else {
                        self.recorded_task(id)
                    };
                    if selected.as_ref().is_some_and(|task| {
                        task.state == State::Ready
                            && task.running.group.is_some_and(|owner| owner.task == id)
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
            if let Some(chooser) = self.test_chooser.as_mut() {
                if chooser.remaining == 0 {
                    if !self.deferred.is_null() {
                        (*self.tail).ready = std::mem::replace(&mut self.deferred, ptr::null_mut());
                        self.tail = std::mem::replace(&mut self.deferred_tail, ptr::null_mut());
                    }
                    let mut ready = self.head;
                    while !ready.is_null() {
                        chooser.remaining += 1;
                        ready = (*ready).ready;
                    }
                }
                let index = chooser.next();
                let mut selected = self.head;
                for _ in 0..index {
                    selected = (*selected).ready;
                }
                return self.unlink_ready(selected);
            }
            self.unlink_ready(self.head)
        }
    }

    unsafe fn unlink_ready(&mut self, task: *mut Task) -> *mut Task {
        // SAFETY: Ready is queued in one of these two lists; idle owns both.
        unsafe {
            for (head, tail) in [
                (&mut self.head, &mut self.tail),
                (&mut self.deferred, &mut self.deferred_tail),
            ] {
                let mut link = head as *mut *mut Task;
                let mut before = ptr::null_mut();
                while !(*link).is_null() {
                    if *link == task {
                        *link = (*task).ready;
                        if *tail == task {
                            *tail = before;
                        }
                        (*task).ready = ptr::null_mut();
                        return task;
                    }
                    before = *link;
                    link = &raw mut (**link).ready;
                }
            }
        }
        unreachable!("ready task has lost its queue");
    }

    #[cfg(any(test, feature = "testing"))]
    unsafe fn scripted_task(
        &mut self,
        script: &crate::schedule_script::ScheduleScript,
    ) -> *mut Task {
        // SAFETY: pop holds the dispatcher and head is ready.
        unsafe {
            #[cfg(feature = "record")]
            if let Some(group) = (*self.head).running.group {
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
                let untaped = (*task).running.group.is_none();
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
