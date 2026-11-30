use super::{Module, eval::Report, residue};

pub(super) fn plan(m: &Module, name: &str) -> Module {
    let mut specialized = m.clone();
    residue::specialize(&mut specialized, None).unwrap_or_else(|e| panic!("{name}: {e}"));
    residue::version(&mut specialized).unwrap_or_else(|e| panic!("{name}: {e}"));
    specialized
}

pub(super) fn agree(name: &str, run: &str, got: &Report, planned: &Report) {
    // Removing a check must preserve every earlier effect and the first
    // failing site's cause, even when an enclosing bound catches it.
    assert_eq!(
        planned.outcome, got.outcome,
        "{name}: {run}: planned outcome"
    );
    assert_eq!(planned.sites, got.sites, "{name}: {run}: planned sites");
    assert_eq!(planned.steps, got.steps, "{name}: {run}: planned steps");
    assert_eq!(
        planned.step_refusal, got.step_refusal,
        "{name}: {run}: planned refusal"
    );
    assert_eq!(planned.trace, got.trace, "{name}: {run}: planned cleanup");
    assert_eq!(planned.stdout, got.stdout, "{name}: {run}: planned stdout");
    assert_eq!(planned.stderr, got.stderr, "{name}: {run}: planned stderr");
}
