//! The flat engine against its oracle (COMPTIME-DIRECTION 3.2, E3): every run line
//! also runs on the pure core twice, on the flat engine and on the tree walker. The
//! two must end alike, with the same bytes charged, peak, steps, executed
//! instructions, failure chain (kinds, messages and sites) and destination bytes,
//! or stop with the same message. Both runs hash maps with one fixed key, since
//! a fresh key moves probe lengths and so the instruction count. How deep the host stack goes differs between the
//! engines, so a `Stack` failure (FAIL-17) or stop compares its outcome only.
use hirsel_core_eval as eval;
use hirsel_core_ir::{FuncId, Module};

type Facts = (u64, u64, u64, u64, Vec<String>, Option<Vec<u8>>);

fn run(
    module: &eval::PureModule<'_>,
    f: FuncId,
    args: &[u64],
    engine: eval::Engine,
) -> Result<(String, Option<Facts>), String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let input = eval::PureInput {
            engine,
            map_hash_key: Some([0x5a; 16]),
            ..eval::PureInput::default()
        };
        let r = eval::run_pure(module, f, args, input);
        let stack = r.chain.iter().any(|cause| cause.starts_with("Stack"));
        let facts = (!stack).then_some((
            r.used,
            r.peak_reserved,
            r.steps,
            r.instructions,
            r.chain,
            r.destination,
        ));
        (format!("{:?}", r.outcome), facts)
    }))
    .map_err(|stop| {
        let why = stop.downcast_ref::<String>().map(String::as_str);
        why.or_else(|| stop.downcast_ref::<&str>().copied())
            .unwrap_or("no message")
            .to_owned()
    })
}

pub(super) fn agree(module: &Module, f: FuncId, args: &[u64], call: &str) -> Option<String> {
    let module = eval::PureModule::new(module);
    let tree = run(&module, f, args, eval::Engine::Tree);
    let flat = run(&module, f, args, eval::Engine::Flat);
    (flat != tree)
        .then(|| format!("run {call}: the flat engine gave {flat:?}, the tree walker {tree:?}"))
}

#[test]
fn zst_list_and_literal_capacity() {
    let fixture = super::root().join("cases/body/list-zst-literal-capacity.hirsel");
    let failures = super::run_case(&fixture);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn raw_string_line_bytes() {
    use hirsel_core_syntax::{ParseMode, Symbols, format_verified, parse};
    let fixture = super::root().join("cases/body/raw-string-lines.hirsel");
    let source = std::fs::read_to_string(&fixture).unwrap();
    let mode = ParseMode::Source;
    let mut symbols = Symbols::default();
    for source in [source.clone(), source.replace('\n', "\r\n")] {
        let failures = super::run_source_case(&fixture, source.clone());
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        let parsed = parse(&source, mode, &mut symbols);
        let formatted = format_verified(&parsed, mode, &mut symbols)
            .unwrap()
            .unwrap();
        let parsed = parse(&formatted, mode, &mut symbols);
        assert_eq!(
            format_verified(&parsed, mode, &mut symbols).unwrap(),
            Some(formatted)
        );
    }
    for (source, bad) in [
        ("const BAD: String = #|inline\n", "#|"),
        ("const BAD: String =\n    #|a\u{202e}b\n", "\u{202e}"),
    ] {
        let parsed = parse(source, mode, &mut symbols);
        let diagnostics: Vec<_> = parsed
            .diagnostics
            .iter()
            .map(|d| &source[d.primary.start as usize..d.primary.end as usize])
            .collect();
        assert_eq!(diagnostics, [bad], "{source:?}");
    }
}

#[test]
fn format_literal_bytes_and_admission() {
    use hirsel_core_syntax::{ParseMode, Symbols, format_verified, parse};
    let root = super::root().join("cases/body");
    let fixture = root.join("format-literal.hirsel");
    let mut failures = super::run_case(&fixture);
    failures.extend(super::run_case(&root.join("format-literal-refused.hirsel")));
    assert!(failures.is_empty(), "{}", failures.join("\n"));

    let mode = ParseMode::Source;
    let mut symbols = Symbols::default();
    let source = std::fs::read_to_string(fixture).unwrap();
    let parsed = parse(&source, mode, &mut symbols);
    let formatted = format_verified(&parsed, mode, &mut symbols)
        .unwrap()
        .unwrap();
    let parsed = parse(&formatted, mode, &mut symbols);
    assert_eq!(
        format_verified(&parsed, mode, &mut symbols).unwrap(),
        Some(formatted)
    );

    for (literal, rule, bad) in [
        (r#""\(x + )suffix""#, "LANG-3", ")"),
        (r#""\(x:.2f""#, "LANG-3", "\\("),
        (r#""\()""#, "LANG-3", ")"),
        (r#""\(x:.2q)""#, "LANG-3", ":.2q"),
        (
            r#""\(x:018446744073709551616d)""#,
            "LANG-3",
            ":018446744073709551616d",
        ),
        ("\"\\(x // closer is in comment )\n", "LANG-3", "\\("),
        ("\"\\(\n", "LANG-3", "\\("),
        (r#""\(x""#, "LANG-3", "\\("),
        (r#"b"\(x)""#, "LANG-3", "\\("),
        (r#"'\('"#, "LANG-3", "'\\('"),
        ("\"\\(x:\u{202e}d)\"", "LANG-1", "\u{202e}"),
        ("\"\\(x)\u{2066}\"", "LANG-1", "\u{2066}"),
    ] {
        let source = format!("fn f() {{ {literal} }}");
        let parsed = parse(&source, mode, &mut symbols);
        let diagnostics: Vec<_> = parsed
            .diagnostics
            .iter()
            .map(|d| {
                (
                    d.rule.as_str(),
                    &source[d.primary.start as usize..d.primary.end as usize],
                )
            })
            .collect();
        assert_eq!(diagnostics, [(rule, bad)], "{source}");
    }
}

pub(super) fn app_functions(
    path: &std::path::Path,
    module: &Module,
) -> std::collections::HashMap<String, FuncId> {
    let functions: std::collections::HashMap<_, _> = module
        .functions
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let key = &module.instances[f.instance.index()];
            (key.definition.package_is("app", "1") && key.arguments.is_empty() && f.body.is_some())
                .then(|| (key.definition.0.name.clone(), FuncId(i as u32)))
        })
        .collect();
    if path.file_stem().is_some_and(|name| name == "list-slice") {
        let mut test = module.clone();
        let recipes = hirsel_core_layout::compute(&test.types).unwrap();
        hirsel_core_ir::extent::specialize_view_results(&mut test, &recipes);
        hirsel_core_ir::wf::specialized_module(&test).unwrap();
        for name in [
            "row_of",
            "shared_row",
            "forwarded_row",
            "element_row",
            "mounted",
            "tree_page",
            "forest_page",
        ] {
            let f = &test.functions[functions[name].index()];
            if !matches!(
                test.signatures[f.signature.index()].results.as_slice(),
                [hirsel_core_ir::Ty::Ptr(_)]
            ) {
                let printed = hirsel_core_ir::text::print(module);
                let marker = format!("fn f{} =", functions[name].0);
                let body = printed
                    .split_once(&marker)
                    .unwrap()
                    .1
                    .split_once("\n}")
                    .unwrap()
                    .0;
                panic!("{name} copied a projected row: {body}");
            }
        }
        // Reading one u64 through a field and an index of an unbound result moves
        // eight bytes: a copy here is the whole array, taken before the index.
        for name in ["mounted_element", "grid_element"] {
            let body = test.functions[functions[name].index()]
                .body
                .as_ref()
                .unwrap();
            assert!(
                !body
                    .insts
                    .iter()
                    .any(|i| matches!(i, hirsel_core_ir::Inst::Copy { .. })),
                "{name} copied the row it reads one element of"
            );
        }
        let applied = hirsel_core_ir::returnable::apply(&mut test);
        hirsel_core_ir::wf::specialized_module(&test).unwrap();
        for name in ["read_published", "shared_parent", "read_page"] {
            assert!(
                applied.represented.contains(&functions[name]),
                "{name} lost its returnable wait"
            );
        }
    }
    functions
}

#[test]
fn guarded_pattern_selection() {
    let root = super::root().join("cases");
    for path in [
        "patterns/or-pattern.hirsel",
        "patterns/or-pattern-binder.hirsel",
        "patterns/or-pattern-slots.hirsel",
        "patterns/or-pattern-missing.hirsel",
        "patterns/or-pattern-product.hirsel",
        "patterns/if-let-guard.hirsel",
        "patterns/if-let-guard-move.hirsel",
        "patterns/condition-let.hirsel",
        "patterns/guards.hirsel",
        "patterns/guard-move.hirsel",
        "patterns/guard-not-exhaustive.hirsel",
        "patterns/missing-nested.hirsel",
        "patterns/tuple-missing.hirsel",
        "patterns/taken-arm-loop-return.hirsel",
        "patterns/taken-join.hirsel",
        "own/view-join-if-let.hirsel",
        "own/view-join-guard.hirsel",
    ] {
        let failures = super::run_case(&root.join(path));
        assert!(failures.is_empty(), "{path}: {}", failures.join("\n"));
    }
}
