#[test]
fn work_steps_and_partition_imports_match_cranelift_at_every_opt_level() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../core/core");
    let source = r#"
fn leaf_bump(x: u64) -> u64 { int.wrapping_add(x, 3u64) }
fn stepped_min(a: u64, b: u64) -> u64 {
    let m = if a < b { a } else { b }
    leaf_bump(m)
}
fn view_word(xs: Bytes, at: u64) -> u64 {
    let a: u64 = int.widen(xs[at])
    let b: u64 = int.widen(xs[at + 1u64])
    (a << 8u64) | b
}
fn unbounded_then_bounded(budget: u64, n: u64) -> u64 {
    // Runs WorkSteps with step_bounds.is_empty(): must not decrement or distort
    // any subsequent step bound.
    let mut xs: List[u64] = list.with_capacity(n)
    list.fill(mut xs, n, 7u64)
    let free_sum = list.sum(xs)
    match (bound steps budget {
        let mut acc = 0u64
        for i in 0u64 .. 8u64 {
            acc += stepped_min(i, 5u64)
        }
        acc + list.sum(xs)
    }) {
        Ok(total) => 1_000_000u64 + total + (free_sum & 15u64),
        Error(e) => e.steps,
    }
}
fn work_exact(budget: u64, n: u64) -> u64 {
    let mut xs: List[u64] = list.with_capacity(n)
    list.fill(mut xs, n, 3u64)
    let raw: Bytes = b"abcdefghij"
    match (bound steps budget {
        let mut acc = 0u64
        for i in 0u64 .. 4u64 {
            acc += view_word(raw, i) + stepped_min(i, 2u64)
        }
        acc + list.sum(xs)
    }) {
        Ok(v) => 10_000_000u64 + v,
        Error(e) => e.steps,
    }
}
fn work_across_slice(budget: u64) -> u64 {
    let mut xs: List[u64] = list.with_capacity(64)
    list.fill(mut xs, 64u64, 1u64)
    match (bound steps budget {
        let mut acc = 0u64
        for _ in 0u64 .. 65534u64 {}
        acc += list.sum(xs)
        acc += stepped_min(9u64, 4u64)
        acc
    }) {
        Ok(v) => 100_000u64 + v,
        Error(e) => e.steps,
    }
}
fn composite_map_hash(seed: u64) -> u64 {
    let mut words: Map[(u64, u64), u64] = map.new()
    let mut mixed: Map[(u64, u32, String), u64] = map.new()
    for i in 0u64 .. 16u64 {
        let tag = if i & 1u64 == 0u64 { "even" } else { "odd-key-long-enough" }
        map.insert(mut words, (seed + i, i * 5u64), i * 7u64 + 2u64)
        map.insert(mut mixed, (seed + i, int.truncate(i * 3u64), tag), i * 11u64 + 1u64)
    }
    let mut sum = 0u64
    for i in 0u64 .. 16u64 {
        let tag = if i & 1u64 == 0u64 { "even" } else { "odd-key-long-enough" }
        if let Some(v) = map.get(words, (seed + i, i * 5u64)) {
            sum += v
        }
        if let Some(v) = map.get(mixed, (seed + i, int.truncate(i * 3u64), tag)) {
            sum += v
        }
    }
    sum
}
"#;
    let (module, names) =
        hirsel_core_program_tests::SourceProgram::lower_with_core(source, None, &root);

    // Verify LLVM IR uses inline WorkSteps fast path and inline MapHash Start/AddWord/Finish.
    let ir_facts =
        emit_ir_for_test_with_facts(&module, Target::X86_64Linux, false, false, true).unwrap();
    verify_ir(&ir_facts);
    assert!(
        ir_facts.contains("work_steps_fast") && ir_facts.contains("work_steps_slow"),
        "expected inline WorkSteps fast/slow blocks in LLVM IR"
    );
    assert!(
        ir_facts.contains("@hirsel_core_work_steps("),
        "expected out-of-line hirsel_core_work_steps slow path in LLVM IR"
    );
    for forbidden in [
        "@hirsel_core_map_hash_start(",
        "@hirsel_core_map_hash_add_word(",
        "@hirsel_core_map_hash_finish(",
        "@hirsel_core_map_strong_start(",
    ] {
        assert!(
            !ir_facts.contains(forbidden),
            "expected {forbidden} to be lowered inline in LLVM IR"
        );
    }

    // Discover exact step thresholds from the reference evaluator, then test every
    // boundary (0, 1, total - 1, total, total + 1) across every engine and opt level.
    let find_threshold = |function: FuncId, extra: &[u64], ceiling: u64, ok_floor: u64| -> u64 {
        let mut lo = 0u64;
        let mut hi = ceiling;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let mut args = vec![mid];
            args.extend_from_slice(extra);
            let eval::Outcome::Returned(ref out) =
                eval::run(&module, function, &args, 1 << 20).outcome
            else {
                panic!("expected Returned outcome for threshold probe");
            };
            if out[0] >= ok_floor {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        lo
    };

    let mut cases = Vec::new();
    for (name, extra, ceiling, ok_floor) in [
        ("unbounded_then_bounded", &[0u64][..], 512, 1_000_000),
        ("unbounded_then_bounded", &[256u64][..], 512, 1_000_000),
        ("work_exact", &[0u64][..], 512, 10_000_000),
        ("work_exact", &[32u64][..], 512, 10_000_000),
        ("work_exact", &[33u64][..], 512, 10_000_000),
        ("work_exact", &[1024u64][..], 512, 10_000_000),
    ] {
        let function = names[name];
        let total = find_threshold(function, extra, ceiling, ok_floor);
        assert!(total > 1, "{name}{extra:?} threshold={total}");
        for budget in [0, 1, total - 1, total, total + 1] {
            let mut args = vec![budget];
            args.extend_from_slice(extra);
            cases.push(Case {
                function,
                args,
                limit: 1 << 20,
                injection: None,
            });
        }
    }
    let slice_total = find_threshold(names["work_across_slice"], &[], 70_000, 100_000);
    assert!(slice_total > 65_536, "slice_total={slice_total}");
    for budget in [
        0,
        65_535,
        65_536,
        65_537,
        slice_total - 1,
        slice_total,
        slice_total + 1,
    ] {
        cases.push(Case {
            function: names["work_across_slice"],
            args: vec![budget],
            limit: 1 << 20,
            injection: None,
        });
    }
    for seed in [0u64, 7, 12345] {
        cases.push(Case {
            function: names["composite_map_hash"],
            args: vec![seed],
            limit: 1 << 20,
            injection: None,
        });
    }

    let expected: Vec<_> = cases
        .iter()
        .map(|case| eval::run(&module, case.function, &case.args, case.limit).outcome)
        .collect();

    let exports: Vec<_> = [
        "unbounded_then_bounded",
        "work_exact",
        "work_across_slice",
        "composite_map_hash",
    ]
    .into_iter()
    .map(|name| names[name])
    .collect();

    // 1. Cranelift reference native build.
    let cranelift = module.cranelift_object("x86_64-unknown-linux-gnu", false, false, false);
    // 2. LLVM O0, O3, and full release.
    let llvm_o0 = hirsel_llvm_lazy::compile_ir(&ir_facts, false).unwrap();
    let llvm_o3 = hirsel_llvm_lazy::compile_ir(&ir_facts, true).unwrap();
    let llvm_release = module.llvm_program(Target::X86_64Linux, false, false, &exports);

    // 3. LLVM partitioned release (bound = 1 forces cross-partition cuts and imports).
    let target = Target::X86_64Linux;
    let facts = hirsel_core_ir::roles::Facts::new(&module);
    let export_names: Vec<String> = exports.iter().map(|&f| symbol(&module, f)).collect();
    let Ok(partition_irs) = hirsel_llvm_lazy::lower_release(
        (*module).clone(),
        &hirsel_core_ids::PackageId {
            name: "local".into(),
            version: "0".into(),
        },
        &facts,
        target,
        false,
        false,
        1,
        |_| (1, 1),
        tempfile::tempfile,
        &|partition: hirsel_llvm_lazy::ReleasePartition<'_>| partition.print(),
    ) else {
        panic!("partitioned release lowering failed");
    };
    assert!(
        partition_irs.len() > 1,
        "expected multiple partitions at bound=1, got {}",
        partition_irs.len()
    );
    let units: Vec<_> = partition_irs
        .iter()
        .map(|ir| hirsel_llvm_lazy::Unit::Text(ir.as_str()))
        .collect();
    let partitioned_parts = hirsel_llvm_lazy::emit_program_parts(
        &units,
        &export_names,
        target,
        1,
        &mut hirsel_llvm_lazy::Unheld,
        hirsel_llvm_lazy::Lend::None,
    )
    .unwrap();
    let merge_scratch = host_memory::NativeArtifacts::new();
    let mut part_paths = Vec::new();
    for (idx, bytes) in partitioned_parts.objects.iter().enumerate() {
        let path = merge_scratch.path().join(format!("part_{idx}.o"));
        std::fs::write(&path, bytes).unwrap();
        part_paths.push(path);
    }
    let merged_path = merge_scratch.path().join("partitioned.o");
    let mut merge = c_linker(target, false);
    merge.args(["-r", "-nostdlib"]);
    for path in &part_paths {
        merge.arg(path);
    }
    merge.arg("-o").arg(&merged_path);
    output(&mut merge);
    let llvm_partitioned = std::fs::read(&merged_path).unwrap();

    let ceiling_binding = r#"
extern int setenv(const char *, const char *, int);
__attribute__((constructor)) static void enable_work_ceiling(void) {
    setenv("HIRSEL_TEST_WORK_CEILING", "1", 1);
}
"#;
    for (label, mode, bindings, object) in [
        ("cranelift", Optimization::None, "", cranelift),
        ("llvm-o0", Optimization::None, "", llvm_o0),
        ("llvm-o3", Optimization::Speed, "", llvm_o3),
        (
            "llvm-release",
            Optimization::Speed,
            "",
            llvm_release.clone(),
        ),
        (
            "llvm-release-ceiling",
            Optimization::Speed,
            ceiling_binding,
            llvm_release,
        ),
        (
            "llvm-partitioned",
            Optimization::Speed,
            "",
            llvm_partitioned.clone(),
        ),
        (
            "llvm-partitioned-ceiling",
            Optimization::Speed,
            ceiling_binding,
            llvm_partitioned,
        ),
    ] {
        let reports = execute_object(&module, &cases, bindings, "", mode, Some(object));
        for ((case, report), want) in cases.iter().zip(reports).zip(&expected) {
            assert_eq!(
                &report.outcome, want,
                "{label}: function={:?} args={:?}",
                case.function, case.args
            );
        }
    }
}
