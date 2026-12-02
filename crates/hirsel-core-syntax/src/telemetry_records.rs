//! Telemetry DESIGN §8 L4: the Runner's and Store's telemetry records hold no byte array.
//!
//! A record is `plain` (LANG-12), so the checker already refuses `Bytes`, `String` and
//! `Secret` in one. It admits `Inline[u8, N]`, a fixed byte array an unsealed credential (a
//! `Hello` token, a header value) could be copied into. So, over every `.hirsel` file under
//! the two packages, read with this crate's own parser:
//!
//! 1. every `telemetry.emit` / `telemetry.close` call is in a `*telemetry.hirsel` module,
//!    where the records are declared;
//! 2. no type declared in such a module has an `Inline[u8, _]` field;
//! 3. each package has such a module declaring at least one type, so a rename cannot leave
//!    the rule checking nothing.
use crate::*;
use std::path::{Path, PathBuf};

const PACKAGES: [&str; 2] = ["core/programs/runner", "core/programs/store"];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "hirsel") {
            out.push(path);
        }
    }
}

/// The non-trivia tokens of `tokens`, as (source text, file offset).
fn code<'a>(text: &'a str, tokens: &[Token]) -> Vec<(&'a str, u32)> {
    tokens
        .iter()
        .filter(|t| !t.kind.is_trivia())
        .map(|t| {
            (
                &text[t.span.start as usize..t.span.end as usize],
                t.span.start,
            )
        })
        .collect()
}

fn line(text: &str, offset: u32) -> usize {
    text[..offset as usize].matches('\n').count() + 1
}

fn problems(root: &Path) -> Vec<String> {
    let mut found = vec![];
    for package in PACKAGES {
        let mut files = vec![];
        sources(&root.join(package), &mut files);
        files.sort();
        let (mut modules, mut records) = (0, 0);
        for path in files {
            let rel = path.strip_prefix(root).unwrap().display().to_string();
            let text = std::fs::read_to_string(&path).unwrap();
            let parsed = parse(&text, ParseMode::Source, &mut Symbols::default());
            if let Some(d) = parsed.diagnostics.first() {
                found.push(format!("{rel}: does not parse: {} {}", d.rule, d.message));
                continue;
            }
            let tree = &parsed.syntax.tree;
            if !path
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with("telemetry.hirsel")
            {
                for w in code(&text, &tree.tokens).windows(4) {
                    if matches!(
                        [w[0].0, w[1].0, w[2].0, w[3].0],
                        ["telemetry", ".", "emit" | "close", "("]
                    ) {
                        found.push(format!(
                            "{rel}:{}: a telemetry record is sent outside a telemetry module; \
                             declare and send it in *telemetry.hirsel",
                            line(&text, w[0].1)
                        ));
                    }
                }
                continue;
            }
            modules += 1;
            for item in parsed.syntax.items() {
                let root_kind = tree.node(item.root).kind;
                if !matches!(
                    root_kind,
                    NodeKind::TypeDecl | NodeKind::ResourceType | NodeKind::ScopedType
                ) {
                    continue;
                }
                records += 1;
                let r = &item.range.tokens;
                let tokens = code(&text, &tree.tokens[r.start as usize..r.end as usize]);
                let at = tokens.iter().position(|t| t.0 == "type").unwrap();
                let (name, start) = (tokens[at + 1].0, tokens[at].1);
                if tokens
                    .windows(4)
                    .any(|w| matches!([w[0].0, w[1].0, w[2].0, w[3].0], ["Inline", "[", "u8", ","]))
                {
                    found.push(format!(
                        "{rel}:{}: record type `{name}` has an Inline[u8, _] field; \
                         a Runner record holds no byte array",
                        line(&text, start)
                    ));
                }
            }
        }
        if modules == 0 || records == 0 {
            found.push(format!(
                "{package}: no *telemetry.hirsel module declaring a type; the rule checks nothing"
            ));
        }
    }
    found
}

#[test]
fn runner_and_store_telemetry_records_hold_no_byte_array() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let found = problems(&root);
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The rule reads every file under the packages, however deep, and every declaration form.
/// The line-regex checker this replaces missed all of these: it globbed one directory level
/// and matched only a `type` at column 0 whose body closed with a `}` at column 0.
#[test]
fn telemetry_records_rule_sees_nested_indented_and_single_line_declarations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |rel: &str, text: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "core/programs/runner/runner-telemetry.hirsel",
        "type CallRecord {\n    result: u8,\n    version: u64\n}\n\
         fn end(t: Telemetry, n: telemetry.Name, r: CallRecord) { telemetry.emit(t, n, r) }\n\
         // a comment naming Inline[u8, 32] and telemetry.emit(t, n, r)\n\
         fn note() -> String { \"telemetry.close(Inline[u8, 4])\" }\n\
         type Ok { word: Inline[u64, 2] }\n\
         \x20   type Indented {\n        raw: Inline[u8, 32]\n    }\n\
         type SingleLine { raw: Inline[u8, 16] }\n\
         resource type Split: send {\n    raw: Inline[\n        u8,\n        8\n    ]\n}\n",
    );
    write(
        "core/programs/runner/observe/observe-telemetry.hirsel",
        "type Nested { n: u64, raw: Inline[u8, 32] }\n",
    );
    write(
        "core/programs/runner/observe/leak.hirsel",
        "fn f(t: Telemetry, n: telemetry.Name) {\n    telemetry.emit(t, n, 1)\n}\n",
    );
    write(
        "core/programs/runner/observe/deeper/leak.hirsel",
        "fn f(t: Telemetry, s: telemetry.SpanId, n: telemetry.Name) {\n    \
         telemetry.close(t, s, n, 1)\n}\n",
    );
    let found = problems(root);
    let expected = [
        "core/programs/runner/observe/deeper/leak.hirsel:2: a telemetry record is sent outside",
        "core/programs/runner/observe/leak.hirsel:2: a telemetry record is sent outside",
        "core/programs/runner/observe/observe-telemetry.hirsel:1: record type `Nested`",
        "core/programs/runner/runner-telemetry.hirsel:9: record type `Indented`",
        "core/programs/runner/runner-telemetry.hirsel:12: record type `SingleLine`",
        "core/programs/runner/runner-telemetry.hirsel:13: record type `Split`",
        // The store package has no telemetry module: the rule would check nothing there.
        "core/programs/store: no *telemetry.hirsel module",
    ];
    assert_eq!(found.len(), expected.len(), "{found:#?}");
    for (found, expected) in found.iter().zip(expected) {
        assert!(found.starts_with(expected), "{found} != {expected}…");
    }
}
