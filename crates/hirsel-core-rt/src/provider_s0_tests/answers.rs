use super::*;

pub(super) fn ready(_: &mut Rec, _: u64, _: u64, _: usize) -> Wait {
    Wait::default()
}
pub(super) fn done(value: u64) -> Step {
    Step {
        kind: STEP_DONE,
        outcome: Outcome {
            value,
            ..Outcome::default()
        },
        deadline_ns: 0,
    }
}
pub(super) fn done0(_: &mut Rec, site: u64, _: u64, _: usize) -> Step {
    done(site)
}
pub(super) fn pending(deadline_ns: u64) -> Step {
    Step {
        kind: STEP_PENDING,
        outcome: Outcome::default(),
        deadline_ns,
    }
}
pub(super) fn never(_: &mut Rec, _: u64, _: u64, _: usize) -> Step {
    unreachable!("this provider never answers Pending")
}
