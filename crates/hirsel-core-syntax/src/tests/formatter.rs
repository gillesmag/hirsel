use super::*;

#[test]
fn formatter_wraps_at_syntax_boundaries() {
    let first = "a".repeat(42);
    let fits = "b".repeat(46);
    let over = "b".repeat(47);
    for (second, call) in [
        (&fits, format!("    call({first}, {fits})")),
        (&over, format!("    call({first},\n        {over})")),
    ] {
        let input = format!("fn f(){{call({first},{second})}}");
        assert_eq!(
            formatted(&input, ParseMode::Source),
            format!("fn f() {{\n{call}\n}}\n")
        );
    }

    let input = format!("fn f(){{return {first} - {over} // difference\n}}");
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!("fn f() {{\n    return {first} -\n        {over} // difference\n}}\n")
    );

    let literal = format!("r#\"{}\"#", "a b ".repeat(30));
    let input = format!("fn f(){{record({literal},2)}}");
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!("fn f() {{\n    record(\n        {literal},\n        2)\n}}\n")
    );

    let input = format!("pub fn f({first}: u64, {over}: u64) -> u64");
    assert_eq!(
        formatted(&input, ParseMode::Foreign),
        format!("pub fn f({first}: u64,\n    {over}: u64) -> u64\n")
    );

    let field = "go: own[send] fn(Tasks, take JobGrant[G], take Caller, take Bytes, take Option[JobReport])";
    let input = format!(
        "type GrantedLaunch[G: send]: send {{ {field} -> Result[Task[Outcome], Capacity] }}"
    );
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!(
            "type GrantedLaunch[G: send]: send {{\n    {field} ->\n        Result[Task[Outcome], Capacity]\n}}\n"
        )
    );
}

#[test]
fn formatter_wraps_the_enclosing_argument_before_a_nested_call() {
    let first = "a".repeat(75);
    let second = "b".repeat(20);
    let input = format!("fn f(){{outer({first}, inner({second}), done())}}");
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!("fn f() {{\n    outer({first},\n        inner({second}), done())\n}}\n")
    );

    let long = "x".repeat(94);
    let input = format!("fn f(){{outer(a, inner({long}))}}");
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!("fn f() {{\n    outer(a, inner(\n        {long}))\n}}\n")
    );
}

#[test]
fn formatter_spaces_list_literals_and_attaches_postfix_brackets() {
    assert_eq!(
        formatted(
            "fn f(a: List[u8]) { g(a,[a[0]], x:[1]); let b=[2]; g(b) }",
            ParseMode::Source
        ),
        "fn f(a: List[u8]) {\n    g(a, [a[0]], x: [1]);\n    let b = [2];\n    g(b)\n}\n"
    );
}

#[test]
fn formatter_trailing_commas_break_lists() {
    for (input, expected, mode) in [
        (
            "fn f(a:u64,b:u64,){g(a,b,);g(\na,b\n)}",
            "fn f(\n    a: u64,\n    b: u64,\n) {\n    g(\n        a,\n        b,\n    );\n    g(a, b)\n}\n",
            ParseMode::Source,
        ),
        (
            "pub fn f[T,](a:fn(u64,u64,),b:Box[(T,),],)->(u64,u64,)",
            "pub fn f[\n    T,\n](\n    a: fn(\n        u64,\n        u64,\n    ),\n    b: Box[\n        (\n            T,\n        ),\n    ],\n) -> (\n    u64,\n    u64,\n)\n",
            ParseMode::Signatures,
        ),
        (
            "fn f(){g(// first\n(1,2,), // pair\n// next\n[3,4,], // last\n)}",
            "fn f() {\n    g(\n        // first\n        (\n            1,\n            2,\n        ), // pair\n        // next\n        [\n            3,\n            4,\n        ], // last\n    )\n}\n",
            ParseMode::Source,
        ),
        (
            "type Shape = Point(u64,u64,)\nfn f(s:Shape){match s{Point((x,y,),z,)=>g([x;2],z)}}",
            "type Shape = Point(\n    u64,\n    u64,\n)\n\nfn f(s: Shape) {\n    match s {\n        Point(\n            (\n                x,\n                y,\n            ),\n            z,\n        ) => g([x; 2], z)\n    }\n}\n",
            ParseMode::Source,
        ),
    ] {
        assert_eq!(formatted(input, mode), expected, "{input}");
    }
}

#[test]
fn formatter_equivalence_refuses_candidate_that_changes_syntax_or_trivia() {
    let mode = ParseMode::Source;
    for (original, candidate, reason) in [
        ("fn f() {}", "fn f() {", "did not parse cleanly"),
        ("fn f() { 1 }", "fn f() { 2 }", "changed tokens or comments"),
        (
            "// written\nfn f() {}",
            "// rewritten\nfn f() {}",
            "changed tokens or comments",
        ),
        (
            "fn f() { return\n(x) }",
            "fn f() { return (x) }",
            "changed the syntax tree",
        ),
        (
            "fn f() {} /// doc\nfn g() {}",
            "fn f() {}\n/// doc\nfn g() {}",
            "changed item comment attachment",
        ),
    ] {
        let original = parse(original, mode);
        assert!(original.diagnostics.is_empty());
        let error =
            crate::format::verify_format(&original, candidate, mode, &mut Symbols::default())
                .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("internal formatter error: formatted source {reason}")
        );
    }
}

#[test]
fn data_document_requires_one_qualified_constructor_and_formats_labelled_lists() {
    let data = ParseMode::Data;
    let input = "// head\npkg . Package (sources:[1,2], // sources\n)";
    assert_eq!(
        formatted(input, data),
        "// head\npkg.Package(\n    sources: [1, 2], // sources\n)\n"
    );
    assert_eq!(
        formatted("fn f(a:List[u8]){g(sources:[a[0]])}", ParseMode::Source),
        "fn f(a: List[u8]) {\n    g(sources: [a[0]])\n}\n"
    );
    for invalid in [
        "",
        "// empty",
        ";pkg.Package()",
        "pkg.Package();",
        "Package()",
        "a.b.C()",
        "a.B",
        "a.B()\na.B()",
        "const x: A = A()",
    ] {
        assert!(!parse(invalid, data).diagnostics.is_empty(), "{invalid}");
    }
    for mode in [ParseMode::Source, ParseMode::Signatures, ParseMode::Foreign] {
        assert!(!parse(input, mode).diagnostics.is_empty());
    }
}

/// A variant list was a chain of independent wrap points, so the last one on the line
/// broke inside a payload whose variant fitted (hirsel-lang/dns `plan.hirsel`:
/// `| Fail(\n    dns.Error)`). Expected text is hand-written from the rule: a variant list
/// fits on its line or puts each variant on its own indented line, and a payload breaks
/// only when its variant alone overflows that line.
#[test]
fn formatter_breaks_variant_lists_at_every_variant() {
    let dns = "pub type Action = SendUdp(server: u64) | SendTcp(server: u64) | Done(std.dns.Answer) | Fail(dns.Error)";
    let long = "a".repeat(80);
    for (input, expected) in [
        (
            dns.to_string(),
            "pub type Action =\n    SendUdp(server: u64)\n    | SendTcp(server: u64)\n    | Done(std.dns.Answer)\n    | Fail(dns.Error)\n"
                .to_string(),
        ),
        (
            "pub type Event = Start|Reply(Bytes)|AttemptTimeout|TransportError(NetError)".to_string(),
            "pub type Event = Start | Reply(Bytes) | AttemptTimeout | TransportError(NetError)\n"
                .to_string(),
        ),
        (
            format!("type T = Short | Long({long}: u64, second: u64)"),
            format!("type T =\n    Short\n    | Long({long}: u64,\n        second: u64)\n"),
        ),
    ] {
        assert_eq!(formatted(&input, ParseMode::Source), expected, "{input}");
    }
}

#[test]
fn formatter_spaces_array_repeats() {
    let source = r#"fn f() {
    let both = [3u64; 8]
    use_array(0u64, [3u64; 8], label: [3u64; 8])
    both[0]
}
"#;
    assert_eq!(formatted(source, ParseMode::Source), source);
}

#[test]
fn formatter_attaches_chained_tuple_projections() {
    let source = r#"fn f() {
    sample.0.1.2;
    sample.0.field;
    1 .0.1;
    1.25 .0.1
}
"#;
    assert_eq!(formatted(source, ParseMode::Source), source);
}

#[test]
fn keywords_are_members_but_not_declaration_names() {
    let symbols = Symbols::default();
    for symbol in (0..symbols.len() as u32)
        .map(Symbol)
        .filter(|s| keyword_symbol(*s))
    {
        let word = symbols.text(symbol);
        let source = format!(
            "type Row {{ {word}: u8 }}
type Variant = A({word}: u8) | B
type Renamed {{ current: u8 was {word} }}
fn read() -> u8 {{
    let x = Row({word}: 1)
    let Row({word}: value) = x
    x.{word} + value
}}"
        );
        formatted(&source, ParseMode::Source);
        let declaration = parse(&format!("fn {word}() {{}}"), ParseMode::Source);
        assert_eq!(declaration.diagnostics[0].rule, "LANG-2", "{word}");
    }
}

#[test]
fn bound_is_contextual_in_primary_expressions() {
    formatted(
        "type Action = Run(steps: u64, bound: u64) | Stop\n\
         fn bound(bound: u64) -> Action {\n\
         bound bytes 8 { bound steps 20 { Run(steps: 2, bound: bound) } }\n\
         }\n\
         fn repeat() -> Action { bound(1) }",
        ParseMode::Source,
    );
}
