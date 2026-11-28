use super::*;
use crate::os_net::{self, Due};
use format::{Deadline, Observation, Phase, TakePoint};

pub(crate) fn observe_handles(
    op: u8,
    count: u64,
    reserve: impl FnOnce() -> Option<u64>,
    private: impl FnOnce() -> u64,
) -> Option<u64> {
    let Some(group) = crate::tasks::provider_group() else {
        return reserve();
    };
    let mut key = None;
    let answer = group
        .with(|live| {
            let mut observation = Observation::Handles {
                op,
                count,
                reserved: false,
            };
            if live.mode == Mode::Record {
                key = reserve();
                observation = Observation::Handles {
                    op,
                    count,
                    reserved: key.is_some(),
                };
            }
            live.observe(group.task, Phase::Admission, observation)
        })
        .flatten();
    match answer {
        Some(Observation::Handles { reserved: true, .. }) => key.or_else(|| Some(private())),
        _ => None,
    }
}

/// Use the taped decision only for an outside clock; a local clock's arms
/// are state of the recomputed provider transition.
///
/// # Safety
/// The enclosing served call pins its clock and token.
pub(crate) unsafe fn observe_deadline(
    op: u8,
    until: Option<(Provider, u64, u64)>,
    token: u64,
    phase: Phase,
) -> Due {
    let Some((provider, clock, at)) = until else {
        return Due::Never;
    };
    let group = crate::tasks::provider_group().filter(|_| owns(&provider));
    let Some(group) = group else {
        // SAFETY: the caller pins this clock.
        return unsafe { os_net::deadline(until, token) };
    };
    // Evaluate the actual wait outside the tape lock. The clock may use the same cell.
    let due = if group.replaying() {
        Due::RecordedHost
    } else {
        // SAFETY: the caller pins this clock.
        unsafe { os_net::deadline(until, token) }
    };
    let answer = match due {
        Due::Passed => Deadline::Passed,
        Due::Clock => Deadline::Provider,
        Due::Host(_) | Due::RecordedHost | Due::Never => Deadline::Timer,
    };
    let observation = Observation::Deadline {
        op,
        clock: ordinal_of(clock) as u64,
        at,
        answer,
    };
    match group
        .with(|live| live.observe(group.task, phase, observation))
        .flatten()
    {
        Some(Observation::Deadline {
            answer: Deadline::Passed,
            ..
        }) => Due::Passed,
        Some(Observation::Deadline {
            answer: Deadline::Provider,
            ..
        }) => Due::Clock,
        Some(Observation::Deadline {
            answer: Deadline::Timer,
            ..
        }) => due,
        _ => Due::Never,
    }
}

impl Live {
    pub(super) fn observe(
        &mut self,
        task: u64,
        phase: Phase,
        observed: Observation,
    ) -> Option<Observation> {
        if self.fault.is_some() {
            return None;
        }
        let point = if crate::tasks::provider_pump() {
            TakePoint::Pump
        } else {
            TakePoint::Operation
        };
        if self.mode == Mode::Record {
            self.write_input(Frame::Observe {
                gap: 0,
                task,
                point,
                phase,
                observation: observed.clone(),
            });
            return Some(observed);
        }
        let rep = self.replayer.as_mut().unwrap();
        let frame = match rep.next() {
            Ok(frame) => frame,
            Err(fault) => {
                self.stop_replay(fault);
                return None;
            }
        };
        let mismatch = match &frame {
            Frame::Observe {
                task: expected_task,
                phase: expected_phase,
                point: expected_point,
                gap,
                observation,
            } => {
                if *expected_task != task
                    || *expected_phase != phase
                    || *expected_point != point
                    || !self.schedule.at(*gap)
                {
                    Some(Mismatch::Schedule)
                } else {
                    compare(observation, &observed)
                }
            }
            Frame::End { .. } | Frame::HelperEnd { .. } => Some(Mismatch::Extra),
            _ => Some(Mismatch::Op),
        };
        if let Some(kind) = mismatch {
            let fault = rep.compared(
                kind,
                &frame,
                format_args!("OBSERVE task={task} phase={phase:?}"),
            );
            self.stop_replay(fault);
            return None;
        }
        self.schedule.last = self.schedule.events;
        let Frame::Observe { observation, .. } = frame else {
            unreachable!()
        };
        Some(observation)
    }
}

fn compare(recorded: &Observation, observed: &Observation) -> Option<Mismatch> {
    let (recorded_op, op, recorded_args, args) = match (recorded, observed) {
        (
            Observation::Handles {
                op: r, count: n, ..
            },
            Observation::Handles { op, count, .. },
        ) => (*r, *op, *n, *count),
        (
            Observation::Deadline {
                op: r,
                clock: c,
                at: n,
                ..
            },
            Observation::Deadline { op, clock, at, .. },
        ) => {
            if r == op && c != clock {
                return Some(Mismatch::Object);
            }
            (*r, *op, *n, *at)
        }
        _ => return Some(Mismatch::Op),
    };
    if recorded_op != op {
        Some(Mismatch::Op)
    } else if recorded_args != args {
        Some(Mismatch::Arg)
    } else {
        None
    }
}
