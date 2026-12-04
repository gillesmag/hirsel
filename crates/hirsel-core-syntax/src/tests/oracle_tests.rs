use crate as syntax;
use crate::tests::{ParseMode, parse};
#[path = "../format_oracle.rs"]
mod format_oracle;
use format_oracle::{Snapshot, differences, snapshot};

fn clean(source: &str, mode: ParseMode) -> syntax::ParseOutput {
    let parse = parse(source, mode);
    assert_eq!(parse.diagnostics, [], "{source}");
    assert_eq!(parse.resource_refusal, None, "{source}");
    parse
}

fn comment_mutation(before: &Snapshot<'_>, after: &Snapshot<'_>, changes_doc: bool) {
    assert_eq!(before.tokens, after.tokens);
    assert_eq!(before.nodes, after.nodes);
    assert_ne!(before.comments, after.comments);
    assert_eq!(before.docs != after.docs, changes_doc);
    let mut expected = vec!["comment occurrence"];
    if changes_doc {
        expected.push("extracted doc");
    }
    let changes = differences(before, after);
    assert_eq!(changes.len(), expected.len(), "{changes:?}");
    for (change, expected) in changes.iter().zip(expected) {
        assert!(change.starts_with(expected), "{changes:?}");
    }
}

#[test]
fn detached_declaration_and_schema_field_doc_promotion_is_detected() {
    let input = concat!(
        "// head\n",
        "/// twin\n\n",
        "@compact(u32)\n",
        "type Record {\n",
        "    /// twin\n\n",
        "    detached: u64,\n",
        "    /// superseded\n",
        "    // barrier\n",
        "    /// held\n",
        "    attached: u64,\n",
        "}\n\n",
        "/// dropped\n",
        "// barrier\n",
        "fn none() {}\n\n",
        "@compact(u32)\n",
        "/// behind the attribute\n",
        "type Barrier { value: u64 }\n\n",
        "/// earlier run\n\n",
        "/// line one\n",
        "/// line two\n",
        "@compact(u32)\n",
        "type Attached { value: u64 }\n",
        "// tail\n",
    );
    for newline in ["\n", "\r\n"] {
        let original = input.replace('\n', newline);
        let before = clean(&original, ParseMode::Source);
        let before = snapshot(&before.syntax);
        let docs: Vec<_> = before.docs.iter().map(|(_, doc)| doc.as_deref()).collect();
        assert_eq!(
            docs,
            [
                None,
                None,
                Some("held"),
                None,
                None,
                None,
                Some("line one\nline two"),
                None
            ]
        );
        for target in ["@compact(u32)", "    detached"] {
            let mutation = original.replace(
                &format!("/// twin{newline}{newline}{target}"),
                &format!("/// twin{newline}{target}"),
            );
            let after = clean(&mutation, ParseMode::Source);
            comment_mutation(&before, &snapshot(&after.syntax), true);
        }
        let output = super::formatted(&original, ParseMode::Source);
        let reparsed = clean(&output, ParseMode::Source);
        let changes = differences(&before, &snapshot(&reparsed.syntax));
        assert!(changes.is_empty(), "{changes:?}");
    }
}

#[test]
fn arm_suffix_cannot_move_to_the_identically_spelled_leading_slot() {
    let before = clean(
        "fn f() { match x { A => 1, // repeated\n// repeated\n B => 2 } }",
        ParseMode::Source,
    );
    let after = clean(
        "fn f() { match x { A => 1,\n// repeated\n// repeated\n B => 2 } }",
        ParseMode::Source,
    );
    comment_mutation(&snapshot(&before.syntax), &snapshot(&after.syntax), false);
}

#[test]
fn oracle_reparses_each_mode_and_preserves_required_punctuation() {
    for (source, mode) in [
        ("type T { n:u64 }", ParseMode::Signatures),
        ("pub fn f(arg:u64)->u64", ParseMode::Foreign),
        ("cfg.Document(entries:[1,2,])", ParseMode::Data),
        (
            "// head\r\nfn f(){ g(// empty\r\n) }\r\n// tail",
            ParseMode::Source,
        ),
        ("fn f(){return\n(x); y ?=> |z| z}", ParseMode::Source),
    ] {
        let original = clean(source, mode);
        let formatted = super::formatted(source, mode);
        let formatted = clean(&formatted, mode);
        let changes = differences(&snapshot(&original.syntax), &snapshot(&formatted.syntax));
        assert!(changes.is_empty(), "{source}: {changes:?}");
    }

    for (source, candidate, change) in [
        (
            "fn f() { g((x)) }",
            "fn f() { g((x,)) }",
            "significant token",
        ),
        (
            "fn f() { return\n(x) }",
            "fn f() { return (x) }",
            "syntax node",
        ),
        ("fn f() { x -\n y }", "fn f() { x\n - y }", "syntax node"),
        (
            r#"fn f() { "a" }"#,
            r#"fn f() { "\x61" }"#,
            "significant token",
        ),
        (
            "type T { n: u64,\n }",
            "type T { n: u64\n }",
            "significant token",
        ),
        ("fn f() { x; y }", "fn f() { x\n y }", "significant token"),
    ] {
        let before = clean(source, ParseMode::Source);
        let after = clean(candidate, ParseMode::Source);
        let changes = differences(&snapshot(&before.syntax), &snapshot(&after.syntax));
        assert!(
            changes.iter().any(|message| message.starts_with(change)),
            "{source}: {changes:?}"
        );
    }
}

#[test]
fn guard_question_and_arm_arrow_remain_separate_tokens() {
    let source = "fn f() { match x { n if probe(n)? => n, _ => 0 } }";
    let clean_parse = clean(source, ParseMode::Source);
    let output = super::formatted(source, ParseMode::Source);
    let formatted = clean(&output, ParseMode::Source);
    let changes = differences(&snapshot(&clean_parse.syntax), &snapshot(&formatted.syntax));
    assert!(changes.is_empty(), "{changes:?}");
    let merged = parse(&source.replace("? =>", "?=>"), ParseMode::Source);
    assert!(
        !merged.diagnostics.is_empty(),
        "merged guard and arm boundary parsed"
    );
}

#[test]
fn g60_allows_only_a_proven_final_comma_at_the_same_list_owner() {
    for (mode, before, after) in [
        (
            ParseMode::Source,
            "fn f[T,](x: List[T,],) { g([x,], (x,x,),) }",
            "fn f[T](x: List[T]) { g([x], (x,x)) }",
        ),
        (
            ParseMode::Source,
            "fn f() { g(x, // suffix\n) }",
            "fn f() { g(x // suffix\n) }",
        ),
        (
            ParseMode::Source,
            "type T = Variant(a: u64,)",
            "type T = Variant(a: u64)",
        ),
        (
            ParseMode::Source,
            "fn f() { match x { Variant(a,) => a, (a,b,) => b } }",
            "fn f() { match x { Variant(a) => a, (a,b) => b } }",
        ),
        (
            ParseMode::Signatures,
            "pub fn f(x: (u64, u64,),) -> u64",
            "pub fn f(x: (u64, u64)) -> u64",
        ),
        (
            ParseMode::Foreign,
            "pub fn native(x: u64,) -> u64",
            "pub fn native(x: u64) -> u64",
        ),
        (
            ParseMode::Data,
            "schema.Config(value: (1, 2,), items: [1,],)",
            "schema.Config(value: (1, 2), items: [1])",
        ),
    ] {
        let before = clean(before, mode);
        let after = clean(after, mode);
        let before = snapshot(&before.syntax);
        let after = snapshot(&after.syntax);
        for changes in [differences(&before, &after), differences(&after, &before)] {
            assert!(changes.is_empty(), "{changes:?}");
        }
    }

    let before = clean("fn f() { g(x\n// side\n,) }", ParseMode::Source);
    let after = clean("fn f() { g(x,\n// side\n) }", ParseMode::Source);
    assert_eq!(
        differences(&snapshot(&before.syntax), &snapshot(&after.syntax)),
        ["comment occurrence 0 crossed a retained final comma"]
    );
}
