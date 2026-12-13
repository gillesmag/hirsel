use super::*;

fn signature<'a>(
    ir: &'a str,
    kind: &str,
    symbol: &str,
) -> Option<(&'a str, Vec<&'a str>, &'a str)> {
    let symbol = format!(" @{symbol}(");
    let (prefix, tail) = ir
        .lines()
        .find_map(|line| line.strip_prefix(kind)?.split_once(&symbol))?;
    let (params, suffix) = tail.rsplit_once(')')?;
    let params = params
        .split(", ")
        .map(|param| param.rsplit_once(" %").map_or(param, |(attrs, _)| attrs))
        .collect();
    let group = suffix
        .split_whitespace()
        .find(|word| word.starts_with('#'))?;
    let attrs = ir
        .lines()
        .find_map(|line| line.strip_prefix(&format!("attributes {group} = ")))
        .unwrap();
    Some((
        prefix.strip_prefix("hidden ").unwrap_or(prefix),
        params,
        attrs,
    ))
}

#[test]
fn release_partition_foreign_declarations_copy_definition_attributes() {
    let module = text::parse(
        "core v1
type t0 = own \"Bytes\" { data: seq u8 }
sig g0 = (&view t0) -> ()
inst n0 = tests@0/partition_attrs/stop0 [] []
inst n1 = tests@0/partition_attrs/caller0 [] []
fn f0 = n0 g0 cold {
b0(v0: ptr(place t0)):
  unreachable
}
fn f1 = n1 g0 {
  addr a0 = v0 : t0
b0(v0: ptr(place t0)):
  v1: u64 = const 0
  address a0
  call f0 g0 (&a0)
  return
}
",
    )
    .unwrap();
    wf::module(&module).unwrap();
    let facts = hirsel_core_ir::roles::Facts::new(&module);
    let symbols = module.link_symbols();
    let callee = format!("{}.infallible", symbols[0]);
    let caller = format!("{}.infallible", symbols[1]);
    let Ok(partitions) = hirsel_llvm_lazy::lower_release(
        module,
        &hirsel_core_ids::PackageId {
            name: "tests".into(),
            version: "0".into(),
        },
        &facts,
        Target::X86_64Linux,
        false,
        true,
        1,
        |_| hirsel_llvm_lazy::ReleaseSchedule::fixed(1, 1),
        tempfile::tempfile,
        &|partition: hirsel_llvm_lazy::ReleasePartition<'_>| partition.print(),
    ) else {
        panic!("the unit lowers");
    };

    let definition = partitions
        .iter()
        .find_map(|ir| signature(ir, "define ", &callee))
        .expect("the callee's partition defines it");
    let caller_ir = partitions
        .iter()
        .find(|ir| signature(ir, "define ", &caller).is_some())
        .expect("the caller's partition defines it");
    let declaration = signature(caller_ir, "declare ", &callee)
        .expect("the caller's partition declares the callee");
    assert!(definition.2.contains("noreturn") && definition.2.contains("nounwind"));
    assert!(definition.1.iter().any(|param| param.contains("readonly")));
    assert_eq!(declaration, definition);
}

fn partition_imports() -> Module {
    let module = text::parse(
        "core v1
sig g0 = (u64) -> (u64)
sig g1 = (u64, u64, u64) -> ()
inst n0 = tests@0/partition_import/leaf0 [] []
inst n1 = tests@0/partition_import/step_helper0 [] []
inst n2 = tests@0/partition_import/work_helper0 [] []
inst n3 = tests@0/partition_import/caller0 [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 1
  v2: u64 = wrapping_add v0, v1
  return v2
}
fn f1 = n1 g0 {
b0(v0: u64):
  step
  v1: u64 = call f0 g0 (v0)
  return v1
}
fn f2 = n2 g0 {
b0(v0: u64):
  v1: u64 = const 9
  v2: u64 = const 5
  v3: u64 = const 0
  call rt.work_steps g1 (v1, v2, v3)
  v4: u64 = wrapping_add v0, v1
  return v4
}
fn f3 = n3 g0 {
b0(v0: u64):
  v1: u64 = call f1 g0 (v0)
  v2: u64 = call f2 g0 (v1)
  return v2
}
",
    )
    .unwrap();
    wf::module(&module).unwrap();
    module
}

#[test]
fn growing_packed_workers_preserve_partition_keys_and_objects() {
    use hirsel_llvm_lazy::{Lend, ReleaseSchedule, Unheld, lower_release};
    let mut module = partition_imports();
    module.pack_module = true;
    let facts = hirsel_core_ir::roles::Facts::new(&module);
    let exports = module.link_symbols();
    let emit = |schedule| {
        let Ok(parts) = lower_release(
            module.clone(),
            &hirsel_core_ids::PackageId {
                name: "tests".into(),
                version: "0".into(),
            },
            &facts,
            Target::X86_64Linux,
            false,
            true,
            // After exposure the four bodies have 5, 4, 3 and 2 instructions.
            4,
            |large| {
                assert_eq!(large, Some(1));
                schedule
            },
            tempfile::tempfile,
            &|partition| {
                let key = partition.key.expect("packed projection");
                let (lowered, _) = partition.lower()?;
                let program = lowered.emit(
                    hirsel_core_ids::CodegenProfile::Speed,
                    &exports,
                    1,
                    &mut Unheld,
                    Lend::None,
                )?;
                Ok::<_, String>((key, program.objects))
            },
        ) else {
            panic!("packed partitions lower and emit");
        };
        assert_eq!(parts.len(), 4);
        assert!(parts.iter().all(|(_, objects)| !objects.is_empty()));
        parts
    };
    let serial = emit(ReleaseSchedule::fixed(1, 1));
    let growing = emit(ReleaseSchedule {
        workers: 1,
        codegen_jobs: 1,
        grow_after: vec![1],
    });
    assert_eq!(serial, growing);
}

#[test]
fn release_partition_imports_always_inline_with_steps_and_leaf_calls() {
    let module = partition_imports();
    let facts = hirsel_core_ir::roles::Facts::new(&module);
    let symbols = module.link_symbols();
    let step_helper = symbols[1].clone();
    let work_helper = symbols[2].clone();
    let caller = symbols[3].clone();
    let Ok(partitions) = hirsel_llvm_lazy::lower_release(
        module,
        &hirsel_core_ids::PackageId {
            name: "tests".into(),
            version: "0".into(),
        },
        &facts,
        Target::X86_64Linux,
        false,
        true,
        1,
        |_| hirsel_llvm_lazy::ReleaseSchedule::fixed(1, 1),
        tempfile::tempfile,
        &|partition: hirsel_llvm_lazy::ReleasePartition<'_>| partition.print(),
    ) else {
        panic!("the unit lowers");
    };

    let caller_ir = partitions
        .iter()
        .find(|ir| ir.contains("define hidden") && ir.contains(&format!("@{caller}")))
        .expect("caller partition defines caller");
    assert!(
        caller_ir
            .lines()
            .any(|line| line.starts_with("define available_externally ")
                && line.contains(&format!("@{step_helper}"))),
        "caller partition should import Inline::Always helper with Inst::Step and leaf call:\n{caller_ir}"
    );
    assert!(
        caller_ir
            .lines()
            .any(|line| line.starts_with("define available_externally ")
                && line.contains(&format!("@{work_helper}"))),
        "caller partition should import Inline::Always helper with RtOp::WorkSteps:\n{caller_ir}"
    );
    assert!(
        caller_ir.contains("icmp sgt i64")
            && caller_ir.contains(", 65536")
            && caller_ir.contains("@hirsel_core_work_steps("),
        "RtOp::WorkSteps should emit inline fast path and cold slow path:\n{caller_ir}"
    );
    assert!(
        !caller_ir.contains(&format!("define weak_odr {{ i64, i8 }} @{step_helper}("))
            && !caller_ir.contains(&format!("define weak_odr {{ i64, i8 }} @{work_helper}(")),
        "imported helpers must not emit duplicate weak_odr public wrappers:\n{caller_ir}"
    );
}
