use super::*;
use hirsel_core_ids::PackageId;
use hirsel_core_syntax::{ParseMode, Symbols, SyntaxFile, parse};
use std::sync::Arc;
fn package(name: &str) -> PackageId {
    PackageId {
        name: name.into(),
        version: "1".into(),
    }
}
type Files = Vec<(ModuleId, SyntaxFile, SourceId)>;
fn fixture(sources: &[(&str, &str)]) -> (NameIndex, Files) {
    packages(
        &sources
            .iter()
            .map(|&(m, s)| ("app", m, s))
            .collect::<Vec<_>>(),
        Symbols::default(),
    )
}
fn packages(sources: &[(&str, &str, &str)], mut symbols: Symbols) -> (NameIndex, Files) {
    let prelude = "pub type Option[T] = None | Some(T)\npub type Result[T,E] = Ok(T) | Error(E)";
    let all = std::iter::once(("core", "core", prelude))
        .chain(sources.iter().copied())
        .collect::<Vec<_>>();
    let mut manifests = vec![];
    for &(pkg, _, _) in &all {
        if !manifests
            .iter()
            .any(|m: &PackageManifest| m.package.name == pkg)
        {
            manifests.push(PackageManifest {
                namespace: None,
                package: package(pkg),
                sources: vec![],
                dependencies: vec![],
                toolchain: false,
            });
        }
    }
    let deps = manifests
        .iter()
        .filter(|m| m.package.name != "app")
        .map(|m| m.package.clone())
        .collect::<Vec<_>>();
    for &(pkg, m, _) in &all {
        let manifest = manifests
            .iter_mut()
            .find(|p| p.package.name == pkg)
            .unwrap();
        manifest.sources.push(ModuleSource {
            foreign: None,
            captured: None,
            file: m.into(),
            modules: vec![m.into()],
            signatures: false,
        });
    }
    for m in &mut manifests {
        if m.package.name == "app" {
            m.dependencies = deps.clone();
        }
        m.intern(&mut symbols);
    }
    let parsed = all
        .iter()
        .map(|&(_, _, s)| {
            let p = parse(s, ParseMode::Signatures, &mut symbols);
            assert!(p.diagnostics.is_empty(), "{s}: {:?}", p.diagnostics);
            p.syntax
        })
        .collect::<Vec<_>>();
    let mut index = NameIndex::new(Arc::new(symbols));
    index.add_manifests(&manifests).unwrap();
    let mut files = vec![];
    for ((pkg, m, _), syntax) in all.into_iter().zip(parsed) {
        let module = index
            .module(&ModulePath {
                package: package(pkg),
                modules: vec![m.into()],
            })
            .unwrap();
        let source = index.add_source();
        for (i, item) in syntax.items().enumerate() {
            index.index_item(module, source, i as u32, item);
        }
        files.push((module, syntax, source));
    }
    let core = index
        .package(
            index.symbols.find("core").unwrap(),
            index.symbols.find("1").unwrap(),
        )
        .unwrap();
    index.configure_core(core);
    files.remove(0);
    (index, files)
}
fn run(index: &NameIndex, files: &Files, f: usize, i: usize) -> Resolution {
    resolve(index, files[f].0, files[f].2, i as u32, files[f].1.item(i))
}
fn sym(index: &NameIndex, s: &str) -> hirsel_core_syntax::Symbol {
    index.symbols.find(s).unwrap()
}
fn def(index: &NameIndex, m: ModuleId, s: &str) -> DefinitionId {
    index.definition(m, sym(index, s)).unwrap()
}
#[test]
fn prog_8_lookup_failures_and_shadowed_reads_are_preserved() {
    let (i, f) = fixture(&[("m", "fn f(x: u64) -> u64 { let x = x + 1; absent(x) }")]);
    let r = run(&i, &f, 0, 0);
    assert_eq!(
        r.diagnostics
            .iter()
            .map(|d| d.rule.as_str())
            .collect::<Vec<_>>(),
        ["LANG-7", "LANG-7"]
    );
    assert!(
        r.reads
            .iter()
            .any(|r| r.symbol == sym(&i, "absent") && r.result == LookupResult::Missing)
    );
    assert!(
        r.reads
            .iter()
            .any(|r| r.result == LookupResult::Shadowed(Target::Binder(0)))
    );
    assert_eq!(r.binders.len(), 1);
}
#[test]
fn declaration_binders_and_contextual_variants_do_not_need_other_bodies() {
    let (i, f) = fixture(&[(
        "m",
        "type Choice[T] = One(T) | None\nfn f[T: plain, in r](x: T) -> T where r: r { let y = match One(x) { One(v) => v, None => x }; y }",
    )]);
    let r = run(&i, &f, 0, 1);
    assert!(r.diagnostics.is_empty());
    assert!(r.names.iter().any(|u| u.target
        == Target::ContextualConstructor {
            name: sym(&i, "One")
        }));
    assert_eq!(
        i.constructor_candidates(f[0].0, sym(&i, "One"))
            .collect::<Vec<_>>(),
        [def(&i, f[0].0, "Choice")]
    );
    assert_eq!(
        r.binders
            .iter()
            .map(|b| i.symbols.text(b.name))
            .collect::<Vec<_>>(),
        ["T", "r", "x", "v", "y"]
    );
}
#[test]
fn initializer_scope_and_branch_bindings() {
    let (i, f) = fixture(&[(
        "m",
        "fn f(x: u64) -> u64 { if let Some(v) = Some(x) { v } else { x }; v }",
    )]);
    let r = run(&i, &f, 0, 0);
    assert_eq!(r.diagnostics.len(), 1);
    assert!(r.diagnostics[0].message.contains("`v`"));
}
#[test]
fn callee_body_edits_do_not_change_caller_resolution() {
    let (i, f) = fixture(&[(
        "m",
        "fn callee(x: u64) -> u64 { x }\nfn caller() -> u64 { callee(1) }",
    )]);
    let (j, g) = packages(
        &[(
            "app",
            "m",
            "fn callee(x: u64) -> u64 { missing(x) + 42 }\nfn caller() -> u64 { callee(1) }",
        )],
        (*i.symbols).clone(),
    );
    assert_eq!(
        i.definitions().collect::<Vec<_>>(),
        j.definitions().collect::<Vec<_>>()
    );
    let mut a = run(&i, &f, 0, 1);
    let mut b = run(&j, &g, 0, 1);
    for (r, base) in [
        (&mut a, f[0].1.items[1].nodes.start),
        (&mut b, g[0].1.items[1].nodes.start),
    ] {
        for u in &mut r.names {
            u.node.0 -= base;
        }
        for u in &mut r.reads {
            u.node.0 -= base;
        }
    }
    assert_eq!(a.names, b.names);
    assert_eq!(a.reads, b.reads);
    assert!(a.diagnostics.is_empty());
}
#[test]
fn prog_1_dependencies_and_prelude_keep_neutral_definition_paths() {
    let (i, f) = packages(
        &[
            (
                "dep",
                "api",
                "pub type Number { n: u64 }\npub fn f() -> u64 { 0 }",
            ),
            ("core", "core_extra", "pub type External {}"),
            (
                "app",
                "caller",
                "fn f(x: Option[u64], y: dep.api.Number) -> u64 { dep.api.f() }",
            ),
        ],
        Symbols::default(),
    );
    let r = run(&i, &f, 2, 0);
    assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    let paths = r
        .names
        .iter()
        .filter_map(|u| {
            if let Target::Definition(d) = u.target {
                Some(i.definition_path(d).to_string())
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    assert!(paths.contains(&"core@1/core/Option".into()));
    assert!(paths.contains(&"dep@1/api/Number".into()));
    assert!(paths.contains(&"dep@1/api/f".into()));
}
#[test]
fn callable_result_anchors_and_missing_prelude_targets_are_reads() {
    // Dangling DefPaths no longer exist: a real missing prelude lookup is the input.
    let (i, f) = fixture(&[("m", "fn f(g: scoped fn(x: u64) -> u64 in x, z: Absent) {}")]);
    let r = run(&i, &f, 0, 0);
    assert_eq!(r.diagnostics.len(), 1);
    assert!(
        r.reads
            .iter()
            .any(|r| matches!(r.scope, LookupScope::Prelude(_))
                && r.symbol == sym(&i, "Absent")
                && r.result == LookupResult::Missing)
    );
    assert!(
        r.names
            .iter()
            .any(|u| matches!(u.target, Target::Binder(_)))
    );
}
#[test]
fn long_expression_tree_has_an_explicit_compiler_resource_outcome() {
    let source = format!("fn f() -> u64 {{ {}1 }}", "1 + ".repeat(2000));
    let (i, f) = fixture(&[("m", &source)]);
    let r = run(&i, &f, 0, 0);
    assert!(r.resource_refusal.is_some());
    assert!(r.diagnostics.is_empty());
}
#[test]
fn locals_may_shadow_modules_and_dependencies_but_not_prelude_functions() {
    let (i, f) = packages(
        &[
            ("dep", "api", "pub fn External() {}"),
            ("core", "core", "pub fn CoreName() {}"),
            ("app", "lib", "pub fn f() {}"),
            (
                "app",
                "m",
                "fn f() { let lib = 1; let dep = 2; let CoreName = 3 }",
            ),
        ],
        Symbols::default(),
    );
    let r = run(&i, &f, 3, 0);
    assert_eq!(
        r.diagnostics
            .iter()
            .map(|d| d.rule.as_str())
            .collect::<Vec<_>>(),
        ["LANG-7"]
    );
    assert_eq!(r.binders.len(), 2);
}
#[test]
fn prelude_functions_precede_modules_in_value_lookup() {
    let (i, f) = packages(
        &[
            ("core", "core", "pub fn helper() -> u64 { 1 }"),
            ("app", "helper", "pub fn other() {}"),
            ("app", "m", "fn f() { helper; helper.other() }"),
        ],
        Symbols::default(),
    );
    let r = run(&i, &f, 2, 0);
    assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Definition(def(&i, f[1].0, "other")))
    );
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Definition(def(&i, f[0].0, "helper")))
    );
}
#[test]
fn private_variants_do_not_steal_bare_pattern_binders() {
    let (i, f) = fixture(&[
        ("lib", "type Hidden = Only()"),
        ("m", "fn f(x: u64) -> u64 { match x { Only => Only } }"),
    ]);
    let r = run(&i, &f, 1, 0);
    assert!(r.diagnostics.is_empty());
    assert!(r.binders.iter().any(|b| b.name == sym(&i, "Only")));
    assert!(
        r.reads
            .iter()
            .any(|r| matches!(r.scope, LookupScope::Variants(_))
                && r.symbol == sym(&i, "Only")
                && r.result == LookupResult::Missing)
    );
}
#[test]
fn type_names_do_not_resolve_to_same_spelled_modules_or_values() {
    let (i, f) = fixture(&[
        ("char", "pub fn digit(c: char) -> u64 { 0 }"),
        ("m", "fn f[T](T: u64, c: char) -> T { char.digit(c); T }"),
    ]);
    let r = run(&i, &f, 1, 0);
    assert!(r.diagnostics.is_empty());
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Builtin(sym(&i, "char")))
    );
    assert_eq!(
        r.binders.iter().filter(|b| b.name == sym(&i, "T")).count(),
        2
    );
}
#[test]
fn qualified_variants_are_refused() {
    let (i, f) = fixture(&[("m", "type Choice = A()\nfn f() { Choice.A() }")]);
    assert!(
        run(&i, &f, 0, 1)
            .diagnostics
            .iter()
            .any(|d| d.rule == "LANG-7")
    );
}
#[test]
fn core_module_extensions_preserve_members_and_refuse_collisions() {
    let (i, f) = packages(
        &[
            ("core", "list", "pub fn base() {}"),
            ("std", "list", "pub fn extra() {}\npub fn base() {}"),
            ("other", "list", "pub fn extra() {}"),
            ("app", "m", "fn f() { list.base(); list.extra() }"),
        ],
        Symbols::default(),
    );
    assert!(
        i.diagnostics
            .iter()
            .any(|d| d.message == "extension redeclares a core member")
    );
    let r = run(&i, &f, 3, 0);
    assert_eq!(r.diagnostics.len(), 2);
    assert!(r.reads.iter().any(|r| r.result == LookupResult::Ambiguous));
    // The collision input is separate from the successful extension read.
    let (i, f) = packages(
        &[
            ("core", "list", "pub fn base() {}"),
            ("std", "list", "pub fn extra() {}"),
            ("app", "m", "fn f() { list.base(); list.extra() }"),
        ],
        Symbols::default(),
    );
    let r = run(&i, &f, 2, 0);
    assert!(r.diagnostics.is_empty());
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Definition(def(&i, f[0].0, "base")))
    );
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Definition(def(&i, f[1].0, "extra")))
    );
}
#[test]
fn enum_variant_with_its_types_name_is_still_contextual() {
    let (i, f) = fixture(&[("m", "type Closed = Closed(u64)\nfn f() { Closed(1) }")]);
    let r = run(&i, &f, 0, 1);
    assert!(r.diagnostics.is_empty());
    assert!(r.names.iter().any(|u| u.target
        == Target::ContextualConstructor {
            name: sym(&i, "Closed")
        }));
}
#[test]
fn record_and_variant_constructor_collision_waits_for_expected_type() {
    let (i, f) = fixture(&[(
        "m",
        "type Capacity { n: u64 }\ntype Failure = Capacity(u64)\nfn f() { Capacity(1) }",
    )]);
    let r = run(&i, &f, 0, 2);
    assert!(r.diagnostics.is_empty());
    let cs = i
        .constructor_candidates(f[0].0, sym(&i, "Capacity"))
        .collect::<Vec<_>>();
    assert!(cs.contains(&def(&i, f[0].0, "Capacity")));
    assert!(cs.contains(&def(&i, f[0].0, "Failure")));
}
#[test]
fn clean_measurement_keeps_valid_members_of_a_partly_refused_module() {
    let manifests = vec![
        PackageManifest {
            namespace: None,
            package: package("core"),
            sources: vec![ModuleSource {
                foreign: None,
                captured: None,
                file: "string.hirsel".into(),
                modules: vec!["string".into()],
                signatures: false,
            }],
            dependencies: vec![],
            toolchain: false,
        },
        PackageManifest {
            namespace: None,
            package: package("app"),
            sources: vec![ModuleSource {
                foreign: None,
                captured: None,
                file: "main.hirsel".into(),
                modules: vec!["main".into()],
                signatures: false,
            }],
            dependencies: vec![package("core")],
            toolchain: false,
        },
    ];
    let c = Corpus {
        manifest: CorpusManifest {
            core: package("core"),
            packages: manifests,
        },
        sources: vec![
            CorpusSource {
                module: ModulePath {
                    package: package("core"),
                    modules: vec!["string".into()],
                },
                file: "string.hirsel".into(),
                mode: ParseMode::Source,
                text: "pub fn good() -> u64 { 1 }\npub fn bad(x: Missing) {}".into(),
            },
            CorpusSource {
                module: ModulePath {
                    package: package("app"),
                    modules: vec!["main".into()],
                },
                file: "main.hirsel".into(),
                mode: ParseMode::Source,
                text: "fn f() -> u64 { string.good() }".into(),
            },
        ],
    };
    let clean = c.cleaned();
    let p = clean.parse();
    let i = clean.index(&p);
    let r = clean.analyze(&p, &i);
    assert_eq!(r.files.len(), 2);
    assert!(r.files.iter().all(|f| f.resolved));
    assert_eq!(r.files.iter().map(|f| f.items).sum::<usize>(), 2);
}
#[test]
fn revision_four_builtin_names_and_visible_modules() {
    let (i, f) = fixture(&[
        (
            "main",
            "type u64 {}\nfn main(args: u64) -> Inline[u64, 2] { [args; 2] }",
        ),
        ("args", "fn count() -> u64 { 0 }"),
    ]);
    assert_eq!(i.diagnostics.len(), 1);
    assert_eq!(i.diagnostics[0].rule, "LANG-7");
    let r = run(&i, &f, 0, 1);
    assert!(r.diagnostics.is_empty());
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Builtin(sym(&i, "Inline")))
    );
    assert!(
        r.names
            .iter()
            .any(|u| u.target == Target::Builtin(sym(&i, "u64")))
    );
    let (i, f) = fixture(&[("m", "fn f[u64](x: u64) {}")]);
    assert!(
        run(&i, &f, 0, 0)
            .diagnostics
            .iter()
            .any(|d| d.message == "builtin type name cannot be redeclared")
    );
    let (i, _) = fixture(&[("bytes", "fn f() {}")]);
    assert_eq!(i.diagnostics[0].rule, "LANG-2");
}
#[test]
fn repeated_reads_are_a_set_but_missing_and_shadowed_reads_survive() {
    let (i, f) = fixture(&[(
        "m",
        "fn f(x: u64) { x; x; x; missing; missing; let x = 0; x }",
    )]);
    let r = run(&i, &f, 0, 0);
    assert_eq!(
        r.names
            .iter()
            .filter(|u| u.target == Target::Binder(0))
            .count(),
        3
    );
    assert_eq!(
        r.names
            .iter()
            .filter(|u| u.target == Target::Missing)
            .count(),
        3
    ); // two unbound uses and one use of the refused binder
    let keys = r
        .reads
        .iter()
        .map(|r| (r.scope, r.symbol, r.namespace, r.constructor))
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(keys.len(), r.reads.len());
    assert_eq!(
        r.reads
            .iter()
            .filter(|r| matches!(r.result, LookupResult::Found(Target::Binder(0))))
            .count(),
        1
    );
    assert!(
        r.reads
            .iter()
            .any(|r| r.symbol == sym(&i, "missing") && r.result == LookupResult::Missing)
    );
    assert!(
        r.reads
            .iter()
            .any(|r| r.result == LookupResult::Shadowed(Target::Binder(0)))
    );
}
#[test]
fn numeric_bounds_only_on_core_type_parameters() {
    for (source, core_allowed) in [
        ("pub fn f[T: integer, F: float](x: T) -> F", true),
        ("pub opaque type Numeric[T: integer]", true),
        ("fn f[F: float](x: F) -> F { x }", true),
        ("fn f[T: integer](x: T) -> T { x }", true),
        ("type Numeric[T: float] { n: T }", true),
        ("type Numeric: integer", false),
        ("type Numeric: float { n: f64 }", false),
    ] {
        for pkg in ["core", "app"] {
            let (i, f) = packages(&[(pkg, "numeric", source)], Symbols::default());
            let r = run(&i, &f, 0, 0);
            let allowed = pkg == "core" && core_allowed;
            assert_eq!(
                r.diagnostics.iter().any(|d| d.rule == "OWN-4"),
                !allowed,
                "{pkg}: {source}: {:?}",
                r.diagnostics
            );
            if allowed {
                assert!(r.diagnostics.is_empty(), "{source}: {:?}", r.diagnostics);
            }
            for d in r.diagnostics.iter().filter(|d| d.rule == "OWN-4") {
                assert!(
                    d.declared
                        .as_deref()
                        .unwrap()
                        .ends_with(&format!("in package {pkg}"))
                );
                assert_eq!(
                    d.required.as_deref(),
                    Some("numeric bound on a core declaration's type parameter")
                );
                assert_eq!(d.primary.module, f[0].0);
                assert_eq!(d.primary.item, 0);
                let span = d.primary.span;
                assert!(matches!(
                    &source[span.start as usize..span.end as usize],
                    "integer" | "float"
                ));
            }
        }
    }
}
#[test]
fn only_core_functions_may_end_at_their_header() {
    for source in [
        "fn width() -> u64",
        "fn width() -> u64   // no body\n",
        "fn width() -> u64\nfn next() -> u64 { 1 }",
        "pub fn width() -> u64 waits\n",
        "fn width[in r](x: u64) -> u64 where r: r\n",
    ] {
        for pkg in ["core", "app"] {
            let (i, f) = packages(&[(pkg, "m", source)], Symbols::default());
            let r = run(&i, &f, 0, 0);
            if pkg == "core" {
                assert!(r.diagnostics.is_empty(), "{source}: {:?}", r.diagnostics);
            } else {
                assert_eq!(r.diagnostics.len(), 1, "{source}: {:?}", r.diagnostics);
                let d = &r.diagnostics[0];
                assert_eq!(d.rule, "LANG-5");
                let end = source
                    .lines()
                    .next()
                    .unwrap()
                    .split(" //")
                    .next()
                    .unwrap()
                    .trim_end()
                    .len() as u32;
                assert_eq!(
                    d.primary,
                    Site {
                        module: f[0].0,
                        source: Some(f[0].2),
                        item: 0,
                        span: hirsel_core_syntax::Span { start: end, end },
                    }
                );
            }
            if f[0].1.items.len() > 1 {
                assert!(run(&i, &f, 0, 1).diagnostics.is_empty());
            }
        }
    }
}
#[test]
fn exits_resolve_only_to_legal_targets_in_the_current_function() {
    for source in [
        "fn f() { break }",
        "fn f() { continue }",
        "fn f() { 'b: { continue 'b } }",
        "fn f() { while true { break 1 } }",
        "fn f() { 'w: while true { break 'w 1 } }",
        "fn f() { loop { let g = fn() { break }; } }",
    ] {
        let (i, f) = fixture(&[("m", source)]);
        let r = run(&i, &f, 0, 0);
        assert!(
            r.diagnostics.iter().any(|d| d.rule == "LANG-15"),
            "{source}: {:?}",
            r.diagnostics
        );
    }
    let (i, f) = fixture(&[(
        "m",
        "fn f() { 'b: { break 'b 1 }; 'w: while true { continue 'w }; loop { break 2 } }",
    )]);
    assert!(run(&i, &f, 0, 0).diagnostics.is_empty());
}

#[test]
fn a_local_wins_at_the_start_of_a_dotted_path() {
    let (i, f) = packages(
        &[
            ("core", "args", "pub fn len() -> u64 { 0 }"),
            ("dep", "api", "pub fn len() -> u64 { 0 }"),
            (
                "app",
                "m",
                "fn f(args: u64, dep: u64) { args.len; dep.len }",
            ),
        ],
        Symbols::default(),
    );
    let r = run(&i, &f, 2, 0);
    assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    let paths = r
        .names
        .iter()
        .filter(|u| !u.projections.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(paths.len(), 2);
    assert_eq!(paths[0].target, Target::Binder(0));
    assert_eq!(paths[1].target, Target::Binder(1));
    let symbols = paths
        .iter()
        .flat_map(|u| {
            f[2].1.tree.tokens[u.projections.start as usize..u.projections.end as usize]
                .iter()
                .filter(|t| t.kind == hirsel_core_syntax::TokenKind::Ident)
                .map(|t| i.symbols.text(t.symbol))
        })
        .collect::<Vec<_>>();
    assert_eq!(symbols, ["len", "len"]);
}

#[test]
fn clean_measurement_preserves_module_ids_after_removing_a_whole_file() {
    let mut core = PackageManifest {
        namespace: None,
        package: package("core"),
        sources: vec![],
        dependencies: vec![],
        toolchain: false,
    };
    let mut app = PackageManifest {
        namespace: None,
        package: package("app"),
        sources: vec![],
        dependencies: vec![package("core")],
        toolchain: false,
    };
    let mut sources = vec![];
    for (pkg, name, text) in [
        ("core", "core", "pub type Option[T] = None | Some(T)"),
        ("app", "bad", "fn bad(x: Missing) {}"),
        (
            "app",
            "main",
            "fn good(x: u64) -> u64 { if x == 0 { 0 } else { good(x - 1) } }",
        ),
    ] {
        let file = std::path::PathBuf::from(format!("{name}.hirsel"));
        let source = ModuleSource {
            foreign: None,
            captured: None,
            file: file.clone(),
            modules: vec![name.into()],
            signatures: false,
        };
        if pkg == "core" {
            core.sources.push(source);
        } else {
            app.sources.push(source);
        }
        sources.push(CorpusSource {
            module: ModulePath {
                package: package(pkg),
                modules: vec![name.into()],
            },
            file,
            text: text.into(),
            mode: ParseMode::Source,
        });
    }
    let c = Corpus {
        manifest: CorpusManifest {
            core: package("core"),
            packages: vec![core, app],
        },
        sources,
    }
    .cleaned();
    let p = c.parse();
    let i = c.index(&p);
    let r = c.analyze(&p, &i);
    assert_eq!(r.files.len(), 2);
    assert!(r.files.iter().all(|f| f.resolved));
    let good = i
        .definitions()
        .find(|&(_, d)| i.symbols.text(d.name) == "good")
        .unwrap()
        .0;
    assert_eq!(i.module_path(i.get(good).site.module).modules, ["main"]);
}

#[test]
fn syntax_refusals_do_not_cascade_and_recovery_keeps_the_next_definition() {
    let (index, files) = fixture(&[("m", "fn good(x: u64) -> u64 { x }")]);
    let module = files[0].0;
    let mut symbols = index.symbols.as_ref().clone();
    let p = parse(
        "fn bad() { let x; x = 1; x }\nfn good(x: u64) -> u64 { x }",
        ParseMode::Source,
        &mut symbols,
    );
    assert_eq!(p.diagnostics.len(), 1);
    let file = &p.syntax;
    assert!(file.items[0].has_errors);
    assert!(!file.items[1].has_errors);
    // The lost `let` poisons `x` (PROG-8): it resolves to nothing, refused nowhere.
    let bad = resolve(&index, module, files[0].2, 0, file.item(0));
    assert!(bad.diagnostics.is_empty(), "{:?}", bad.diagnostics);
    assert!(bad.names.iter().all(|u| u.target == Target::Missing));
    let good = resolve(&index, module, files[0].2, 1, file.item(1));
    assert!(good.diagnostics.is_empty());
    assert_eq!(good.names.len(), 3);
    let recovery = parse(
        "fn bad() { 1\nfn good(x: u64) -> u64 { x }",
        ParseMode::Source,
        &mut Symbols::default(),
    );
    assert!(recovery.syntax.items[0].has_errors);
    assert!(!recovery.syntax.items[1].has_errors);
}

#[test]
fn repeated_path_results_keep_dependency_reads_and_binding_versions() {
    let (index, files) = fixture(&[("m", "fn f() { x; let x = 1; x; x; if true { x; x } }")]);
    let result = run(&index, &files, 0, 0);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(
        result
            .names
            .iter()
            .filter(|u| u.target == Target::Missing)
            .count(),
        1
    );
    assert_eq!(
        result
            .names
            .iter()
            .filter(|u| matches!(u.target, Target::Binder(_)))
            .count(),
        4
    );
    let name = sym(&index, "x");
    assert!(
        result
            .reads
            .iter()
            .any(|r| r.symbol == name && r.result == LookupResult::Missing)
    );
    assert!(result.reads.iter().any(|r|r.symbol==name&&matches!(r.result,LookupResult::Found(Target::Binder(_)))));
    for (i, r) in result.reads.iter().enumerate() {
        assert!(!result.reads[..i].iter().any(|p| p.scope == r.scope
            && p.symbol == r.symbol
            && p.namespace == r.namespace
            && p.constructor == r.constructor));
    }
}

#[test]
fn a_function_is_not_a_namespace_for_a_dotted_path() {
    let (index, files) = fixture(&[(
        "m",
        "fn f() -> u64 { 0 }\nfn g() { f.x; f.x(); f.x.y(); f() }",
    )]);
    let result = run(&index, &files, 0, 1);
    assert_eq!(
        result
            .diagnostics
            .iter()
            .map(|d| d.rule.as_str())
            .collect::<Vec<_>>(),
        ["LANG-7", "LANG-7", "LANG-7"]
    );
    assert_eq!(
        result
            .names
            .iter()
            .filter(|u| u.target == Target::Missing)
            .count(),
        3
    );
    assert_eq!(
        result
            .names
            .iter()
            .filter(|u| u.target == Target::Definition(def(&index, files[0].0, "f")))
            .count(),
        1
    );
    let item = files[0].1.item(1);
    for d in &result.diagnostics {
        let span = d.primary.span;
        assert_eq!(
            &item.text
                [(item.file_offset + span.start) as usize..(item.file_offset + span.end) as usize],
            "f"
        );
    }
    assert!(result.reads.iter().any(|r| r.symbol == sym(&index, "f")
        && matches!(r.result, LookupResult::Found(Target::Definition(_)))));
}

#[test]
fn a_sibling_module_call_cannot_silently_bind_to_the_enclosing_function() {
    let (index, files) = fixture(&[
        ("main", "pub fn main() -> u64 { 42 }"),
        ("matched", "pub fn main() -> u64 { main.main() }"),
    ]);
    let result = run(&index, &files, 1, 0);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(result.names.iter().any(|u| u.target
        == Target::Definition(def(&index, files[0].0, "main"))
        && u.projections.is_empty()));
    assert!(
        !result
            .names
            .iter()
            .any(|u| u.target == Target::Definition(def(&index, files[1].0, "main")))
    );
}

#[test]
fn constants_are_field_heads_only_after_modules_and_packages() {
    let (index, files) = fixture(&[
        ("choice", "pub fn member() -> u64 { 1 }"),
        (
            "m",
            "type R { x: u64 }\nconst choice: u64 = 1\nconst C: R = R(x: 1)\nfn f() { choice.member(); C.x }",
        ),
    ]);
    let result = run(&index, &files, 1, 3);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(result.names.iter().any(|u| u.target
        == Target::Definition(def(&index, files[0].0, "member"))
        && u.projections.is_empty()));
    let field = result
        .names
        .iter()
        .find(|u| u.target == Target::Definition(def(&index, files[1].0, "C")))
        .unwrap();
    assert!(!field.projections.is_empty());
    assert_eq!(
        files[1].1.tree.tokens[field.projections.start as usize].symbol,
        sym(&index, "x")
    );
}

#[test]
fn a_dependency_package_is_a_head_before_a_same_named_function() {
    let (index, files) = packages(
        &[
            ("lib", "sub", "pub fn value() -> u64 { 1 }"),
            (
                "app",
                "m",
                "fn lib() -> u64 { 0 }\nfn f() { lib.sub.value() }",
            ),
        ],
        Symbols::default(),
    );
    let result = run(&index, &files, 1, 1);
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    assert!(
        result
            .names
            .iter()
            .any(|u| u.target == Target::Definition(def(&index, files[0].0, "value")))
    );
}

#[test]
fn lang_7_current_package_head_names_the_bare_module_path() {
    let (index, files) = packages(
        &[
            ("m2b", "table", "pub type Table { value: u64 }"),
            (
                "m2b",
                "main",
                "fn bad(x: m2b.table.Table) {}\nfn good(x: table.Table) {}",
            ),
        ],
        Symbols::default(),
    );
    let bad = run(&index, &files, 1, 0);
    assert_eq!(bad.diagnostics.len(), 1);
    let diagnostic = &bad.diagnostics[0];
    assert_eq!(diagnostic.rule, "LANG-7");
    assert_eq!(
        diagnostic.message,
        "`m2b` is this package; name its module bare: `table.Table`"
    );
    let item = files[1].1.item(0);
    let start = item.file_offset + diagnostic.primary.span.start;
    let end = item.file_offset + diagnostic.primary.span.end;
    assert_eq!(&item.text[start as usize..end as usize], "m2b");
    assert!(bad.names.iter().any(|use_| use_.target == Target::Missing));
    let good = run(&index, &files, 1, 1);
    assert!(good.diagnostics.is_empty(), "{:?}", good.diagnostics);
    assert!(
        good.names
            .iter()
            .any(|use_| use_.target == Target::Definition(def(&index, files[0].0, "Table")))
    );
}

#[test]
fn an_unknown_dotted_head_is_refused_at_the_head() {
    let (index, files) = fixture(&[("m", "fn f() { unknown.member() }")]);
    let result = run(&index, &files, 0, 0);
    assert_eq!(result.diagnostics.len(), 1);
    let d = &result.diagnostics[0];
    assert_eq!(d.rule, "LANG-7");
    let item = files[0].1.item(0);
    let start = (item.file_offset + d.primary.span.start) as usize;
    let end = (item.file_offset + d.primary.span.end) as usize;
    assert_eq!(&item.text[start..end], "unknown");
    assert!(
        result
            .reads
            .iter()
            .any(|r| r.symbol == sym(&index, "unknown")
                && matches!(r.scope, LookupScope::Modules(_))
                && r.result == LookupResult::Missing)
    );
}

#[test]
fn a_qualified_constant_keeps_its_field_suffix_and_a_function_does_not() {
    let (index, files) = fixture(&[
        (
            "values",
            "pub type R { x: u64 }\npub const C: R = R(x: 1)\npub fn callable() -> u64 { 0 }",
        ),
        ("m", "fn f() { values.C.x; values.callable.x() }"),
    ]);
    let result = run(&index, &files, 1, 0);
    assert_eq!(result.diagnostics.len(), 1);
    assert_eq!(result.diagnostics[0].rule, "LANG-7");
    let item = files[1].1.item(0);
    let span = result.diagnostics[0].primary.span;
    assert_eq!(
        &item.text
            [(item.file_offset + span.start) as usize..(item.file_offset + span.end) as usize],
        "callable"
    );
    let constant = def(&index, files[0].0, "C");
    let use_ = result
        .names
        .iter()
        .find(|u| u.target == Target::Definition(constant))
        .unwrap();
    assert_eq!(
        item.tree.tokens[use_.projections.start as usize].symbol,
        sym(&index, "x")
    );
    assert_eq!(
        result
            .names
            .iter()
            .filter(|u| u.target == Target::Missing)
            .count(),
        1
    );
    assert!(
        result
            .reads
            .iter()
            .any(|r| r.scope == LookupScope::Children(files[0].0)
                && r.symbol == sym(&index, "C")
                && r.result == LookupResult::Missing)
    );
}

#[test]
fn callable_bytes_parameters_and_arguments_resolve() {
    let (i, f) = fixture(&[(
        "m",
        "fn f(g: fn(bytes n: u64) -> u64) -> u64 { let h = fn(bytes n: u64) -> u64 { n }; h(bytes g(bytes 1)) }",
    )]);
    let r = run(&i, &f, 0, 0);
    assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
    let item = f[0].1.item(0);
    let use_n = r
        .names
        .iter()
        .find(|n| {
            item.tree
                .node(n.node)
                .token
                .is_some_and(|t| item.symbol(t) == sym(&i, "n"))
        })
        .unwrap();
    let Target::Binder(id) = use_n.target else {
        panic!("{use_n:?}")
    };
    assert_eq!(r.binders[id as usize].kind, BinderKind::Parameter);
    assert_eq!(r.binders[id as usize].name, sym(&i, "n"));
}

// Checked mutation C: expand a tab to four scalars when rendering the column.
#[test]
fn lang_1_prog_7_columns_count_scalars_and_one_per_tab() {
    let mut corpus = Corpus {
        manifest: CorpusManifest {
            core: package("core"),
            packages: vec![
                PackageManifest {
                    namespace: None,
                    package: package("core"),
                    sources: vec![],
                    dependencies: vec![],
                    toolchain: false,
                },
                PackageManifest {
                    namespace: None,
                    package: package("app"),
                    sources: vec![ModuleSource {
                        foreign: None,
                        captured: None,
                        file: "positions.hirsel".into(),
                        modules: vec!["m".into()],
                        signatures: false,
                    }],
                    dependencies: vec![],
                    toolchain: false,
                },
            ],
        },
        sources: vec![CorpusSource {
            module: ModulePath {
                package: package("app"),
                modules: vec!["m".into()],
            },
            file: "positions.hirsel".into(),
            text: "// head\nfn f() { \"é𝄞\";\t$ }".into(),
            mode: ParseMode::Source,
        }],
    };
    // Also pin the same-line tab when every preceding character is ASCII.
    for (text, byte, column) in [
        ("// head\nfn f() { \"é𝄞\";\t$ }", 27, 16),
        ("fn f() {\t$ }", 9, 10),
    ] {
        corpus.sources[0].text = text.into();
        let parsed = corpus.parse();
        let index = corpus.index(&parsed);
        let report = corpus.analyze(&parsed, &index);
        let d = report.files[0]
            .diagnostics
            .iter()
            .find(|d| d.refusal.rule == "LANG-1")
            .unwrap();
        assert_eq!(
            d.refusal.primary.span,
            hirsel_core_syntax::Span {
                start: byte,
                end: byte + 1
            }
        );
        assert_eq!(d.line, if byte == 27 { 2 } else { 1 });
        assert_eq!(d.column, column);
    }
}

#[test]
fn lang_15_prog_7_continue_refusal_has_the_target_site_and_facts() {
    let source = "fn f() { 'b: { continue 'b } }";
    let (i, f) = fixture(&[("m", source)]);
    let r = run(&i, &f, 0, 0);
    assert_eq!(r.diagnostics.len(), 1);
    let d = &r.diagnostics[0];
    assert_eq!(d.rule, "LANG-15");
    assert_eq!(
        d.primary,
        Site {
            module: f[0].0,
            source: Some(f[0].2),
            item: 0,
            span: hirsel_core_syntax::Span { start: 15, end: 26 }
        }
    );
    assert_eq!(d.declared.as_deref(), Some("labelled block"));
    assert_eq!(d.required.as_deref(), Some("loop target for continue"));
    let json = serde_json::to_value(d).unwrap();
    assert_eq!(json["primary"]["span"]["start"], 15);
    assert_eq!(json["declared"], "labelled block");
    assert_eq!(json["required"], "loop target for continue");
}

#[test]
fn prog_7_visibility_and_path_heads_report_actual_and_required_kinds() {
    let (i, f) = fixture(&[("m", "fn f() {}\nfn g() { f.x }")]);
    let r = run(&i, &f, 0, 1);
    assert_eq!(r.diagnostics[0].declared.as_deref(), Some("function"));
    assert_eq!(
        r.diagnostics[0].required.as_deref(),
        Some("local, module, package or constant as a dotted-path head")
    );
    let (i, f) = fixture(&[("a", "fn hidden() {}"), ("b", "fn f() { a.hidden() }")]);
    let r = run(&i, &f, 1, 0);
    assert_eq!(
        r.diagnostics[0].declared.as_deref(),
        Some("private definition")
    );
    assert_eq!(
        r.diagnostics[0].required.as_deref(),
        Some("package-visible or public definition across module boundary")
    );
    assert_eq!(r.diagnostics[0].causal.len(), 1);
}

#[test]
fn scratch_reuse_keeps_each_items_reads_sites_and_private_refusals() {
    let (index, files) = fixture(&[
        (
            "lib",
            "fn secret(x: u64) -> u64 { x }\npub fn visible(x: u64) -> u64 { x }",
        ),
        (
            "main",
            "fn first(x: u64) -> u64 { let y = x; y }\nfn second(x: u64) -> u64 { let y = x; y }\nfn third() { lib.secret(1); lib.secret(2); lib.visible(3) }",
        ),
    ]);
    let mut scratch = ResolutionScratch::default();
    for &f in &[0, 1, 0, 1] {
        for (i, item) in files[f].1.items().enumerate() {
            let expected = resolve(&index, files[f].0, files[f].2, i as u32, item);
            let actual = scratch.resolve(&index, files[f].0, files[f].2, i as u32, item);
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(expected).unwrap()
            );
        }
    }
    let third = scratch.resolve(&index, files[1].0, files[1].2, 2, files[1].1.item(2));
    assert_eq!(
        third
            .diagnostics
            .iter()
            .filter(|d| d.rule == "PROG-2")
            .count(),
        2
    );
}

#[test]
fn clone_hook_occurrences_in_one_module_have_distinct_definitions() {
    let (index, files) = packages(
        &[
            ("core", "hooks", "type U { n: u64 }\nclone(x: U) {}"),
            ("core", "hooks", "type V { n: u64 }\nclone(x: V) {}"),
        ],
        Symbols::default(),
    );
    assert!(index.diagnostics.is_empty(), "{:?}", index.diagnostics);
    assert_eq!(files[0].0, files[1].0);
    let definitions: Vec<_> = (1..=2)
        .map(|source| {
            index
                .item_definition(
                    files[source - 1].0,
                    SourceId(source as u32),
                    1,
                    files[source - 1].1.item(1),
                )
                .unwrap()
        })
        .collect();
    assert_ne!(definitions[0], definitions[1]);
    assert_eq!(index.definition_path(definitions[0]).0.name, "U.$clone");
    assert_eq!(index.definition_path(definitions[1]).0.name, "V.$clone");
    // An image's source namespace stays reserved when the index is extended.
    let mut extended = index.clone();
    assert_eq!(extended.add_source(), SourceId(3));
}

include!("tests/visibility.rs");
