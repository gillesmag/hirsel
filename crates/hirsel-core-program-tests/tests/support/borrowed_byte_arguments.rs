use hirsel_core_ir::{AllocPlace, FuncId, Inst};
use hirsel_core_program_tests::SourceProgram;

const SOURCE: &str =
    include_str!("../../../../core/front/cases/rules/MEM-28-borrowed-byte-arguments.hirsel");

// The entity pair sums to 736: '&amp;' is 415 and '&lt;' is 321.
pub(super) const CASES: [(&str, &[u64], u64, usize); 7] = [
    ("read_literal", &[], 3424, 0),
    ("read_anchored", &[], 122, 1),
    ("read_other_calls", &[], 3424, 0),
    ("owned_mutation", &[], 3512, 1),
    ("owned_escape", &[], 90122, 2),
    ("render_entities", &[4], 2944, 1),
    ("render_entities", &[64], 47104, 1),
];

pub(super) fn fixture() -> (SourceProgram, Vec<(FuncId, Vec<u64>)>) {
    let (program, names) = SourceProgram::lower(SOURCE, None);
    let read = program.functions[names["read_literal"].index()]
        .body
        .as_ref()
        .unwrap();
    assert!(
        read.insts.iter().all(|inst| !matches!(
            inst,
            Inst::Alloc { place, .. } if *place != AllocPlace::ConstantCharge
        ) && !matches!(inst, Inst::Copy { .. })),
        "read-only literals require neither a data allocation nor a copy"
    );
    let runs = CASES
        .iter()
        .map(|(name, args, ..)| (names[*name], args.to_vec()))
        .collect();
    (program, runs)
}

pub(super) fn text_bytes(object: &[u8]) -> u64 {
    use object::{Object, ObjectSection, SectionKind};

    object::File::parse(object)
        .unwrap()
        .sections()
        .filter(|section| section.kind() == SectionKind::Text)
        .map(|section| section.size())
        .sum()
}
