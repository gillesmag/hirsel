//! Selection at the scheduler's dispatch position.
#[cfg(feature = "record")]
use crate::tasks::State;
#[cfg(any(feature = "unit-check", feature = "testing"))]
use crate::tasks::TaskKey;
#[cfg(any(feature = "unit-check", feature = "testing"))]
use crate::tasks::queue::ReadyLinks;
use crate::tasks::{Scheduler, Task};
use std::ptr;

impl Scheduler {
    #[expect(clippy::unwrap_used, reason = "a runnable key is live")]
    pub unsafe fn pop(&mut self) -> *mut Task {
        // The FIFO identity retains the old ready order, including the
        // deferred queue for pollers.
        self.runnable.advance();
        let first = self.runnable.first();
        #[cfg(feature = "record")]
        // SAFETY: every selected task is live under the idle dispatcher.
        unsafe {
            if let Some(tape) = self.tape
                && tape.replaying()
            {
                let fifo = tape.fifo();
                let mut selected = ptr::null_mut();
                if tape.take_turn(first.is_some(), &mut |id| {
                    let task = if fifo {
                        first
                            .and_then(|key| self.tasks.resolve(key))
                            .map_or(ptr::null_mut(), |task| task.as_ptr())
                    } else {
                        self.recorded_task(id)
                    };
                    selected = task;
                    task.as_ref().is_some_and(|task| {
                        task.state == State::Ready
                            && task.running.group.is_some_and(|owner| owner.task == id)
                    })
                }) {
                    self.runnable.remove(&mut self.tasks, (*selected).key);
                    return selected;
                }
            }
        }
        let Some(first) = first else {
            return ptr::null_mut();
        };
        #[cfg(feature = "testing")]
        if crate::units::observe::sample_depth() {
            crate::units::observe::depth(self.runnable.depth(&self.tasks));
        }
        #[cfg(any(feature = "unit-check", feature = "testing"))]
        if let Some(script) = self.script.clone() {
            let selected = self.scripted_task(&script, first);
            self.runnable.remove(&mut self.tasks, selected);
            return self.tasks.resolve(selected).unwrap().as_ptr();
        }
        let key = if let Some(chooser) = self.test_chooser.as_mut() {
            self.runnable.choose(&mut self.tasks, chooser)
        } else {
            self.runnable.remove(&mut self.tasks, first);
            first
        };
        self.tasks.resolve(key).unwrap().as_ptr()
    }

    #[cfg(any(feature = "unit-check", feature = "testing"))]
    #[cfg_attr(
        feature = "record",
        expect(clippy::unwrap_used, reason = "a scripted key is live")
    )]
    fn scripted_task(
        &mut self,
        script: &crate::schedule_script::ScheduleScript,
        first: TaskKey,
    ) -> TaskKey {
        #[cfg(feature = "record")]
        // SAFETY: pop holds the dispatcher and the selected task is ready.
        unsafe {
            if let Some(group) = self.tasks.resolve(first).unwrap().as_ref().running.group {
                if group.replaying() || group.fifo() {
                    return first;
                }
                let live = self.live_recorded_tasks();
                let runnable: Vec<_> = live
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &(_, task))| {
                        ((*task).state == State::Ready).then_some(index)
                    })
                    .collect();
                return (*live[script.choose_task(0, live.len(), &runnable)].1).key;
            }
        }
        let mut runnable = Vec::new();
        for key in std::iter::successors(Some(first), |&key| self.tasks.next(key)) {
            #[cfg(feature = "record")]
            let untaped = unsafe {
                self.tasks
                    .resolve(key)
                    .unwrap()
                    .as_ref()
                    .running
                    .group
                    .is_none()
            };
            #[cfg(not(feature = "record"))]
            let untaped = true;
            if untaped {
                runnable.push(key);
            }
        }
        let indices: Vec<_> = (0..runnable.len()).collect();
        let selected =
            script.choose_task(crate::schedule_script::UNTAPED, runnable.len(), &indices);
        runnable[selected]
    }
}
