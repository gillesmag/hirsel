use super::{ParseMode, formatted};

#[path = "oracle_tests.rs"]
mod oracle_tests;

#[test]
fn formatter_preserves_tokens_and_ast_across_the_live_source_corpus() {
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    fn visit(dir: &Path, mode: ParseMode, foreign: &[PathBuf], count: &mut usize) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                visit(&path, mode, foreign, count);
            } else if path.extension().is_some_and(|e| e == "hirsel") {
                let bytes = fs::read(&path).unwrap();
                let text = String::from_utf8_lossy(&bytes);
                let fixture = text.lines().any(|line| {
                    line.trim_start()
                        .strip_prefix("//")
                        .and_then(|s| s.trim_start().strip_prefix("expect:"))
                        .is_some_and(|s| {
                            matches!(s.split_whitespace().next(), Some("refuse" | "gap"))
                        })
                });
                if fixture {
                    continue;
                }
                eprintln!("format round trip: {}", path.display());
                let mode = if foreign.contains(&path) {
                    ParseMode::Foreign
                } else {
                    mode
                };
                formatted(std::str::from_utf8(&bytes).unwrap(), mode);
                *count += 1;
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let foreign = [
        "bad/native.hirsel",
        "both/left.hirsel",
        "right/native.hirsel",
    ]
    .map(|path| root.join("core/front/cases/ffi/pins").join(path));
    let mut count = 0;
    for (dir, mode) in [
        ("core/core", ParseMode::Signatures),
        ("core/std", ParseMode::Source),
        ("core/front/cases", ParseMode::Source),
        ("core/programs/m1", ParseMode::Source),
        ("core/langarena", ParseMode::Source),
    ] {
        visit(&root.join(dir), mode, &foreign, &mut count);
    }
    assert!(count > 0);
    eprintln!("{count} source files preserve tokens, AST shape and canonical idempotence");
}

#[test]
fn formatter_keeps_take_mut_inside_mapper_pipes() {
    assert_eq!(
        formatted("fn f(){ a?=>|Ok( take  mut x)| g(x) }", ParseMode::Source,),
        "fn f() {\n    a ?=> |Ok(take mut x)| g(x)\n}\n"
    );
}

#[test]
fn formatter_keeps_lazy_failure_expressions() {
    assert_eq!(
        formatted(
            r#"fn f(){assert(ok(),"bad");a?=>Code(n);b?=> "missing";c?=>(x+1)}"#,
            ParseMode::Source
        ),
        "fn f() {\n    assert(ok(), \"bad\");\n    a ?=> Code(n);\n    b ?=> \"missing\";\n    c ?=> (x + 1)\n}\n"
    );
}
