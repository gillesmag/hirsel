use super::*;

fn scope_target() -> Target {
    if std::env::consts::OS == "macos" {
        Target::Aarch64Darwin
    } else {
        Target::X86_64Linux
    }
}

fn shipping_scope_ir(module: &Module) -> String {
    emit_ir_target_with_facts(
        module,
        scope_target(),
        false,
        facts_enabled(),
        SourceEmission {
            batch_steps: false,
            test_hooks: false,
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: &[],
        },
    )
    .unwrap()
}

#[test]
fn empty_bounds_keep_refusal_and_injection_without_a_payer_identity() {
    let module = text::parse(
        r#"core v1
sig g0 = (u64, bool) -> (bool, u64)
inst n0 = tests@0/empty/main [] []
fn f0 = n0 g0 {
b0(v0: u64, v1: bool):
  v2: bool, v3: u64 = limit_enter v0
  branch v2, b1, b4
b1:
  branch v1, b2, b3
b2:
  v4: u64 = const 7
  limit_exit
  return v2, v3
b3:
  v5: u64 = const 8
  limit_exit
  return v2, v3
b4:
  return v2, v3
}
"#,
    )
    .unwrap();
    wf::module(&module).unwrap();
    let ir = shipping_scope_ir(&module);
    assert!(ir.contains("empty_enter_full"));
    assert!(!ir.contains("limit_exit_fast"));
    assert!(
        emit_ir(&module)
            .unwrap()
            .contains("@hirsel_core_limit_enter")
    );
    let mut cases = Vec::new();
    for charge in [0, 16, 100, 101] {
        for branch in [0, 1] {
            cases.push(Case {
                function: FuncId(0),
                args: vec![charge, branch],
                limit: 100,
                injection: None,
            });
        }
    }
    for later in [false, true] {
        cases.push(Case {
            function: FuncId(0),
            args: vec![16, 0],
            limit: 100,
            injection: Some((1, later)),
        });
    }
    agree_cases(&module, &cases, true);
}

#[test]
fn byte_scope_call_checks_room_and_preserves_a_callees_actual_grant() {
    let source = include_str!("../../tests/core_runtime/byte-scope-call.core");
    for reads_grant in [false, true] {
        let source = if reads_grant {
            source.replace("store a0, v1\n  return v3", "v4: u64, v5: u64 = call rt.current_grant g2 ()\n  v6: u64 = const 2\n  v7: bool = eq v4, v6\n  store a0, v5\n  return v7")
        } else {
            source.to_owned()
        };
        let module = text::parse(&source).unwrap();
        wf::module(&module).unwrap();
        let ir = shipping_scope_ir(&module);
        assert_eq!(ir.contains("empty_enter_full"), !reads_grant);
        assert_eq!(ir.contains("limit_exit_fast"), reads_grant);
        let cases: Vec<_> = [(16, 16, None), (16, 15, None), (0, 0, Some((1, false)))]
            .into_iter()
            .map(|(bytes, limit, injection)| Case {
                function: FuncId(0),
                args: vec![bytes, 11],
                limit,
                injection,
            })
            .collect();
        let llvm = hirsel_llvm_lazy::core::emit_object_for_target(
            &module,
            scope_target(),
            hirsel_llvm_lazy::core::Optimization::Speed,
            false,
            &[],
        )
        .unwrap();
        let text_object =
            hirsel_llvm_lazy::compile_ir_for_target(&ir, true, scope_target()).unwrap();
        assert_eq!(
            llvm, text_object,
            "private admission ABI in both LLVM builders"
        );
        let clif = hirsel_cranelift::core::emit_object(
            &module,
            &hirsel_cranelift::core::Options {
                target: scope_target().triple(),
                codegen: hirsel_core_ids::CodegenProfile::Dev,
                debug_lines: false,
            },
            hirsel_core_ids::ContentHash([0; 32]),
        )
        .unwrap();
        for object in [llvm, clif.bytes] {
            let got = execute_object(&module, &cases, "", "", Optimization::Speed, Some(object));
            assert_eq!(
                got[0].outcome,
                eval::Outcome::Returned(vec![1, 0, if reads_grant { 16 } else { 11 }])
            );
            assert_eq!(got[1].outcome, eval::Outcome::Returned(vec![0, 15, 7]));
            assert_eq!(got[2].outcome, eval::Outcome::Returned(vec![0, 0, 7]));
            check_native_reports(
                &module,
                &hirsel_core_ir::source::module_sites(&module),
                &cases,
                got,
                true,
            );
        }
    }
}

#[test]
fn byte_scope_partition_key_tracks_the_consumed_callee_proof() {
    fn caller(source: &str) -> (hirsel_core_ids::ContentHash, String) {
        let module = text::parse(source).unwrap();
        wf::module(&module).unwrap();
        let symbol = module.link_symbols().remove(0);
        let facts = hirsel_core_ir::roles::Facts::new(&module);
        let Ok(parts) = hirsel_llvm_lazy::lower_release(
            module,
            &hirsel_core_ids::PackageId {
                name: "tests".into(),
                version: "0".into(),
            },
            &facts,
            scope_target(),
            false,
            true,
            1,
            |_| (1, 1),
            tempfile::tempfile,
            &|part| {
                let key = part.key.expect("the unit has separate partitions");
                part.print().map(|ir| (key, ir))
            },
        ) else {
            panic!("the partitioned unit lowers");
        };
        assert_eq!(parts.len(), 2);
        parts
            .into_iter()
            .find(|(_, ir)| {
                ir.lines()
                    .any(|line| line.starts_with("define ") && line.contains(&symbol))
            })
            .expect("one partition defines the caller")
    }
    let source = include_str!("../../tests/core_runtime/byte-scope-call.core");
    let (base_key, base_ir) = caller(source);
    // Release partitions discard local labels. Only the full path debits the payer.
    assert!(!base_ir.contains(" = sub i64 "), "{base_ir}");
    let (same_key, _) = caller(&source.replace("lt v2, v1", "lt v1, v2"));
    assert_eq!(base_key, same_key, "both comparisons preserve the payer");
    let (changed_key, changed_ir) = caller(&source.replace(
        "store a0, v1",
        "v4: u64, v5: u64 = call rt.current_grant g2 ()\n  store a0, v5",
    ));
    assert_ne!(base_key, changed_key);
    assert!(changed_ir.contains(" = sub i64 "), "{changed_ir}");
}

#[test]
fn region_bumps_refill_and_fully_trimmed_entries_keep_the_original_payer() {
    let module = text::parse(
        r#"core v1
type t0 = scoped "Blob" { data: mut seq u8 }
sig g0 = (u64, bool) -> (u64)
inst n0 = tests@0/region/main [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = a0 field 0 deref byte v3 : u64
  addr a2 = a0 field 0 seq data : ptr(storage seq u8)
b0(v0: u64, v1: bool):
  live s0
  v2: ptr(token region) = region_open
  v3: u64 = const 0
  v4: u64 = const 1
  v5: u64 = const 16
  v6: ptr(storage seq u8) = const 0x0
  jump b1(v3, v3)
b1(v7: u64, v8: u64):
  v9: bool = lt v7, v0
  branch v9, b2, b8
b2:
  v15: bool, v16: u64 = limit_enter v5
  branch v15, b3, b8
b3:
  v10: ptr(storage seq u8), v11: u64, v12: u64 = alloc region v5 align 8 charge v5 in v2
  v13: bool = ne v10, v6
  branch v13, b4, b7
b4:
  address a0
  carrier a0 block v10, v5, v5
  address a1
  store a1, v7
  v14: u64 = read a1
  branch v1, b5, b6
b5:
  address a2
  v19: ptr(storage seq u8) = read a2
  trim v19 in v2 entry v12 from v5 charge v3
  jump b6
b6:
  limit_exit
  v17: u64 = wrapping_add v7, v4
  v18: u64 = wrapping_add v8, v14
  jump b1(v17, v18)
b7:
  limit_exit
  jump b8
b8:
  region_close v2
  dead s0
  return v8
}
"#,
    )
    .unwrap();
    wf::module(&module).unwrap();
    let ir = emit_ir(&module).unwrap();
    assert!(ir.contains("@hirsel_core_region_refill"));
    assert!(ir.contains("region_slow"));
    let mut cases = Vec::new();
    for trim in [0, 1] {
        cases.push(Case {
            function: FuncId(0),
            args: vec![3, trim],
            limit: 100,
            injection: None,
        });
    }
    for later in [false, true] {
        for nth in 1..=6 {
            cases.push(Case {
                function: FuncId(0),
                args: vec![3, 1],
                limit: 100,
                injection: Some((nth, later)),
            });
        }
    }
    agree_cases(&module, &cases, true);
    // Root allocations exercise repeated fast bumps and a physical chunk refill.
    let source = text::print(&module)
        .replace(
            "v15: bool, v16: u64 = limit_enter v5",
            "v15: bool = const true\n  v16: u64 = const 0",
        )
        .replace("  limit_exit\n", "");
    let root = text::parse(&source).unwrap();
    wf::module(&root).unwrap();
    agree_cases(
        &root,
        &[Case {
            function: FuncId(0),
            args: vec![5000, 0],
            limit: 100000,
            injection: None,
        }],
        true,
    );
}

#[test]
fn own_fast_paths_and_zero_charge_and_large_alignment_fallbacks_agree() {
    let mut source = String::from(
        "core v1\ntype t0 = own \"Captures\" { x: u64 }\nsig g0 = (u64) -> (bool, u64)\n",
    );
    for (i, (kind, pt, align)) in [
        ("for seq u8 capacity", "ptr(storage seq u8)", 8),
        ("env t0", "ptr(env t0)", 8),
        ("for seq u8 capacity", "ptr(storage seq u8)", 16),
        ("env t0", "ptr(env t0)", 16),
        ("for seq u8 capacity", "ptr(storage seq u8)", 512),
        ("env t0", "ptr(env t0)", 512),
        ("for seq u8 capacity", "ptr(storage seq u8)", 1024),
    ]
    .into_iter()
    .enumerate()
    {
        writeln!(source, "inst n{i} = tests@0/own/f{i} [] []\nfn f{i} = n{i} g0 {{\nb0(v0: u64):\n v1: u64 = const 16\n v2: {pt}, v3: u64 = alloc {kind} v1 align {align} charge v0\n v4: {pt} = const 0x0\n v5: bool = ne v2, v4\n branch v5, b1, b2\nb1:\n free v2 charge v0\n jump b2\nb2:\n return v5, v3\n}}").unwrap();
    }
    let module = text::parse(&source).unwrap();
    wf::module(&module).unwrap();
    let mut cases = Vec::new();
    let on = emit_ir_with_facts(&module, false, true).unwrap();
    assert!(on.contains("call nonnull ptr @hirsel_core_alloc_admitted"));
    let off = emit_ir_with_facts(&module, false, false).unwrap();
    assert!(off.contains("call ptr @hirsel_core_alloc_admitted"));
    assert!(!off.contains("nonnull"));
    assert!(!off.contains("inbounds"));
    for function in 0..7 {
        for charge in [0, 16, 101] {
            cases.push(Case {
                function: FuncId(function),
                args: vec![charge],
                limit: 100,
                injection: None,
            });
        }
        cases.push(Case {
            function: FuncId(function),
            args: vec![16],
            limit: 100,
            injection: Some((1, false)),
        });
        for charge in [0, 1, u64::MAX] {
            cases.push(Case {
                function: FuncId(function),
                args: vec![charge],
                limit: u64::MAX,
                injection: None,
            });
        }
    }
    agree_cases(&module, &cases, true);
}

#[test]
fn counted_hot_paths_are_inline_and_last_release_is_cold() {
    let module = text::parse(include_str!("../../../hirsel-core-ir/samples/counted.core")).unwrap();
    let ir = emit_ir(&module).unwrap();
    for (label, call) in [
        ("replay_arc_init", "call void @hirsel_core_counted_init"),
        ("replay_arc_share", "call void @hirsel_core_share"),
        (
            "replay_arc_decrement",
            "call zeroext i1 @hirsel_core_arc_decrement_for_replay",
        ),
    ] {
        assert!(ir.lines().any(|line| line.contains(call)), "{call}");
        let mut current = "";
        for line in ir.lines() {
            if line.ends_with(':') {
                current = line;
            }
            if line.contains(call) {
                assert!(current.starts_with(label), "{current}: {line}");
            }
        }
    }
    assert!(ir.contains("call void @hirsel_core_arc_initialized(ptr %context)"));
    assert!(ir.contains("call void @hirsel_core_arc_shared"));
    assert!(ir.contains("call void @hirsel_core_arc_released"));
    assert!(
        ir.lines()
            .any(|line| line.contains("@hirsel_core_release(") && line.ends_with(" cold"))
    );
    assert!(ir.contains("!\"branch_weights\""));
}

#[test]
fn list_push_without_growth_uses_only_compare_store_and_increment() {
    let module = text::parse(
        r#"core v1
type t0 = own "List[u64]" { items: seq u64 }
sig g0 = (&mut t0, u64) -> (u64)
inst n0 = tests@0/push/main [] []
inst n1 = tests@0/push/grow [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t0
  addr a1 = a0 field 0 seq len : u64
  addr a2 = a0 field 0 seq cap : u64
  addr a3 = a0 field 0 deref index v2 : u64
b0(v0: ptr(place t0), v1: u64):
  address a0
  address a1
  address a2
  v2: u64 = read a1
  v3: u64 = read a2
  v4: bool = lt v2, v3
  branch v4, b1, b2
b1:
  address a3
  store a3, v1
  v5: u64 = const 1
  v6: u64 = wrapping_add v2, v5
  store a1, v6
  return v6
b2:
  v7: u64 = call f1 g0 (&a0, v1)
  return v7
}
fn f1 = n1 g0 extern
"#,
    )
    .unwrap();
    wf::module(&module).unwrap();
    let ir = emitted_ir(&module, Optimization::Speed).unwrap();
    let name = symbol(&module, FuncId(0));
    let definition = ir
        .split(&format!("@{name}("))
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    let mut hot = false;
    for block in definition.split("\n\n") {
        if block.contains("store i64") {
            hot = true;
            assert!(!block.contains("call "), "{block}");
        }
    }
    assert!(definition.contains("add "));
    assert!(hot, "{definition}");
    assert!(definition.contains(&format!("@{}", symbol(&module, FuncId(1)))));
    assert!(!definition.contains("@hirsel_core_"));
}

#[test]
fn arc_initialization_share_release_and_unwrap_preserve_provider_events() {
    let source = include_str!("../../../hirsel-core-ir/samples/counted.core");
    let module = text::parse(source).unwrap();
    wf::module(&module).unwrap();
    let case = Case {
        function: FuncId(2),
        args: vec![5],
        limit: 1000,
        injection: None,
    };
    let reports = execute(&module, &[case]);
    assert_eq!(
        reports[0].arc_events,
        vec![(10, 1), (11, 2), (12, 0), (12, 1)]
    );
    assert_eq!(reports[0].outcome, eval::Outcome::Returned(vec![]));
    assert_eq!(reports[0].used, 0);
    // Reuse the same ownership/unwrapping program with Arc carriers and operations.
    let source = source.replace(" rc", " arc");
    let mut module = text::parse(&source).unwrap();
    module.intern();
    wf::module(&module).unwrap();
    let reports = execute(
        &module,
        &[Case {
            function: FuncId(1),
            args: vec![5],
            limit: 1000,
            injection: None,
        }],
    );
    assert_eq!(
        reports[0].arc_events,
        vec![(10, 1), (11, 2), (13, 0), (12, 0), (13, 1)]
    );
    assert_eq!(
        reports[0].outcome,
        eval::Outcome::Returned(vec![1, 0, 1, 5])
    );
    assert_eq!(reports[0].used, 0);
}

/// FAIL-15 (docs/spec/failure.md): sharing a node whose holder count is
/// `2^64 - 1` stops the run with CountOverflow. The inline share adds before it
/// tests, so this is the wrapped-word case the runtime's own share never sees.
#[test]
fn inlined_count_increment_overflow_is_the_runtime_stop() {
    let scratch = tempfile::tempdir().unwrap();
    let dir = scratch.path();
    let prefix =
        PathBuf::from(std::env::var_os("LLVM_SYS_231_PREFIX").expect("pinned LLVM prefix"));
    let runtime = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(
            std::env::var_os("HIRSEL_CORE_RT_ARCHIVE").expect("CoreIR native runtime test input"),
        );
    for kind in ["rc", "arc"] {
        let module = text::parse(&format!("core v1\ntype t0 = own \"N\" {{ x: u64 }}\nsig g0 = (borrow mut(node {kind} t0)) -> ()\ninst n0 = test@0/count/overflow [] []\nfn f0 = n0 g0 {{\nb0(v0: ptr(node {kind} t0)):\n  v1: ptr(node {kind} t0) = share v0 {kind}\n  return\n}}\n")).unwrap();
        wf::module(&module).unwrap();
        fs::write(
            dir.join("core.o"),
            emit_object(&module, Optimization::Speed).unwrap(),
        )
        .unwrap();
        let name = symbol(&module, FuncId(0));
        fs::write(
            dir.join("test.c"),
            format!(
                r#"
#include "hirsel_core_rt.h"
extern uint8_t {name}(HirselCoreContext *, void *, uint64_t);
int main(void) {{
    HirselCoreContext *ctx = hirsel_core_context_new(1000);
    uint64_t node[2] = {{UINT64_MAX, 7}};
    {name}(ctx, node, 0);
    hirsel_core_context_free(ctx);
    return 0;
}}
"#,
            ),
        )
        .unwrap();
        output(
            Command::new(prefix.join("bin/clang"))
                .arg(format!("--ld-path={}", prefix.join("bin/ld.lld").display()))
                .args(["-std=c11", "-O0", "-fPIC", "-pie", "-I"])
                .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../hirsel-core-rt/include"))
                .arg(dir.join("test.c"))
                .arg(dir.join("core.o"))
                .arg(&runtime)
                .args([
                    "-lgcc_s",
                    "-lpthread",
                    "-ldl",
                    "-lm",
                    "-lrt",
                    "-lutil",
                    "-o",
                ])
                .arg(dir.join("test")),
        );
        let run = Command::new(dir.join("test")).output().unwrap();
        assert_eq!(run.status.code(), Some(102), "{kind}: {:?}", run.status);
        assert_eq!(run.stderr, b"run stop: CountOverflow\n", "{kind}");
    }
}

#[test]
fn non_empty_bounds_inline_reusable_slot_fast_path_with_cold_fallback() {
    let module = text::parse(
        r#"core v1
sig g0 = (u64) -> (bool, u64)
inst n0 = tests@0/reusable_bound/main [] []
fn f0 = n0 g0 {
b0(v0: u64):
  v1: u64 = const 0
  v2: u64 = const 3
  v3: u64 = const 1
  v4: u64 = const 16
  v5: ptr(storage seq u8) = const 0x0
  v6: bool = const true
  jump b1(v1, v6, v1)
b1(v7: u64, v8: bool, v9: u64):
  v10: bool = lt v7, v2
  branch v10, b2, b6
b2:
  v11: bool, v12: u64 = limit_enter v0
  branch v11, b3, b7
b3:
  v13: ptr(storage seq u8), v14: u64 = alloc for seq u8 capacity v4 align 8 charge v4
  v15: bool = ne v13, v5
  branch v15, b4, b5
b4:
  free v13 charge v4
  limit_exit
  v16: u64 = wrapping_add v7, v3
  jump b1(v16, v11, v12)
b5:
  limit_exit
  return v15, v14
b6:
  return v8, v9
b7:
  return v11, v12
}
"#,
    )
    .unwrap();
    wf::module(&module).unwrap();
    let ir = emit_ir_target_with_facts(
        &module,
        Target::X86_64Linux,
        false,
        facts_enabled(),
        SourceEmission {
            batch_steps: true,
            test_hooks: false,
            relocatable_sites: false,
            debug_lines: false,
            fixed_sites: &[],
        },
    )
    .unwrap();
    assert!(ir.contains("limit_enter_fast"));
    assert!(ir.contains("limit_exit_fast"));
    assert!(
        ir.lines()
            .any(|line| line.contains("@hirsel_core_limit_enter(") && line.contains(" cold"))
    );
    assert!(
        ir.lines()
            .any(|line| line.contains("@hirsel_core_limit_exit(") && line.contains(" cold"))
    );
    let cases = [0u64, 16, 32, 101]
        .into_iter()
        .map(|charge| Case {
            function: FuncId(0),
            args: vec![charge],
            limit: 100,
            injection: None,
        })
        .collect::<Vec<_>>();
    agree_cases(&module, &cases, true);
}
