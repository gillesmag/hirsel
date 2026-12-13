use super::*;
use crate::context::{Context, Module as LlvmModule, TargetMachine};

#[test]
fn every_memory_sample_admission_refusal_matches_the_evaluator() {
    for source in [
        include_str!("../../../../hirsel-core-ir/samples/admission.core"),
        include_str!("../../../../hirsel-core-ir/samples/cleanup.core"),
        include_str!("../../../../hirsel-core-ir/samples/counted.core"),
        include_str!("../../../../hirsel-core-ir/samples/failure.core"),
        include_str!("../../../../hirsel-core-ir/samples/variants.core"),
    ] {
        let module = text::parse(source).unwrap();
        wf::module(&module).unwrap();
        let mut cases = Vec::new();
        let baseline_cases = sample_cases(&module, source);
        assert!(
            !baseline_cases.is_empty(),
            "a memory sample lost its run lines"
        );
        for case in baseline_cases {
            let baseline = eval::run(&module, case.function, &case.args, case.limit);
            for nth in 1..=baseline.admissions {
                for later in [false, true] {
                    cases.push(Case {
                        function: case.function,
                        args: case.args.clone(),
                        limit: case.limit,
                        injection: Some((nth, later)),
                    });
                }
            }
            cases.push(case);
        }
        agree_cases(&module, &cases, true);
    }
}

#[test]
fn unwritten_holder_words_read_null_after_dirty_memory() {
    let source = include_str!("../../../../hirsel-core-ir/samples/zeroed.core");
    let module = text::parse(source).unwrap();
    wf::module(&module).unwrap();
    agree_cases(&module, &sample_cases(&module, source), true);
}

#[test]
fn shared_inline_variants_do_not_duplicate_counted_cleanup_code() {
    let mut source = String::from("core v1\ntype t0 = own \"Leaf\" { task: task }\n");
    let depth = 9;
    for i in 1..=depth {
        let child = i - 1;
        source.push_str(&format!(
            "type t{i} = own \"Choice{i}\" | L {{ x: t{child} }} | R {{ pad: u64, x: t{child} }}\n"
        ));
    }
    source.push_str(&format!(
        "sig g0 = (own p0) -> ()\npointee p0 = node rc t{depth}\ninst n0 = test@1/drop/last [] []\nfn f0 = n0 g0 {{\nb0(v0: ptr p0):\n  release v0 rc t{depth}\n  return\n}}\n"
    ));
    let module = text::parse(&source).unwrap();
    wf::module(&module).unwrap();
    let ir = emit_ir(&module).unwrap();
    let releases = ir
        .lines()
        .filter(|l| l.contains("call") && l.contains("@hirsel_core_task_release("))
        .count();
    assert_eq!(releases, 1, "one body releases the shared task field");
}

#[test]
fn branch_slots_share_a_machine_frame_unless_a_backedge_can_keep_both() {
    let bytes = hirsel_core_layout::stack::FRAME_CEILING / 2 + 1;
    for repeat in [false, true] {
        let join = if repeat {
            "br i1 %again, label %choose, label %exit"
        } else {
            "br label %exit"
        };
        let ir = format!(
            "declare void @fill(ptr)
             declare i1 @retain(ptr)
             declare i1 @next()
             define void @run() {{
             entry:
               %a = alloca [{bytes} x i8], align 8
               %b = alloca [{bytes} x i8], align 8
               br label %choose
             choose:
               %flag = call i1 @next()
               br i1 %flag, label %left, label %right
             left:
               call void @fill(ptr %a)
               br label %join
             right:
               call void @fill(ptr %b)
               br label %join
             join:
               %p = phi ptr [ %a, %left ], [ %b, %right ]
               %again = call i1 @retain(ptr %p)
               {join}
             exit:
               ret void
             }}"
        );
        let context = Context::new();
        let machine = TargetMachine::core(Target::X86_64Linux, true).unwrap();
        let module = LlvmModule::parse(&context, "branch-slots", &ir).unwrap();
        module.set_target(&machine);
        module.verify().unwrap();
        let object = module.emit_object(&machine);
        if repeat {
            assert!(object.unwrap_err().contains("past the"));
        } else {
            object.unwrap();
        }
    }
}

#[test]
fn sequential_exchanges_release_their_scratch_after_the_last_copy() {
    let bytes = hirsel_core_layout::stack::FRAME_CEILING / 2 + 1;
    let input = format!(
        "core v1
         type t0 = own \"slots@1/test/Buffer\" {{ data: array {bytes} u8 }}
         sig g0 = (&mut t0, &mut t0, &mut t0) -> ()
         inst n0 = slots@1/test/rotate [] []
         fn f0 = n0 g0 {{
           addr a0 = v0 : t0
           addr a1 = v1 : t0
           addr a2 = v2 : t0
         b0(v0: ptr(place t0), v1: ptr(place t0), v2: ptr(place t0)):
           address a0
           address a1
           address a2
           exchange a0, a1
           exchange a1, a2
           return
         }}"
    );
    let module = text::parse(&input).unwrap();
    wf::module(&module).unwrap();
    let raw = emit_ir(&module).unwrap();
    let markers: Vec<_> = raw
        .lines()
        .filter(|l| l.contains("call void @llvm.lifetime."))
        .collect();
    assert_eq!(markers.len(), 4, "{raw}");
    for pair in markers.chunks_exact(2) {
        let (_, slot) = pair[0].split_once("lifetime.start.p0(").unwrap();
        assert_eq!(pair[1].split_once("lifetime.end.p0(").unwrap().1, slot);
    }
    emit_object(&module, Optimization::Speed).unwrap();
}
