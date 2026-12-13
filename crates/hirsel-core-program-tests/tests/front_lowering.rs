use hirsel_core_program_tests::SourceProgram;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

hirsel_guard::install!();
include!("support/front_cases.rs");

#[test]
fn lazy_failure_expressions() {
    let source = include_str!("../../../core/front/cases/body/lazy-failure-expressions.hirsel");
    let (program, names) = SourceProgram::lower(source, None);
    for (name, arg, value) in [
        ("asserted", 2, 2),
        ("owned_message", 0, 3),
        ("result_value", 0, 501),
        ("result_value", 1, 17),
        ("option_value", 0, 501),
        ("option_value", 1, 19),
        ("option_nullary", 1, 29),
        ("owned_variant", 0, 5),
        ("owned_variant", 1, 23),
    ] {
        let report = hirsel_core_eval::run(&program, names[name], &[arg], 1_000_000);
        assert_eq!(
            report.outcome,
            hirsel_core_eval::Outcome::Returned(vec![value]),
            "{name}({arg})"
        );
        assert_eq!(report.used, 0, "{name}({arg})");
    }
}

#[test]
fn tuple_of_view_call_results_lowers_checked() {
    let (program, names) = SourceProgram::lower(
        r#"
fn part(input: Bytes, lo: u64, hi: u64) -> View[Bytes] in input noalloc {
    list.slice(input, lo, hi)
}

fn headers(input: Bytes, found: bool) -> Option[(View[Bytes], View[Bytes])] in input noalloc {
    if !found {
        return None
    }
    Some((part(input, 0, 1), part(input, 1, 3)))
}

fn observed() -> u64 {
    let input: Bytes = b"abc"
    let (name, value) = option.unwrap(headers(input, true))
    if name[0] == 97u8 && value[0] == 98u8 && value[1] == 99u8 { 1 } else { 0 }
}
"#,
        None,
    );
    let report = hirsel_core_eval::run(&program, names["observed"], &[], 1_000_000);
    assert_eq!(report.outcome, hirsel_core_eval::Outcome::Returned(vec![1]));
}

#[test]
fn scoped_closure_capturing_cell_lowers_checked() {
    let (program, names) = SourceProgram::lower(
        r#"
fn run_callback(f: scoped fn(u64) -> ()) {
    f(10)
    f(32)
}

fn observed() -> u64 {
    let items: core.Cell[List[u64]] = cell.new(list.new())
    let slot: core.Cell[Option[List[u64]]] = cell.new(Some(list.new()))
    run_callback(scoped fn(n: u64) -> () {
        cell.with(items, n, fn(mut xs: List[u64], take x: u64) {
            list.push(mut xs, x)
        })
        match cell.replace(slot, None) {
            Some(take xs) => {
                cell.with(items, list.len(xs), fn(mut all: List[u64], take extra: u64) {
                    list.push(mut all, extra)
                })
            },
            None => (),
        }
    })
    let final_items = cell.into_inner(take items)
    final_items[0] + final_items[1] + final_items[2]
}
"#,
        None,
    );
    let report = hirsel_core_eval::run(&program, names["observed"], &[], 1_000_000);
    assert_eq!(
        report.outcome,
        hirsel_core_eval::Outcome::Returned(vec![42])
    );
    assert_eq!(report.used, 0);
}

#[test]
fn every_front_run_case_lowers_checked() {
    let repo = hirsel_core_program_tests::repo();
    let paths = front_run_paths();
    let next = AtomicUsize::new(0);
    let cases = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    // Each case re-checks the core packages, so the cases lower on parallel workers.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(path) = paths.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let case = path
                        .strip_prefix(&repo)
                        .unwrap_or(path)
                        .display()
                        .to_string();
                    let source = match std::fs::read_to_string(path) {
                        Ok(source) => source,
                        Err(error) => {
                            failures.lock().unwrap().push(format!("{case}: {error}"));
                            continue;
                        }
                    };
                    if !source
                        .lines()
                        .any(|line| line.trim_start().starts_with("// expect: run "))
                    {
                        continue;
                    }
                    cases.fetch_add(1, Ordering::Relaxed);
                    if let Err(panic) =
                        std::panic::catch_unwind(|| SourceProgram::lower(&source, Some("main")))
                    {
                        let error = panic
                            .downcast_ref::<String>()
                            .map(String::as_str)
                            .or_else(|| panic.downcast_ref::<&str>().copied())
                            .unwrap_or("non-string lowering panic");
                        failures.lock().unwrap().push(format!("{case}: {error}"));
                    }
                }
            });
        }
    });
    let mut failures = failures.into_inner().unwrap();
    failures.sort();
    assert!(
        failures.is_empty(),
        "{} Front run case(s) failed to lower:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(cases.into_inner() > 0, "no Front run cases found");
}

#[test]
fn explicit_region_of_a_finished_value() {
    use hirsel_core_ir::{Held, Kept, KeptFrom, Loan, Param, Pointee, TokenKind, wf};
    let path =
        hirsel_core_program_tests::repo().join("core/front/cases/body/instance-anchored.hirsel");
    let (program, names) =
        SourceProgram::lower(&std::fs::read_to_string(path).unwrap(), Some("main"));
    let mut module = (*program).clone();
    let sig = module.functions[names["make_text"].index()].signature;
    let signature = &mut module.signatures[sig.index()];
    let Param::Borrow {
        pt,
        loan: Loan::View,
    } = signature.params[0]
    else {
        panic!("region parameter: {:?}", signature.params);
    };
    assert_eq!(
        module.pointees[pt.index()],
        Pointee::Token(TokenKind::Region)
    );
    assert!(signature.dest.is_some());
    assert_eq!(
        signature.anchors,
        [Kept {
            fields: vec![],
            into: Held::Result,
            from: KeptFrom::Region(0)
        }]
    );
    signature.anchors[0].from = KeptFrom::Place(0);
    match wf::module_with_budget(
        &module,
        &hirsel_core_ir::decode::DecodeBudget::listed(1 << 20).debit(),
    ) {
        Err(wf::Error::Own(r)) => assert_eq!(r.kind, wf::RefusalKind::AnchorNotAddress),
        other => panic!("place anchor on make_text's region: {other:?}"),
    }
}

#[test]
fn region_of_a_completed_writer_element() {
    use hirsel_core_ir::{Held, Kept, KeptFrom, Loan, Param, Pointee, TokenKind};
    for (generics, params, caller, handle, witness, loan) in [
        (
            "",
            "r: Region, mut w: Writer[IndexedSpan[J], in r]",
            "",
            1,
            0,
            Loan::Mut,
        ),
        (
            "[in r]",
            "mut w: Writer[IndexedSpan[J], in r]",
            "fn entry(r: Region, mut w: Writer[IndexedSpan[J], in r]) -> Option[View[J]] in r { last_j(mut w) }",
            0,
            1,
            Loan::Mut,
        ),
        (
            "[in r]",
            "w: Writer[IndexedSpan[J], in r]",
            "fn entry(r: Region, w: Writer[IndexedSpan[J], in r]) -> Option[View[J]] in r { last_j(w) }",
            0,
            1,
            Loan::View,
        ),
    ] {
        for (helper, expression) in [
            ("last_j", "writer.last_completed(w)"),
            ("first_j", "writer.completed(w, 0)"),
        ] {
            let caller = caller.replace("last_j", helper);
            let source = format!(
                r#"
@compact(u16)
type J = Null | Num(u64) | Str(Text) | Arr(IndexedSpan[J])
fn {helper}{generics}({params}) -> Option[View[J]] in r {{ {expression} }}
{caller}
"#
            );
            let (program, _) = SourceProgram::lower(&source, None);
            let (index, f) = program
                .functions
                .iter()
                .enumerate()
                .find(|(_, f)| {
                    f.body.is_some()
                        && program.instances[f.instance.index()].definition.0.name == helper
                })
                .unwrap();
            let sig = &program.signatures[f.signature.index()];
            assert!(sig.dest.is_some());
            assert!(
                matches!(sig.params[handle], Param::Borrow { pt, loan: actual }
            if actual == loan && matches!(program.pointees[pt.index()], Pointee::Writer(_)))
            );
            assert!(
                matches!(sig.params[witness], Param::Borrow { pt, loan: Loan::View }
            if program.pointees[pt.index()] == Pointee::Token(TokenKind::Region))
            );
            let keeps = [Held::Result, Held::Input(handle as u32)];
            assert_eq!(
                sig.anchors,
                keeps.map(|into| Kept {
                    into,
                    fields: vec![],
                    from: KeptFrom::Region(witness as u32),
                })
            );
            for remove in keeps {
                let mut unbound = (*program).clone();
                // The read-loan helper and the lookup instruction can share one
                // interned ABI. Change the helper and its callers as one declaration.
                let mut changed = sig.clone();
                changed.anchors.retain(|a| a.into != remove);
                let signature = hirsel_core_ir::SigId(unbound.signatures.len() as u32);
                unbound.signatures.push(changed);
                unbound.functions[index].signature = signature;
                for body in unbound.functions.iter_mut().filter_map(|f| f.body.as_mut()) {
                    for call in &mut body.calls {
                        if matches!(call.callee, hirsel_core_ir::Callee::Direct(id) if id.index() == index)
                        {
                            call.signature = signature;
                        }
                    }
                }
                unbound.intern();
                let err = hirsel_core_ir::wf::module_with_budget(
                    &unbound,
                    &hirsel_core_ir::decode::DecodeBudget::listed(1 << 20).debit(),
                )
                .unwrap_err();
                assert!(
                    matches!(err, hirsel_core_ir::wf::Error::Own(ref r)
                if r.kind == hirsel_core_ir::wf::RefusalKind::BorrowEscape),
                    "removing {remove:?} from {helper}({params}): {err:?}"
                );
            }
        }
    }
}

#[test]
fn text_writer_appends_use_the_checked_mutable_frame() {
    use hirsel_core_ir::{Callee, RtOp};
    let (program, _) = SourceProgram::lower(
        r#"
fn put[in r](mut w: Writer[Text, in r], s: String, c: char) -> Result[(), BuildError] {
    writer.push(mut w, s)?
    writer.scalar(mut w, c)
}
fn entry(r: Region, mut w: Writer[Text, in r], s: String, c: char) -> Result[(), BuildError] {
    put(mut w, s, c)
}
"#,
        None,
    );
    let put = program
        .functions
        .iter()
        .find(|f| {
            f.body.is_some() && program.instances[f.instance.index()].definition.0.name == "put"
        })
        .unwrap()
        .body
        .as_ref()
        .unwrap();
    let ops: Vec<_> = put
        .calls
        .iter()
        .filter_map(|call| match call.callee {
            Callee::Runtime(op @ (RtOp::WriterPush { .. } | RtOp::WriterScalar)) => Some(op),
            _ => None,
        })
        .collect();
    assert!(
        matches!(
            ops.as_slice(),
            [RtOp::WriterPush { .. }, RtOp::WriterScalar]
        ),
        "{ops:?}"
    );
}

#[test]
fn text_writer_close_consumes_the_frame_and_returns_the_receipt() {
    use hirsel_core_ir::{Callee, Param, Pointee, RtOp};
    for target in ["Text", "SeqSpan[u8]", "IndexedSpan[Text]"] {
        let source = r#"
fn done[in r](take w: Writer[Text, in r]) -> Result[Child[Text], BuildError] {
    writer.close(take w)
}
fn entry(r: Region, take w: Writer[Text, in r]) -> Result[Child[Text], BuildError] {
    done(take w)
}
"#
        .replace("Text", target);
        let (program, _) = SourceProgram::lower(&source, None);
        let body = program
            .functions
            .iter()
            .find(|f| {
                f.body.is_some()
                    && program.instances[f.instance.index()].definition.0.name == "done"
            })
            .unwrap()
            .body
            .as_ref()
            .unwrap();
        let closes: Vec<_> = body
            .calls
            .iter()
            .filter(|c| match target {
                "Text" => c.callee == Callee::Runtime(RtOp::WriterCloseText),
                _ => matches!(c.callee, Callee::Runtime(RtOp::WriterCloseSequence { .. })),
            })
            .collect();
        assert_eq!(closes.len(), 1);
        let params = &program.signatures[closes[0].signature.index()].params;
        assert!(
            matches!(params[0],Param::Own(pt) if matches!(program.pointees[pt.index()], Pointee::Writer(_)))
        );
    }
}

#[test]
fn sequence_append_invokes_a_typed_child_callback() {
    use hirsel_core_ir::{Callee, RtOp};
    let (program, _) = SourceProgram::lower(
        r#"
fn put[in r](mut w: Writer[SeqSpan[u8], in r]) -> Result[(), BuildError] {
    writer.append(mut w, scoped fn(take child: Writer[u8,in r]) -> Result[Child[u8], BuildError] {
        emit(take child, 42u8)
    })
}
fn entry(r: Region, mut w: Writer[SeqSpan[u8], in r]) -> Result[(), BuildError] {
    put(mut w)
}
"#,
        None,
    );
    let put = program
        .functions
        .iter()
        .find(|f| {
            f.body.is_some() && program.instances[f.instance.index()].definition.0.name == "put"
        })
        .unwrap()
        .body
        .as_ref()
        .unwrap();
    assert!(
        put.calls
            .iter()
            .any(|c| matches!(c.callee, Callee::Runtime(RtOp::WriterAppend { .. })))
    );
}

#[test]
fn scalar_emit_requires_the_matching_writer_and_scalar() {
    use hirsel_core_ir::{Callee, RtOp, Scalar};
    let (program, _) = SourceProgram::lower(
        r#"
fn put[in r](take w: Writer[char, in r], c: char) -> Result[Child[char], BuildError] {
    emit(take w, c)
}
fn entry(r: Region, take w: Writer[char, in r], c: char) -> Result[Child[char], BuildError] {
    put(take w, c)
}
"#,
        None,
    );
    let put = program
        .functions
        .iter()
        .find(|f| {
            f.body.is_some() && program.instances[f.instance.index()].definition.0.name == "put"
        })
        .unwrap();
    let call = put
        .body
        .as_ref()
        .unwrap()
        .calls
        .iter()
        .find(|c| c.callee == Callee::Runtime(RtOp::WriterEmitLeaf(Scalar::Char)))
        .unwrap();
    let sig = &program.signatures[call.signature.index()];
    assert!(!RtOp::WriterEmitLeaf(Scalar::U32).check_call_sig(&program, &[], sig));
}

#[test]
fn implicit_writer_results_keep_their_region_witness() {
    use hirsel_core_ir::{Held, Kept, KeptFrom, Loan, Param, Pointee, TokenKind};
    let path = hirsel_core_program_tests::repo().join("core/front/cases/stream-completed.hirsel");
    let (program, _) = SourceProgram::lower(&std::fs::read_to_string(path).unwrap(), Some("main"));
    for name in ["first_j", "last_j"] {
        let f = program
            .functions
            .iter()
            .find(|f| {
                f.body.is_some() && program.instances[f.instance.index()].definition.0.name == name
            })
            .expect(name);
        let sig = &program.signatures[f.signature.index()];
        assert!(sig.dest.is_some());
        let Some(Param::Borrow {
            pt,
            loan: Loan::View,
        }) = sig.params.get(1)
        else {
            panic!("{name} has no hidden witness: {sig:?}");
        };
        assert_eq!(
            program.pointees[pt.index()],
            Pointee::Token(TokenKind::Region)
        );
        assert_eq!(
            sig.anchors,
            [
                Kept {
                    into: Held::Result,
                    from: KeptFrom::Region(1),
                    fields: vec![]
                },
                Kept {
                    into: Held::Input(0),
                    from: KeptFrom::Region(1),
                    fields: vec![]
                }
            ]
        );
    }
}

#[test]
fn loop_joined_slice_views_and_captured_cells_lower_checked() {
    let source = r#"
fn use_bytes(b: Bytes) -> u64 {
    list.len(b)
}

fn next_bytes(i: u64) -> Bytes {
    if i == 0u64 { b"abcdef" } else { b"xyz" }
}

fn loop_slice_join(flag: bool) -> u64 {
    let mut total = 0u64
    let mut i = 0u64
    while i < 3u64 limit 4 {
        let row = next_bytes(i)
        let piece = if flag && list.len(row) > 2u64 {
            list.slice(row, 1u64, list.len(row) - 1u64)
        } else {
            view row
        }
        total += use_bytes(piece)
        i += 1u64
    }
    total
}

fn apply(body: scoped[view] fn() -> u64) -> u64 {
    body()
}

fn captured_cell_replace() -> u64 {
    let held: Cell[Option[Bytes]] = cell.new(Some(b"hello"))
    apply(scoped fn() -> u64 {
        match cell.replace(held, None) {
            Some(take b) => list.len(b),
            None => 0u64,
        }
    })
}
"#;
    let (program, _) = SourceProgram::lower(source, Some("main"));
    hirsel_core_ir::wf::module(&program)
        .expect("loop-joined slice views and captured cells must verify");
}

#[test]
fn forwarding_a_locator_passes_its_region_witness() {
    use hirsel_core_ir::{Held, Kept, KeptFrom, Loan, Param, Pointee, TokenKind};
    let (program, _) = SourceProgram::lower(
        r#"
fn relay[in r](take x: Text in r) -> Text in r { x }
fn forward[in r](take x: Text in r) -> Text in r { relay(take x) }
fn entry(r: Region, take x: Text in r) -> Text in r { forward(take x) }
"#,
        None,
    );
    for name in ["relay", "forward"] {
        let function = program
            .functions
            .iter()
            .find(|f| {
                f.body.is_some() && program.instances[f.instance.index()].definition.0.name == name
            })
            .expect(name);
        let sig = &program.signatures[function.signature.index()];
        let [
            _,
            Param::Borrow {
                pt,
                loan: Loan::View,
            },
        ] = sig.params.as_slice()
        else {
            panic!("missing region witness in {name}: {sig:?}");
        };
        assert_eq!(
            program.pointees[pt.index()],
            Pointee::Token(TokenKind::Region)
        );
        assert_eq!(
            sig.anchors,
            [Held::Result, Held::Input(0)].map(|into| Kept {
                into,
                fields: vec![],
                from: KeptFrom::Region(1),
            })
        );
    }
}

#[test]
fn forwarding_a_writer_passes_its_capability_and_region() {
    use hirsel_core_ir::{Held, Kept, KeptFrom, Loan, Param, Pointee, TokenKind};
    use hirsel_core_layout::FieldTy;
    let (program, _) = SourceProgram::lower(
        r#"
fn inspect[in r](w: Writer[SeqSpan[u8], in r]) -> u64 { 7u64 }
fn relay[in r](mut w: Writer[SeqSpan[u8], in r]) -> u64 { inspect(w) }
fn entry(r: Region, take w: Writer[SeqSpan[u8], in r]) -> u64 { relay(mut w) }
"#,
        None,
    );
    for (name, loan) in [
        ("entry", None),
        ("relay", Some(Loan::Mut)),
        ("inspect", Some(Loan::View)),
    ] {
        let f = program
            .functions
            .iter()
            .find(|f| {
                f.body.is_some() && program.instances[f.instance.index()].definition.0.name == name
            })
            .expect(name);
        let sig = &program.signatures[f.signature.index()];
        let (handle_position, region_position) = if name == "entry" { (1, 0) } else { (0, 1) };
        let handle = sig.params[handle_position];
        let Param::Borrow {
            pt: region,
            loan: Loan::View,
        } = sig.params[region_position]
        else {
            panic!("unexpected parameters in {name}: {:?}", sig.params);
        };
        let writer = match (handle, loan) {
            (Param::Own(pt), None) => pt,
            (Param::Borrow { pt, loan: actual }, Some(expected)) if actual == expected => pt,
            other => panic!("unexpected writer mode in {name}: {other:?}"),
        };
        assert_eq!(
            program.pointees[writer.index()],
            Pointee::Writer(FieldTy::SeqSpan(Box::new(FieldTy::Scalar(
                hirsel_core_ir::Scalar::U8
            ))))
        );
        assert_eq!(
            program.pointees[region.index()],
            Pointee::Token(TokenKind::Region)
        );
        assert_eq!(
            sig.anchors,
            [Kept {
                into: Held::Input(handle_position as u32),
                from: KeptFrom::Region(region_position as u32),
                fields: vec![]
            }]
        );
    }
}

#[test]
fn replacing_a_mutable_text_field_keeps_its_region_on_return() {
    use hirsel_core_ir::{Held, KeptFrom};
    let (program, _) = SourceProgram::lower(
        r#"
scoped type Cursor[in r] { input: View[Text in r] in r }
fn replace[in r](mut c: Cursor[in r], t: Text in r) {
    c = Cursor(input: view t)
}
fn entry(r: Region, mut c: Cursor[in r], t: Text in r) { replace(mut c, t) }
"#,
        None,
    );
    let f = program
        .functions
        .iter()
        .find(|f| {
            f.body.is_some() && program.instances[f.instance.index()].definition.0.name == "replace"
        })
        .unwrap();
    let sig = &program.signatures[f.signature.index()];
    assert!(
        sig.anchors
            .iter()
            .any(|k| k.into == Held::Param(0) && k.from == KeptFrom::Region(2))
    );
}

#[test]
fn completed_plain_elements_lower_to_bounded_reads() {
    use hirsel_core_ir::{Callee, RtOp};
    for elem in ["u64", "Pair"] {
        let source = r#"
type Pair { a: u8, b: u64 }
fn at[in r](w: Writer[SeqSpan[E], in r]) -> Option[View[E]] in r {
    writer.completed(w, 1)
}
fn last[in r](w: Writer[SeqSpan[E], in r]) -> Option[View[E]] in r {
    writer.last_completed(w)
}
fn entry(r: Region, w: Writer[SeqSpan[E], in r]) -> Option[View[E]] in r {
    match at(w) {
        Some(x) => Some(x),
        None => last(w)
    }
}
"#
        .replace("[E]", &format!("[{elem}]"));
        let (program, _) = SourceProgram::lower(&source, None);
        for (name, last) in [("at", false), ("last", true)] {
            let body = program
                .functions
                .iter()
                .find_map(|f| {
                    (program.instances[f.instance.index()].definition.0.name == name)
                        .then_some(f.body.as_ref())
                        .flatten()
                })
                .expect(name);
            assert!(body.calls.iter().any(|c| matches!(c.callee, Callee::Runtime(RtOp::WriterPlain { last: op, .. }) if op == last)));
        }
    }
}

#[test]
fn sequence_index_build_and_clone_write_typed_offset_locators() {
    use hirsel_core_ir::{Callee, RtOp};
    let (program, _) = SourceProgram::lower(
        r#"
fn run(r: Region, xs: SeqSpan[u64] in r) -> u64 {
    let first = seq.index_in(r, xs)
    let second: SeqIndex[u64, in r] in r = clone_in(r, first)
    match seq.get(second, 1) {
        Some(x) => x,
        None => 0
    }
}
"#,
        None,
    );
    let body = program
        .functions
        .iter()
        .find_map(|f| {
            (program.instances[f.instance.index()].definition.0.name == "run")
                .then_some(f.body.as_ref())
                .flatten()
        })
        .unwrap();
    let inputs: Vec<_> = body
        .calls
        .iter()
        .filter_map(|call| {
            let Callee::Runtime(RtOp::SequenceOffsets { input, output }) = call.callee else {
                return None;
            };
            Some((input, output))
        })
        .collect();
    let [(sequence, offsets), (table, copied)] = inputs.as_slice() else {
        panic!("SeqIndex build and clone lost their closed calls: {inputs:?}");
    };
    assert_ne!(sequence, offsets);
    assert_eq!(offsets, table);
    assert_eq!(table, copied);
}

#[test]
fn compact_projection_selects_a_typed_field_after_a_variable_sibling() {
    use hirsel_core_ir::{Callee, RtOp};
    let (program, _) = SourceProgram::lower(
        r#"
@compact(u16) type PairText { first: Text, second: Text }
fn run(p: PairText) -> u64 { text.len(p.second) }
"#,
        None,
    );
    let body = program
        .functions
        .iter()
        .find_map(|f| {
            (program.instances[f.instance.index()].definition.0.name == "run")
                .then_some(f.body.as_ref())
                .flatten()
        })
        .unwrap();
    assert!(body.calls.iter().any(|c| matches!(
        c.callee,
        Callee::Runtime(RtOp::LocatorField {
            case: 0,
            field: 1,
            ..
        })
    )));
}

#[test]
fn optional_backward_link_projects_a_typed_target() {
    let (program, _) = SourceProgram::lower(
        r#"
@compact(u32) type Node { n: u64, previous: Option[Link[Node]] }
fn run(p: Node) -> u64 { match p.previous { Some(prev) => prev.n, None => 0u64 } }
"#,
        None,
    );
    let body = program
        .functions
        .iter()
        .find_map(|f| {
            (program.instances[f.instance.index()].definition.0.name == "run")
                .then_some(f.body.as_ref())
                .flatten()
        })
        .unwrap();
    assert!(body.calls.iter().any(|c| matches!(
        c.callee,
        hirsel_core_ir::Callee::Runtime(hirsel_core_ir::RtOp::LocatorField {
            case: 0,
            field: 1,
            ..
        })
    )));
}

#[test]
fn nested_sequence_lookup_projects_an_element_at_the_parent_width() {
    use hirsel_core_ir::{Callee, RtOp};
    let (program, _) = SourceProgram::lower(
        r#"
@compact(u16)
type Article { title: Text }
fn run(xs: IndexedSpan[Article], i: u64) -> u64 {
    match indexed.get(xs, i) {
        Some(a) => text.len(a.title),
        None => 0u64,
    }
}
"#,
        None,
    );
    assert!(
        program
            .functions
            .iter()
            .filter_map(|f| f.body.as_ref())
            .flat_map(|b| &b.calls)
            .any(|c| matches!(c.callee, Callee::Runtime(RtOp::LocatorElement { .. })))
    );
}

#[test]
fn match_arm_slice_then_take_runs_checked() {
    let (program, names) = SourceProgram::lower(
        r#"
type Board {
    id: String,
    slug: String,
    tag: Bytes,
    raw: Bytes,
}

fn build(hit: bool, nested: bool, take board_id: String, take raw: Bytes) -> Board {
    let base_slug = string.from("alpha")
    let opt: Option[u64] = if hit { Some(1u64) } else { None }
    let inner: Option[u64] = if nested { Some(2u64) } else { None }
    let final_slug = match opt {
        None => take base_slug,
        Some(_) => {
            let mut suff = string.from(base_slug)
            string.push(mut suff, "-")
            match inner {
                Some(_) => string.push(mut suff, string.slice(board_id, 4u64, 10u64)),
                None => string.push(mut suff, string.slice(board_id, 0u64, 4u64)),
            }
            take suff
        },
    }
    let tag = match inner {
        Some(_) => {
            let mut b: Bytes = list.new()
            list.append(mut b, list.slice(raw, 1u64, 4u64))
            take b
        },
        None => clone(raw),
    }
    Board(id: take board_id, slug: take final_slug, tag: take tag, raw: take raw)
}

fn check(hit: u64, nested: u64) -> u64 {
    let b = build(hit != 0u64, nested != 0u64, string.from("brd_0123456789abcdef"), b"abcdef")
    let slug_ok = if hit == 0u64 {
        b.slug == "alpha"
    } else if nested != 0u64 {
        b.slug == "alpha-012345"
    } else {
        b.slug == "alpha-brd_"
    }
    let tag_ok = if nested != 0u64 {
        list.len(b.tag) == 3u64 && b.tag[0] == 98u8 && b.tag[2] == 100u8
    } else {
        list.len(b.tag) == 6u64 && b.tag[0] == 97u8
    }
    if slug_ok && tag_ok && b.id == "brd_0123456789abcdef" && list.len(b.raw) == 6u64 {
        1u64
    } else {
        0u64
    }
}
"#,
        None,
    );
    for (hit, nested) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let report = hirsel_core_eval::run(&program, names["check"], &[hit, nested], 1_000_000);
        assert_eq!(
            report.outcome,
            hirsel_core_eval::Outcome::Returned(vec![1]),
            "hit={hit} nested={nested}"
        );
        assert_eq!(report.used, 0, "hit={hit} nested={nested}");
    }
}

#[path = "support/posted_register.rs"]
mod posted_register;

#[path = "support/helper_proofs.rs"]
mod helper_proofs;
