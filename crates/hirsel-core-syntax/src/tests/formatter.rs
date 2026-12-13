use super::*;

#[test]
fn json_attributes_keep_their_arguments_and_entries() {
    let source = r#"type Row: codec { @wire("field name") field:u8 }
type Sum: codec = @json(untagged) Number(u64) | Text(String)
type Tag: codec = @wire("single") Single(u8) | Other
"#;
    let text = formatted(source, ParseMode::Source);
    assert!(text.contains(r#"@wire("field name") field: u8"#), "{text}");
    assert!(text.contains("@json(untagged)"), "{text}");
    assert!(text.contains(r#"@wire("single") Single(u8)"#), "{text}");
    for invalid in [
        r#"type Row: codec { @wire(true) value: u8 }"#,
        r#"type Sum: codec = @json(other) X(u8) | Y(String)"#,
    ] {
        assert!(
            !parse(invalid, ParseMode::Source).diagnostics.is_empty(),
            "{invalid}"
        );
    }
}

#[test]
fn explicit_generic_calls_keep_index_and_colon_roles() {
    let text = formatted(
        "fn f(){p.f :: [ List[u8], u16, ](x)[0]; fs[i](x); G(x: f::[u8](1)); \"\\(f::[u8](1):x)\"}",
        ParseMode::Source,
    );
    assert!(text.contains("p.f::[List[u8], u16](x)[0]"), "{text}");
    assert!(text.contains("fs[i](x)"));
    for expr in [
        "f::[]()",
        "f::[_]()",
        "f::[u8]",
        "f::[u8]\n()",
        "f\n::[u8]()",
        "(f)::[u8]()",
        "f: :[u8]()",
        "f::[in here]()",
        "f::[4]()",
    ] {
        let p = parse(&format!("fn f() {{ {expr} }}"), ParseMode::Source);
        assert!(!p.diagnostics.is_empty(), "accepted {expr}");
    }
    assert!(!parse("f::[u8]()", ParseMode::Data).diagnostics.is_empty());
}

#[test]
fn formatter_wraps_at_syntax_boundaries() {
    let first = "a".repeat(42);
    let below = "b".repeat(45);
    let fits = "b".repeat(46);
    let over = "b".repeat(47);
    for (second, call) in [
        (&below, format!("    call({first}, {below})")),
        (&fits, format!("    call({first}, {fits})")),
        (
            &over,
            format!("    call(\n        {first},\n        {over},\n    )"),
        ),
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
        format!("fn f() {{\n    record(\n        {literal},\n        2,\n    )\n}}\n")
    );

    let input = format!("pub fn f({first}: u64, {over}: u64) -> u64");
    assert_eq!(
        formatted(&input, ParseMode::Foreign),
        format!("pub fn f(\n    {first}: u64,\n    {over}: u64,\n) -> u64\n")
    );

    let field = "go: own[send] fn(Tasks, take JobGrant[G], take Caller, take Bytes, take Option[JobReport])";
    let input = format!(
        "type GrantedLaunch[G: send]: send {{ {field} -> Result[Task[Outcome], Capacity] }}"
    );
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!(
            "type GrantedLaunch[G: send]: send {{\n    go: own[send] fn(\n        Tasks,\n        take JobGrant[G],\n        take Caller,\n        take Bytes,\n        take Option[JobReport],\n    ) -> Result[Task[Outcome], Capacity]\n}}\n"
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
        format!(
            "fn f() {{\n    outer(\n        {first},\n        inner({second}),\n        done(),\n    )\n}}\n"
        )
    );

    let long = "x".repeat(94);
    let input = format!("fn f(){{outer(a, inner({long}))}}");
    assert_eq!(
        formatted(&input, ParseMode::Source),
        format!(
            "fn f() {{\n    outer(\n        a,\n        inner(\n            {long},\n        ),\n    )\n}}\n"
        )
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
fn formatter_starts_an_or_pattern_arm_at_the_indent_of_every_arm() {
    let long = "x".repeat(50);
    assert_eq!(
        formatted(
            &format!(
                "fn f(x: E) -> u64 {{ match x {{ B | C => 1, D => {{ 2 }}, F | G => {{ 3 }}, {long} | {long} => 4 }} }}"
            ),
            ParseMode::Source
        ),
        format!(
            "fn f(x: E) -> u64 {{\n    match x {{\n        B | C => 1,\n        D => {{\n            2\n        }},\n        F | G => {{\n            3\n        }},\n        {long}\n            | {long} => 4\n    }}\n}}\n"
        )
    );
}

#[test]
fn formatter_canonicalizes_optional_commas() {
    for (input, expected, mode) in [
        (
            "fn f(a:u64,b:u64,){g(a,b,);g(\na,b\n)}",
            "fn f(a: u64, b: u64) {\n    g(a, b);\n    g(a, b)\n}\n",
            ParseMode::Source,
        ),
        (
            "pub fn f[T,](a:fn(u64,u64,),b:Box[(T,),],)->(u64,u64,)",
            "pub fn f[T](a: fn(u64, u64), b: Box[(T,)]) -> (u64, u64)\n",
            ParseMode::Signatures,
        ),
        (
            "fn f(){g(// first\n(1,2,), // pair\n// next\n[3,4,], // last\n)}",
            "fn f() {\n    g( // first\n        (1, 2), // pair\n        // next\n        [3, 4], // last\n    )\n}\n",
            ParseMode::Source,
        ),
        (
            "type Shape = Point(u64,u64,)\nfn f(s:Shape){match s{Point((x,y,),z,)=>g([x;2],z)}}",
            "type Shape = Point(u64, u64)\n\nfn f(s: Shape) {\n    match s {\n        Point((x, y), z) => g([x; 2], z)\n    }\n}\n",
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
            format!("type T =\n    Short\n    | Long(\n        {long}: u64,\n        second: u64,\n    )\n"),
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

#[test]
fn formatter_hugs_an_expanded_sole_argument() {
    let labels = "name: \"code/tests\", outcome: Fail, label: \"failed\", note: \"verified fail with the submitted executable\"";
    let input = format!("fn test() {{ if true {{ if false {{ Ok(CheckResult({labels}),) }} }} }}");
    assert_eq!(
        formatted(&input, ParseMode::Source),
        "fn test() {\n    if true {\n        if false {\n            Ok(CheckResult(\n                name: \"code/tests\",\n                outcome: Fail,\n                label: \"failed\",\n                note: \"verified fail with the submitted executable\",\n            ))\n        }\n    }\n}\n"
    );

    let wrapper = "w".repeat(89);
    let input = format!("fn test() {{ {wrapper}(CheckResult({labels})) }}");
    let output = formatted(&input, ParseMode::Source);
    assert!(output.contains(&format!("    {wrapper}(\n        CheckResult(\n")));
    assert!(output.ends_with("        ),\n    )\n}\n"));
}

#[test]
fn formatter_keeps_doc_gaps_and_line_suffixes() {
    let source = "/// detached\r\n\r\n\r\n@compact(u32)\r\ntype T { /// opener\r\n/// attached\r\nfirst: u64,\r\n\r\n/// detached field\r\n\r\nsecond: u64 }";
    assert_eq!(
        formatted(source, ParseMode::Source),
        "/// detached\n\n@compact(u32)\ntype T { /// opener\n    /// attached\n    first: u64,\n\n    /// detached field\n\n    second: u64\n}\n"
    );
    let result = formatted(
        "fn f(){ match x { A if f()? => -1, // suffix\n\n-2 => 3 } }",
        ParseMode::Source,
    );
    assert!(result.contains("A if f()? => -1, // suffix\n\n        -2 => 3"));
    let result = formatted(
        "fn f(){ call(label: // value\n result, [// opener\n]) }",
        ParseMode::Source,
    );
    assert!(
        result.contains("label: // value\n            result,\n        [ // opener\n        ],")
    );
}

#[test]
fn formatter_and_doc_extraction_agree_on_the_two_line_feed_boundary() {
    let source = "\
/// attached declaration
fn attached() {}

/// detached declaration

fn detached() {}

pub type Schema {
    /// attached field
    attached: u64,
    /// detached field

    detached: u64,
}
";
    let output = formatted(source, ParseMode::Source);
    for expected in [
        "/// attached declaration\nfn attached() {}",
        "/// detached declaration\n\nfn detached() {}",
        "    /// attached field\n    attached: u64,",
        "    /// detached field\n\n    detached: u64,",
    ] {
        assert!(output.contains(expected), "{output}");
    }
    let doc = |text: &str, needle: &str| {
        let parsed = parse(text, ParseMode::Source);
        assert!(
            parsed.diagnostics.is_empty(),
            "{text}: {:?}",
            parsed.diagnostics
        );
        let at = text.find(needle).unwrap() as u32;
        parsed
            .syntax
            .items()
            .find(|item| item.range.owned.start <= at && at < item.range.owned.end)
            .unwrap()
            .doc_before(at)
    };
    for text in [source, output.as_str()] {
        assert_eq!(
            doc(text, "fn attached() ").as_deref(),
            Some("attached declaration")
        );
        assert_eq!(doc(text, "fn detached() "), None);
        assert_eq!(
            doc(text, "attached: u64").as_deref(),
            Some("attached field")
        );
        assert_eq!(doc(text, "detached: u64"), None);
    }
}

#[test]
fn formatter_anchors_verbatim_bytes_around_generated_whitespace_and_commas() {
    let source = "// 🚲\r\nfn f(){f(\"{ 123 }\",\"🚲\",)}";
    let parsed = parse(source, ParseMode::Source);
    let formatted = format_anchored(&parsed).unwrap();
    let mut previous_source = 0;
    let mut previous_output = 0;
    for anchor in &formatted.anchors {
        assert!(anchor.source.start >= previous_source);
        assert!(anchor.output.start >= previous_output);
        assert_eq!(
            &source[anchor.source.start as usize..anchor.source.end as usize],
            &formatted.text[anchor.output.clone()]
        );
        previous_source = anchor.source.end;
        previous_output = anchor.output.end;
    }
    assert!(formatted.text.contains("f(\"{ 123 }\", \"🚲\")"));
}

#[test]
fn formatter_preserves_hero_markers_and_keeps_the_result_with_the_parameter_closer() {
    let input = "\
// hero:begin
pub fn save(mut tx: store.Tx, notes: Notes, _who: runner.Caller, take note: (u32, Note)) -> Result[
    (), String] {
    Ok(())
}
// hero:end

fn notes_table(notes: Notes) -> Notes { clone(notes) }
";
    let expected = "\
// hero:begin
pub fn save(
    mut tx: store.Tx,
    notes: Notes,
    _who: runner.Caller,
    take note: (u32, Note),
) -> Result[(), String] {
    Ok(())
}
// hero:end

fn notes_table(notes: Notes) -> Notes {
    clone(notes)
}
";
    assert_eq!(formatted(input, ParseMode::Source), expected);
}

#[test]
fn formatter_uses_the_header_suffix_to_choose_parameter_layout() {
    let name = "n".repeat(70);
    let input = format!("pub fn make[T,](value: {name}, next: T) -> Result[T, Failure] waits");
    assert_eq!(
        formatted(&input, ParseMode::Signatures),
        format!(
            "pub fn make[T](\n    value: {name},\n    next: T,\n) -> Result[T, Failure] waits\n"
        )
    );

    let result = "R".repeat(87);
    let input = format!("pub fn long_name() -> {result} waits");
    assert_eq!(
        formatted(&input, ParseMode::Foreign),
        format!("pub fn long_name()\n    -> {result} waits\n")
    );
}

#[test]
fn formatter_uses_legal_binary_and_postfix_continuations() {
    let left = "l".repeat(55);
    let right = "r".repeat(45);
    let text = format!("fn f(){{ {left} - {right} + third + fourth; {left}.{right}.value }}");
    assert_eq!(
        formatted(&text, ParseMode::Source),
        format!(
            "fn f() {{\n    {left} -\n        {right}\n        + third\n        + fourth;\n    {left}\n        .{right}\n        .value\n}}\n"
        )
    );
    let text = format!("fn f() {{ {left}() ?=> pkg.mapper | {right} }}");
    let result = formatted(&text, ParseMode::Source);
    assert!(result.contains(&format!("    {left}() ?=> pkg.mapper\n        | {right}\n")));
}

#[test]
fn formatter_preserves_comma_line_and_comment_boundaries() {
    let source = "fn f(){ g(value\n,\n// closer\n) }";
    assert_eq!(
        formatted(source, ParseMode::Source),
        "fn f() {\n    g(\n        value,\n        // closer\n    )\n}\n"
    );

    let original = parse(
        "fn f(){match x { X => 0, // attached\n Y => 1 }}",
        ParseMode::Source,
    );
    let moved = "fn f(){match x { X => 0,\n // attached\n Y => 1 }}";
    assert!(
        crate::format::verify_format(&original, moved, ParseMode::Source, &mut Symbols::default())
            .is_err()
    );
}

#[test]
fn generated_sources_are_canonical_or_refused() {
    let messy = "\n\nfn twice(n: u64) -> u64 {\n        n + n\n}\n\n\n";
    let source = format_generated("main.hirsel", messy, ParseMode::Source).unwrap();
    assert!(source.contains("fn twice(n: u64) -> u64 {"), "{source}");
    assert_ne!(source, messy);
    assert_eq!(
        format_generated("main.hirsel", &source, ParseMode::Source).unwrap(),
        source
    );
    let error = format_generated("main.hirsel", "fn broken(", ParseMode::Source).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot publish generated `main.hirsel`"),
        "{error}"
    );

    let manifest = "pkg_v1.Package(\n  name: \"local/app\",\n  version: \"1.0.0\")\n";
    let data = format_generated("hirsel.hcfg", manifest, ParseMode::Data).unwrap();
    assert_eq!(
        format_generated("hirsel.hcfg", &data, ParseMode::Data).unwrap(),
        data
    );
    assert!(format_generated("hirsel.hcfg", "pkg_v1.Package(", ParseMode::Data).is_err());
}

#[test]
fn formatter_round_trips_ignored_parameters_and_continued_results() {
    formatted(
        "fn named(value: u64)\n -> u64 { value }\n\
         fn closure() -> u64 { let f = fn(value: u64)\n -> u64 { value }; f(42) }",
        ParseMode::Source,
    );
    formatted(
        "fn named(_: u64, _: u64)\n -> u64 { 42 }\n\
         fn closure() -> u64 { let f = fn(_: u64, _: u64)\n -> u64 { 42 }; f(1, 2) }",
        ParseMode::Source,
    );
}

#[test]
fn reserved_keywords_are_reported_at_the_name() {
    let symbols = Symbols::default();
    for symbol in (0..symbols.len() as u32)
        .map(Symbol)
        .filter(|s| keyword_symbol(*s))
        .rev()
    {
        let word = symbols.text(symbol);
        for (prefix, suffix) in [
            ("fn f(", ": u8) {}"),
            ("fn f(take ", ": u8) {}"),
            ("fn f(steps ", ": u64) {}"),
            ("fn f() { let g = fn(", ": u8) {} }"),
            ("fn f() { let g = fn(", ") {} }"),
            ("fn f() { let g = fn(", ", x) {} }"),
            ("fn f() { let g = fn(take ", ") {} }"),
            ("fn f(g: fn(", ": u8)) {}"),
            ("fn f(g: fn(steps ", ": u64)) {}"),
            ("fn f() { let Some(mut ", ") = Some(0u8) else { return } }"),
        ] {
            let source = format!("{prefix}{word}{suffix}");
            let parsed = parse(&source, ParseMode::Source);
            let d = parsed
                .diagnostics
                .first()
                .unwrap_or_else(|| panic!("{source}"));
            assert_eq!(d.rule, "LANG-2", "{source}: {d:?}");
            assert_eq!(d.primary.start as usize, prefix.len(), "{source}: {d:?}");
            assert_eq!(
                d.primary.end as usize,
                prefix.len() + word.len(),
                "{source}: {d:?}"
            );
            assert!(
                d.message.contains(&format!("`{word}` is a reserved word")),
                "{source}: {d:?}"
            );
        }
    }
}

#[test]
fn bound_alias_and_hex_array_roundtrip() {
    formatted(
        "pub bound wire = key + ordered\nfn f[T: wire](x: T) {}\nconst DATA: Inline[u8, _] = [1, 2]\nfn literal() { let s: FrozenBytes = x\"deAD 00ff\" }",
        ParseMode::Source,
    );
    for malformed in ["f", "0g", "f f", "dead\\nbeef"] {
        let source = format!("fn bad() {{ let v: FrozenBytes = x\"{malformed}\" }}");
        assert!(
            parse(&source, ParseMode::Source)
                .diagnostics
                .iter()
                .any(|d| d.rule == "LANG-3"),
            "{source}"
        );
    }
}

#[test]
fn record_move_update() {
    assert_eq!(
        formatted("fn f(){take with with{x:with.x,y:2,}}", ParseMode::Source),
        "fn f() {\n    take with with { x: with.x, y: 2 }\n}\n"
    );
    let source = "fn f(){consume((take old with{ // retain\nx: old.x, y: 2}).x)}";
    let printed = formatted(source, ParseMode::Source);
    assert!(printed.contains("// retain"), "{printed}");
    for malformed in [
        "take old with { x }",
        "take old with { x: }",
        "take old with x",
    ] {
        let source = format!("fn f() {{ {malformed} }}");
        assert!(
            !parse(&source, ParseMode::Source).diagnostics.is_empty(),
            "{source}"
        );
    }
}
