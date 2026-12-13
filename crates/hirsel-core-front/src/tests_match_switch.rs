use crate::tests::program_inputs;
use crate::{Emitter, Program};
use hirsel_core_ir::{Terminator, wf};
use std::path::Path;

#[test]
fn dense_matches_dispatch_through_one_switch() {
    let case = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../core/front/cases/patterns/switch-dispatch.hirsel");
    let (index, modules) = program_inputs(&std::fs::read_to_string(case).unwrap());
    let program = Program::declare(&index, &modules);
    assert!(
        program.refusals.is_empty() && program.gaps.is_empty(),
        "{:?} {:?}",
        program.refusals,
        program.gaps
    );
    let mut emitter = Emitter::new();
    let mut lowered = Vec::new();
    for (f, fd) in program.fns.iter().enumerate() {
        if !fd.path.package_is("app", "1") {
            continue;
        }
        let check = program.check_lower(f, &mut emitter);
        assert!(
            check.refusals.is_empty() && check.gaps.is_empty(),
            "{}: {check:?}",
            fd.path
        );
        lowered.push((fd.path.0.name.clone(), check.function.unwrap()));
    }
    emitter.seal();
    wf::module(&emitter.module).unwrap();
    let switches = |name: &str| -> Vec<Vec<u64>> {
        let f = lowered.iter().find(|(n, _)| n == name).unwrap().1;
        let body = emitter.module.functions[f.index()].body.as_ref().unwrap();
        body.terminators
            .iter()
            .filter_map(|t| match t {
                Terminator::Switch { arms, .. } => Some(
                    arms.get(&body.pools.arms)
                        .unwrap()
                        .iter()
                        .map(|a| a.value)
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    };
    assert_eq!(switches("state"), [vec![0, 1, 2, 3]]);
    assert_eq!(switches("order"), [vec![3, 4, 0, 1]]);
    assert_eq!(switches("signed"), [vec![0xffff_fffe, 0xffff_ffff, 0, 1]]);
    assert_eq!(switches("top"), [vec![255, 254, 253, 252]]);
    assert_eq!(
        switches("wide"),
        [vec![u64::MAX, u64::MAX - 1, u64::MAX - 2, u64::MAX - 3]]
    );
    assert_eq!(switches("bound"), [vec![3, 4, 5, 6]]);
    assert!(switches("sparse").is_empty());
}
