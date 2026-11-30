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

#[test]
fn copy_and_count_preserve_the_prefix_refusal_and_slice() {
    use crate::{Core, Outcome, StepMeter, WorldInput, event, run_world};
    use hirsel_core_ir::FuncId;
    let checked =
        hirsel_core_ir::text::parse(include_str!("../../../hirsel-core-ir/samples/steps.core"))
            .unwrap();
    let planned = plan(&checked, "COPY before counted stores");
    for (phase, budget, prefix, site, slices) in [
        (0, 0, 99, Some(3), 0),
        (0, 1, 0, Some(10), 0),
        (0, 2, 1, Some(20), 0),
        (0, 6, 3, Some(20), 0),
        (0, 7, 3, None, 0),
        (0, 8, 3, None, 0),
        (65528, 70000, 3, None, 0),
        (65529, 70000, 3, None, 1),
        (65535, 70000, 3, None, 1),
    ] {
        let run = |module| {
            run_world(
                module,
                FuncId(10),
                &[phase, budget],
                1_000_000,
                WorldInput {
                    core: Core {
                        meter: Some(StepMeter { allowance: None }),
                        ..Core::default()
                    },
                    events: true,
                    ..WorldInput::default()
                },
            )
            .0
        };
        let original = run(&checked);
        let fused = run(&planned);
        assert_eq!(original.outcome, Outcome::Returned(vec![prefix]));
        assert_eq!(original.step_refusal.map(|a| a.start), site);
        assert_eq!(
            original
                .events
                .iter()
                .filter(|e| e.kind == event::STEP_SLICE)
                .count(),
            slices
        );
        agree(
            "fill and count",
            &format!("phase {phase}, budget {budget}"),
            &original,
            &fused,
        );
        assert_eq!(original.events, fused.events);
    }
}
